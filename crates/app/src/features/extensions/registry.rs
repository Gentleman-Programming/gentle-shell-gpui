//! The app's extensions: which packages exist, which the person enabled,
//! the runtimes of those that run, their notices and the overlay that
//! plays. One [`Registry`] per app, shared by every window (ADR 0005,
//! Decision 1).
//!
//! The UI never waits for an extension: one task (the pump) wakes when a
//! runtime has something, takes at most [`OUTPUTS_PER_WAKE`] outputs across
//! all of them, round-robin, and wakes itself again when more are left.
//! Files are read off the UI thread.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_channel::{Receiver, Sender};
use gentle_core::extensions::{
    Manifest, NoticeKey, NoticeQueue, SettingDecl, is_valid_id, resolve, validate_set,
};
use gpui_kit::*;
use serde_json::{Map, Value};

use super::discovery::{self, Found};
use super::overlay::Layer;
use super::runtime::{Extension, Input, Output, Start};
use super::saved::{self, Disabled, Saved};
use crate::shared::backdrop::Frame;
use crate::shared::{language, themes};

/// The most outputs the pump applies per wake, across every extension.
pub const OUTPUTS_PER_WAKE: usize = 32;

/// Where the extensions' files live, under the app's data folder.
pub(super) struct Dirs {
    /// `<app data>/user-extensions`: the packages, the person's.
    pub packages: PathBuf,
    /// `<app data>/user-extension-data`: each extension's storage.
    pub data: PathBuf,
    /// The app's `settings.json`.
    pub settings: PathBuf,
}

impl Dirs {
    pub fn new(root: &Path) -> Self {
        Self {
            packages: root.join("user-extensions"),
            data: root.join("user-extension-data"),
            settings: root.join("settings.json"),
        }
    }
}

/// A package as listed: valid, or the problems that keep it from running.
struct Package {
    folder: String,
    path: PathBuf,
    outcome: Result<Valid, Vec<String>>,
}

struct Valid {
    manifest: Manifest,
    digest: String,
}

struct Running {
    id: String,
    ext: Extension,
}

/// What waits for an extension's thread to end.
enum AfterEnd {
    /// It was enabled again: a fresh runtime.
    Start(Manifest, String),
    /// It was removed: its package and data folders.
    Delete(PathBuf, Option<PathBuf>),
}

/// The overlay on screen.
struct Playing {
    id: String,
    started: Instant,
    ends: Instant,
}

/// What a package is doing, for Configuration.
#[derive(Clone, Debug, PartialEq)]
pub enum PackageState {
    /// Enabled and running (or about to start).
    Running,
    /// Never enabled, or turned off by the person.
    Off,
    /// The app disabled it; it stays off until the person enables it again.
    Disabled(Disabled),
    /// Enabled, but its files changed since: it doesn't run until the
    /// person enables it again.
    Changed,
    /// It can't run: the problems, in English, as the author wrote them.
    Rejected(Vec<String>),
}

/// A manifest command, its title in the interface language.
#[derive(Clone, Debug, PartialEq)]
pub struct CommandView {
    pub id: String,
    pub title: String,
}

/// A declared setting and its current value (the stored one when it still
/// fits the declaration, else the default).
#[derive(Clone, Debug, PartialEq)]
pub struct SettingView {
    pub decl: SettingDecl,
    pub value: Value,
}

/// One package as Configuration shows it ([`Registry::list`]).
#[derive(Clone, Debug, PartialEq)]
pub struct PackageView {
    /// The folder's name; the extension id when the package is valid.
    pub id: String,
    /// The package's folder.
    pub folder: PathBuf,
    /// The manifest's name in the interface language; the folder's name
    /// when the manifest was rejected.
    pub name: String,
    pub description: Option<String>,
    pub version: Option<String>,
    pub state: PackageState,
    pub commands: Vec<CommandView>,
    pub settings: Vec<SettingView>,
    /// Its log, oldest line first: the running runtime's, or the last one
    /// it had before it stopped (in memory only).
    pub logs: Vec<String>,
}

/// An extension command for the palette ([`Registry::palette_commands`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaletteCommand {
    pub extension: String,
    pub command: String,
    /// "*Extension name*: *command title*", in the interface language.
    pub title: String,
}

/// The app's extensions. Views observe the entity (`cx.observe`): it
/// notifies whenever [`Registry::list`] may have changed, and
/// [`Registry::version`] counts those changes.
pub struct Registry {
    dirs: Dirs,
    app_start: Instant,
    packages: Vec<Package>,
    saved: BTreeMap<String, Saved>,
    running: Vec<Running>,
    /// Extensions whose thread hasn't ended yet (running or stopping).
    alive: HashSet<String>,
    after_end: HashMap<String, AfterEnd>,
    /// The last log of extensions that stopped.
    last_logs: HashMap<String, Vec<String>>,
    pub(super) notices: NoticeQueue,
    /// When each visible notice showed, for its timeout.
    shown: HashMap<NoticeKey, Instant>,
    /// Overlays waiting for the one playing, in order, with their length.
    overlays: VecDeque<(String, Duration)>,
    playing: Option<Playing>,
    /// The canvas each extension was last told: width, height, moving.
    canvases: HashMap<String, (f32, f32, bool)>,
    /// The latest frame the windows were asked to paint.
    painted: Option<Arc<Frame>>,
    /// Each open window's layer ([`super::layer`]), kept here so it keeps
    /// its state from frame to frame.
    pub(super) layers: HashMap<WindowId, Entity<Layer>>,
    /// The window that shows the notices and the overlay.
    host: Option<WindowId>,
    /// Where the next round of taking outputs starts.
    cursor: usize,
    scan: u64,
    version: u64,
    wake: Sender<()>,
    ended_tx: Sender<String>,
    ended: Receiver<String>,
    _pump: Task<()>,
    _language: Subscription,
}

impl Registry {
    pub(super) fn new(dirs: Dirs, app_start: Instant, cx: &mut Context<Self>) -> Self {
        let saved = themes::read_key(&dirs.settings, saved::KEY)
            .map(|value| saved::from_json(&value))
            .unwrap_or_default();
        let (wake, woken) = async_channel::bounded(1);
        let (ended_tx, ended) = async_channel::unbounded();
        let pump = cx.spawn({
            let wake = wake.clone();
            async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
                loop {
                    let Ok(due) = this.read_with(cx, |r, _| r.next_due()) else {
                        return;
                    };
                    let woke = match due {
                        Some(at) => {
                            let timer = cx
                                .background_executor()
                                .timer(at.saturating_duration_since(Instant::now()));
                            smol::future::or(async { woken.recv().await.is_ok() }, async {
                                timer.await;
                                true
                            })
                            .await
                        }
                        None => woken.recv().await.is_ok(),
                    };
                    if !woke {
                        return;
                    }
                    let Ok(more) = this.update(cx, |r, cx| r.drain(cx)) else {
                        return;
                    };
                    if more {
                        let _ = wake.try_send(());
                    }
                }
            }
        });
        // The extensions follow the interface language, as the app's text does.
        let language = cx.observe_global::<language::InterfaceLanguage>(|this, cx| {
            let code = language::code(cx);
            for running in &this.running {
                running.ext.send(Input::Language(code.clone()));
            }
            this.changed(cx);
        });
        let mut this = Self {
            dirs,
            app_start,
            packages: Vec::new(),
            saved,
            running: Vec::new(),
            alive: HashSet::new(),
            after_end: HashMap::new(),
            last_logs: HashMap::new(),
            notices: NoticeQueue::default(),
            shown: HashMap::new(),
            overlays: VecDeque::new(),
            playing: None,
            canvases: HashMap::new(),
            painted: None,
            layers: HashMap::new(),
            host: None,
            cursor: 0,
            scan: 0,
            version: 0,
            wake,
            ended_tx,
            ended,
            _pump: pump,
            _language: language,
        };
        this.reload(cx);
        this
    }
}

/// The API Configuration's Extensions page uses.
#[allow(
    dead_code,
    reason = "Configuration's Extensions page comes in the next PR; tests use it meanwhile"
)]
impl Registry {
    /// The folder packages are found in (`<app data>/user-extensions`),
    /// created at the first scan when missing.
    pub fn extensions_dir(&self) -> PathBuf {
        self.dirs.packages.clone()
    }

    /// Counts the changes the entity notified: a view can tell whether
    /// [`Self::list`] may differ from what it drew.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// Every package found, by folder name, with its state, its texts in
    /// the interface language, its commands and settings, and its log.
    pub fn list(&self, cx: &App) -> Vec<PackageView> {
        let lang = language::code(cx);
        self.packages
            .iter()
            .map(|package| {
                let logs = self
                    .running(&package.folder)
                    .map(|r| r.ext.logs())
                    .or_else(|| self.last_logs.get(&package.folder).cloned())
                    .unwrap_or_default();
                let mut view = PackageView {
                    id: package.folder.clone(),
                    folder: package.path.clone(),
                    name: package.folder.clone(),
                    description: None,
                    version: None,
                    state: self.state(package),
                    commands: Vec::new(),
                    settings: Vec::new(),
                    logs,
                };
                if let Ok(valid) = &package.outcome {
                    let m = &valid.manifest;
                    let stored = self.stored_settings(&m.id);
                    let values = resolve(&m.settings, &Value::Object(stored));
                    view.name = m.name.get(&lang).to_string();
                    view.description = m.description.as_ref().map(|d| d.get(&lang).to_string());
                    view.version = Some(m.version.clone());
                    view.commands = m
                        .commands
                        .iter()
                        .map(|c| CommandView {
                            id: c.id.clone(),
                            title: c.title.get(&lang).to_string(),
                        })
                        .collect();
                    view.settings = m
                        .settings
                        .iter()
                        .map(|decl| SettingView {
                            decl: decl.clone(),
                            value: values.get(&decl.id).cloned().unwrap_or(Value::Null),
                        })
                        .collect();
                }
                view
            })
            .collect()
    }

    /// Enables package `id`: reads it again (off the UI thread), and when
    /// it is valid stores its digest as the person's consent and starts a
    /// fresh runtime. A package with problems is listed with them instead.
    pub fn enable(&mut self, id: &str, cx: &mut Context<Self>) {
        if !is_valid_id(id) {
            return;
        }
        let (dir, folder) = (self.dirs.packages.clone(), id.to_string());
        cx.spawn(async move |this, cx| {
            let found = cx
                .background_executor()
                .spawn(async move { discovery::scan_one(&dir, &folder) })
                .await;
            let _ = this.update(cx, |r, cx| r.enable_found(found, cx));
        })
        .detach();
    }

    /// Turns extension `id` off: its runtime stops, its notices and overlay
    /// go, and it stays off (without a reason) until enabled again.
    pub fn disable(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(entry) = self.saved.get_mut(id) {
            entry.enabled = false;
            entry.disabled = None;
            self.persist();
        }
        self.stop(id, cx);
        self.changed(cx);
    }

    /// Removes package `folder`: stops it, forgets its saved state and
    /// deletes `<user-extensions>/<folder>` and, for a valid id,
    /// `<user-extension-data>/<folder>` once its thread has ended. Refuses a
    /// name that isn't one plain folder directly inside the extensions
    /// folder. Asks nothing: confirming is the caller's.
    pub fn remove(&mut self, folder: &str, cx: &mut Context<Self>) -> Result<(), String> {
        let mut parts = Path::new(folder).components();
        let plain = matches!(parts.next(), Some(Component::Normal(_)))
            && parts.next().is_none()
            && !folder.starts_with('.')
            && !folder.contains(['/', '\\']);
        if !plain {
            return Err(format!(
                "\"{folder}\" is not a folder inside the extensions folder"
            ));
        }
        let package = self.dirs.packages.join(folder);
        let data = is_valid_id(folder).then(|| self.dirs.data.join(folder));
        self.stop(folder, cx);
        if self.saved.remove(folder).is_some() {
            self.persist();
        }
        self.packages.retain(|p| p.folder != folder);
        self.last_logs.remove(folder);
        if self.alive.contains(folder) {
            self.after_end
                .insert(folder.to_string(), AfterEnd::Delete(package, data));
        } else {
            delete(package, data, cx);
        }
        self.changed(cx);
        Ok(())
    }

    /// Looks at the extensions folder again (off the UI thread): new
    /// packages are listed (off), packages whose files changed since they
    /// were enabled stop, enabled ones that aren't running start.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.scan += 1;
        let (scan, dir) = (self.scan, self.dirs.packages.clone());
        cx.spawn(async move |this, cx| {
            let found = cx
                .background_executor()
                .spawn(async move { discovery::scan(&dir) })
                .await;
            let _ = this.update(cx, |r, cx| {
                if r.scan == scan {
                    r.apply_scan(found, cx);
                }
            });
        })
        .detach();
    }

    /// Sets extension `id`'s setting `key` when `value` fits its
    /// declaration: stored, saved and sent to the running extension
    /// (`settings` event). The error says why not, in English.
    pub fn set_setting(
        &mut self,
        id: &str,
        key: &str,
        value: Value,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let decls = &self
            .manifest(id)
            .ok_or_else(|| format!("unknown extension \"{id}\""))?
            .settings;
        let stored = validate_set(decls, key, &value)?;
        let entry = self.saved.entry(id.to_string()).or_default();
        entry.settings.insert(key.to_string(), stored);
        let values = entry.settings.clone();
        self.persist();
        if let Some(running) = self.running(id) {
            running.ext.send(Input::Settings(values));
        }
        self.changed(cx);
        Ok(())
    }
}

impl Registry {
    /// The commands of every running extension, for the palette.
    pub fn palette_commands(&self, cx: &App) -> Vec<PaletteCommand> {
        let lang = language::code(cx);
        let format = language::text(cx, "extensions.palette.command");
        self.running
            .iter()
            .filter_map(|r| self.manifest(&r.id))
            .flat_map(|m| {
                let name = m.name.get(&lang);
                m.commands.iter().map(|c| PaletteCommand {
                    extension: m.id.clone(),
                    command: c.id.clone(),
                    title: format
                        .replace("{extension}", name)
                        .replace("{command}", c.title.get(&lang)),
                })
            })
            .collect()
    }

    /// Runs `extension`'s manifest command `command` (`command` event),
    /// when it is running and declares it.
    pub fn run_command(&self, extension: &str, command: &str) {
        let declared = self
            .manifest(extension)
            .is_some_and(|m| m.commands.iter().any(|c| c.id == command));
        if let Some(running) = self.running(extension).filter(|_| declared) {
            running.ext.send(Input::Command {
                id: command.to_string(),
            });
        }
    }

    // ── Notices (the layer's cards) ──────────────────────────────────────

    /// The person chose `action` on publication `revision` of notice `key`:
    /// it closes, unless a later one took its place since the card was
    /// drawn. The event names the one acted on, so the runtime drops it
    /// when that one was replaced.
    pub(super) fn choose(
        &mut self,
        key: &NoticeKey,
        revision: u64,
        action: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(current) = self.notices.revision(key) else {
            return;
        };
        if let Some(running) = self.running(&key.extension) {
            running.ext.send(Input::Action {
                notice: key.id.clone(),
                revision,
                action: action.to_string(),
            });
        }
        if current == revision {
            self.close(key, cx);
        }
    }

    /// Publication `revision` of notice `key` closed without an action: by
    /// the person or its timeout. Replaced ones as in [`Self::choose`].
    pub(super) fn dismiss(&mut self, key: &NoticeKey, revision: u64, cx: &mut Context<Self>) {
        let Some(current) = self.notices.revision(key) else {
            return;
        };
        if let Some(running) = self.running(&key.extension) {
            running.ext.send(Input::Dismissed {
                notice: key.id.clone(),
                revision,
            });
        }
        if current == revision {
            self.close(key, cx);
        }
    }

    /// Takes notice `key` away; the next one waiting shows.
    fn close(&mut self, key: &NoticeKey, cx: &mut Context<Self>) {
        if let Some(closed) = self.notices.close(&key.extension, &key.id) {
            self.shown.remove(key);
            self.showing(closed.shown);
            self.redraw(cx);
        }
    }

    /// The name notice `key` is attributed to, in the interface language.
    pub(super) fn name(&self, extension: &str, cx: &App) -> String {
        self.manifest(extension).map_or_else(
            || extension.to_string(),
            |m| m.name.get(&language::code(cx)).to_string(),
        )
    }

    // ── The overlay (the layer's canvas) ─────────────────────────────────

    /// The overlay playing: its extension and when it started.
    pub(super) fn playing(&self) -> Option<(&str, Instant)> {
        self.playing.as_ref().map(|p| (p.id.as_str(), p.started))
    }

    /// The layer measured extension `id`'s canvas: the extension is told
    /// when the size or whether it may move changed.
    pub(super) fn size_canvas(&mut self, id: &str, width: f32, height: f32, moving: bool) {
        self.tell_canvas(id, (width, height, moving));
    }

    /// The latest frame of extension `id`.
    pub(super) fn frame(&self, id: &str) -> Option<Arc<Frame>> {
        self.running(id)?.ext.frame()
    }

    /// Whether window `window`'s layer draws the notices and the overlay:
    /// the active window does, and one window always does (the last active
    /// one while none is). Another window taking over redraws the rest.
    pub(super) fn claim_host(
        &mut self,
        window: WindowId,
        active: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        self.forget_closed_windows(cx);
        let host_open = self.host.is_some_and(|h| self.layers.contains_key(&h));
        if (active || !host_open) && self.host != Some(window) {
            self.host = Some(window);
            let others: Vec<Entity<Layer>> = self
                .layers
                .iter()
                .filter(|(w, _)| **w != window)
                .map(|(_, l)| l.clone())
                .collect();
            cx.defer(move |cx| {
                for layer in others {
                    layer.update(cx, |_, cx| cx.notify());
                }
            });
        }
        self.host == Some(window)
    }

    // ── Internals ────────────────────────────────────────────────────────

    fn changed(&mut self, cx: &mut Context<Self>) {
        self.version += 1;
        cx.notify();
    }

    /// Every window's layer draws again (notices or the overlay changed).
    fn redraw(&mut self, cx: &mut Context<Self>) {
        self.forget_closed_windows(cx);
        for layer in self.layers.values() {
            layer.update(cx, |_, cx| cx.notify());
        }
    }

    /// Drops the layers of windows that closed.
    pub(super) fn forget_closed_windows(&mut self, cx: &App) {
        let open: HashSet<WindowId> = cx.windows().iter().map(|w| w.window_id()).collect();
        self.layers.retain(|id, _| open.contains(id));
    }

    fn running(&self, id: &str) -> Option<&Running> {
        self.running.iter().find(|r| r.id == id)
    }

    fn manifest(&self, id: &str) -> Option<&Manifest> {
        self.packages
            .iter()
            .find(|p| p.folder == id)
            .and_then(|p| p.outcome.as_ref().ok())
            .map(|v| &v.manifest)
    }

    fn stored_settings(&self, id: &str) -> Map<String, Value> {
        self.saved
            .get(id)
            .map(|s| s.settings.clone())
            .unwrap_or_default()
    }

    fn state(&self, package: &Package) -> PackageState {
        let valid = match &package.outcome {
            Err(problems) => return PackageState::Rejected(problems.clone()),
            Ok(valid) => valid,
        };
        if self.running(&package.folder).is_some() {
            return PackageState::Running;
        }
        match self.saved.get(&package.folder) {
            Some(s) if s.enabled && s.digest != valid.digest => PackageState::Changed,
            Some(s) if s.enabled => PackageState::Running,
            Some(Saved {
                disabled: Some(d), ..
            }) => PackageState::Disabled(d.clone()),
            _ => PackageState::Off,
        }
    }

    /// Writes the saved states to the app's `settings.json`, keeping its
    /// other keys. At once, as the app's other settings are, so two quick
    /// changes can't land swapped.
    fn persist(&self) {
        let value = saved::to_json(&self.saved);
        if let Err(err) = themes::write_key(&self.dirs.settings, saved::KEY, value) {
            eprintln!("gentle-shell-gpui: could not save the extensions' state: {err}");
        }
    }

    fn apply_scan(&mut self, found: Vec<Found>, cx: &mut Context<Self>) {
        let mut code = HashMap::new();
        self.packages = found
            .into_iter()
            .map(|f| {
                let outcome = f.outcome.map(|loaded| {
                    code.insert(f.folder.clone(), loaded.code);
                    Valid {
                        manifest: loaded.manifest,
                        digest: loaded.digest,
                    }
                });
                Package {
                    folder: f.folder,
                    path: f.path,
                    outcome,
                }
            })
            .collect();
        // What runs must still be what the person enabled.
        let stale: Vec<String> = self
            .running
            .iter()
            .map(|r| r.id.clone())
            .filter(|id| self.consented(id).is_none())
            .collect();
        for id in stale {
            self.stop(&id, cx);
        }
        let start: Vec<Manifest> = self
            .packages
            .iter()
            .filter(|p| self.running(&p.folder).is_none())
            .filter_map(|p| self.consented(&p.folder).cloned())
            .collect();
        for manifest in start {
            if let Some(code) = code.remove(&manifest.id) {
                self.start(manifest, code, cx);
            }
        }
        self.changed(cx);
    }

    /// The manifest of package `id` when it is valid, enabled and unchanged
    /// since the person enabled it.
    fn consented(&self, id: &str) -> Option<&Manifest> {
        let valid = self
            .packages
            .iter()
            .find(|p| p.folder == id)?
            .outcome
            .as_ref()
            .ok()?;
        self.saved
            .get(id)
            .is_some_and(|s| s.enabled && s.digest == valid.digest)
            .then_some(&valid.manifest)
    }

    fn enable_found(&mut self, found: Option<Found>, cx: &mut Context<Self>) {
        let Some(found) = found else {
            return;
        };
        let id = found.folder.clone();
        let (valid, code) = match found.outcome {
            Ok(loaded) => (
                Ok(Valid {
                    manifest: loaded.manifest,
                    digest: loaded.digest,
                }),
                Some(loaded.code),
            ),
            Err(problems) => (Err(problems), None),
        };
        let package = Package {
            folder: id.clone(),
            path: found.path,
            outcome: valid,
        };
        match self.packages.iter_mut().find(|p| p.folder == id) {
            Some(slot) => *slot = package,
            None => {
                self.packages.push(package);
                self.packages.sort_by(|a, b| a.folder.cmp(&b.folder));
            }
        }
        let Some(code) = code else {
            self.stop(&id, cx);
            self.changed(cx);
            return;
        };
        let digest = self
            .manifest_digest(&id)
            .expect("the package was just listed as valid");
        let entry = self.saved.entry(id.clone()).or_default();
        let same = entry.enabled && entry.digest == digest;
        entry.enabled = true;
        entry.digest = digest;
        entry.disabled = None;
        self.persist();
        if !(same && self.running(&id).is_some()) {
            self.stop(&id, cx);
            let manifest = self.manifest(&id).cloned().expect("listed as valid");
            self.start(manifest, code, cx);
        }
        self.changed(cx);
    }

    fn manifest_digest(&self, id: &str) -> Option<String> {
        self.packages
            .iter()
            .find(|p| p.folder == id)?
            .outcome
            .as_ref()
            .ok()
            .map(|v| v.digest.clone())
    }

    /// Starts a fresh runtime for `manifest`, once a previous thread of it
    /// has ended.
    fn start(&mut self, manifest: Manifest, code: String, cx: &mut Context<Self>) {
        let id = manifest.id.clone();
        if self.alive.contains(&id) {
            self.after_end.insert(id, AfterEnd::Start(manifest, code));
            return;
        }
        let (wake, woken) = async_channel::bounded(1);
        let ext = Extension::start(Start {
            manifest,
            code,
            state_dir: self.dirs.data.join(&id),
            settings: self.stored_settings(&id),
            language: language::code(cx),
            app_start: self.app_start,
            wake,
        });
        // Its pings reach the pump; its channel closing means its thread
        // ended (storage saved), which a new start or a removal waits for.
        let (pump, ended, name) = (self.wake.clone(), self.ended_tx.clone(), id.clone());
        cx.background_executor()
            .spawn(async move {
                while woken.recv().await.is_ok() {
                    let _ = pump.try_send(());
                }
                let _ = ended.try_send(name);
                let _ = pump.try_send(());
            })
            .detach();
        self.alive.insert(id.clone());
        self.last_logs.remove(&id);
        self.canvases.remove(&id);
        self.running.push(Running { id, ext });
    }

    /// Stops extension `id`'s runtime (its thread ends by itself) and drops
    /// its notices, its overlay and its place in the overlay line.
    fn stop(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(at) = self.running.iter().position(|r| r.id == id) else {
            return;
        };
        let running = self.running.remove(at);
        running.ext.stop();
        self.last_logs
            .insert(running.id.clone(), running.ext.logs());
        let shown = self.notices.remove_extension(id);
        self.shown.retain(|key, _| key.extension != id);
        self.showing(shown);
        self.overlays.retain(|(waiting, _)| waiting != id);
        if self.playing.as_ref().is_some_and(|p| p.id == id) {
            self.end_overlay();
        }
        self.redraw(cx);
    }

    /// Notices that just became visible: their timeouts start now.
    fn showing(&mut self, keys: Vec<NoticeKey>) {
        let now = Instant::now();
        for key in keys {
            self.shown.insert(key, now);
        }
    }

    /// When the pump must wake without a ping: a notice's timeout or the
    /// overlay's end.
    fn next_due(&self) -> Option<Instant> {
        let timeouts = self
            .notices
            .center()
            .into_iter()
            .chain(self.notices.corners())
            .filter_map(|e| Some(*self.shown.get(&e.key)? + e.notice.timeout?));
        timeouts.chain(self.playing.as_ref().map(|p| p.ends)).min()
    }

    /// One wake of the pump: ended threads, then up to
    /// [`OUTPUTS_PER_WAKE`] outputs round-robin, a new frame, timeouts and
    /// the overlay's end. Returns whether outputs were left.
    fn drain(&mut self, cx: &mut Context<Self>) -> bool {
        while let Ok(id) = self.ended.try_recv() {
            self.alive.remove(&id);
            match self.after_end.remove(&id) {
                Some(AfterEnd::Start(manifest, code)) => {
                    self.start(manifest, code, cx);
                    self.changed(cx);
                }
                Some(AfterEnd::Delete(package, data)) => delete(package, data, cx),
                None => {}
            }
        }
        let mut taken = Vec::new();
        let count = self.running.len();
        if count > 0 {
            let (mut at, mut empty) = (self.cursor % count, 0);
            while taken.len() < OUTPUTS_PER_WAKE && empty < count {
                let running = &self.running[at];
                match running.ext.take(1).pop() {
                    Some(output) => {
                        empty = 0;
                        taken.push((running.id.clone(), output));
                    }
                    None => empty += 1,
                }
                at = (at + 1) % count;
            }
            self.cursor = at;
        }
        let more = taken.len() == OUTPUTS_PER_WAKE;
        let (mut redraw, mut changed) = (false, false);
        for (id, output) in taken {
            match output {
                Output::Notice {
                    id: notice,
                    revision,
                    notice: body,
                } => {
                    let shown = self.notices.post(&id, &notice, revision, body);
                    self.showing(shown);
                    redraw = true;
                }
                Output::CloseNotice { id: notice } => {
                    let key = NoticeKey::new(&id, &notice);
                    if let Some(closed) = self.notices.close(&id, &notice) {
                        self.shown.remove(&key);
                        self.showing(closed.shown);
                        redraw = true;
                    }
                }
                Output::Overlay { ms } => {
                    self.play(&id, Duration::from_millis(ms));
                    redraw = true;
                }
                Output::Disabled(reason) => {
                    let entry = self.saved.entry(id.clone()).or_default();
                    entry.enabled = false;
                    entry.disabled = Some(Disabled::new(&reason, saved::now_secs()));
                    self.persist();
                    self.stop(&id, cx);
                    changed = true;
                }
                // Already in the runtime's log.
                Output::Log(_) => changed = true,
            }
        }
        let now = Instant::now();
        let expired: Vec<(NoticeKey, u64)> = self
            .notices
            .center()
            .into_iter()
            .chain(self.notices.corners())
            .filter(|e| {
                matches!((self.shown.get(&e.key), e.notice.timeout), (Some(at), Some(t)) if now >= *at + t)
            })
            .map(|e| (e.key.clone(), e.revision))
            .collect();
        for (key, revision) in expired {
            self.dismiss(&key, revision, cx);
        }
        if self.playing.as_ref().is_some_and(|p| now >= p.ends) {
            self.end_overlay();
            redraw = true;
        }
        if let Some(frame) = self.playing.as_ref().and_then(|p| self.frame(&p.id))
            && !self
                .painted
                .as_ref()
                .is_some_and(|f| Arc::ptr_eq(f, &frame))
        {
            self.painted = Some(frame);
            redraw = true;
        }
        if redraw {
            self.redraw(cx);
        }
        if changed {
            self.changed(cx);
        }
        more
    }

    /// Extension `id` asked to play its overlay for `length`: now, or after
    /// the overlays before it. Playing again restarts its time.
    fn play(&mut self, id: &str, length: Duration) {
        let now = Instant::now();
        if let Some(playing) = self.playing.as_mut().filter(|p| p.id == id) {
            playing.ends = now + length;
        } else if let Some(waiting) = self.overlays.iter_mut().find(|(w, _)| w == id) {
            waiting.1 = length;
        } else if self.playing.is_some() {
            self.overlays.push_back((id.to_string(), length));
        } else {
            self.playing = Some(Playing {
                id: id.to_string(),
                started: now,
                ends: now + length,
            });
        }
    }

    /// The overlay ended: its canvas goes back to no area, and the next one
    /// waiting plays.
    fn end_overlay(&mut self) {
        if let Some(ended) = self.playing.take() {
            self.tell_canvas(&ended.id, (0., 0., false));
        }
        self.painted = None;
        if let Some((id, length)) = self.overlays.pop_front() {
            let now = Instant::now();
            self.playing = Some(Playing {
                id,
                started: now,
                ends: now + length,
            });
        }
    }

    fn tell_canvas(&mut self, id: &str, canvas: (f32, f32, bool)) {
        let told = self.canvases.get(id).copied().unwrap_or((0., 0., false));
        if told == canvas {
            return;
        }
        if let Some(running) = self.running(id) {
            let (width, height, moving) = canvas;
            running.ext.send(Input::Canvas {
                width,
                height,
                moving,
            });
            self.canvases.insert(id.to_string(), canvas);
        }
    }

    /// Stops every extension: their threads save storage and end. For quit.
    pub(super) fn stop_all(&mut self, cx: &mut Context<Self>) -> (usize, Receiver<String>) {
        let ids: Vec<String> = self.running.iter().map(|r| r.id.clone()).collect();
        for id in ids {
            self.stop(&id, cx);
        }
        (self.alive.len(), self.ended.clone())
    }
}

/// Deletes a removed package's folders, off the UI thread.
fn delete(package: PathBuf, data: Option<PathBuf>, cx: &mut App) {
    cx.background_executor()
        .spawn(async move {
            for dir in std::iter::once(package).chain(data) {
                if let Err(err) = std::fs::remove_dir_all(&dir)
                    && err.kind() != std::io::ErrorKind::NotFound
                {
                    eprintln!(
                        "gentle-shell-gpui: could not delete {}: {err}",
                        dir.display()
                    );
                }
            }
        })
        .detach();
}
