//! Renaming and deleting a saved session from the browser, as Pi's own
//! session picker does it (`gentle_core::sessions::manage` holds the rules):
//! a rename appends Pi's `session_info` entry to the file, or goes through
//! `set_session_name` when a tab here runs that session; a delete moves the
//! file to the system's trash once no tab shows it and no Gentle Shell runs
//! it. The file work runs off the UI thread.

use std::fs::OpenOptions;
use std::io::{self, BufRead as _, BufReader, Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use gentle_core::backend::Backend;
use gentle_core::sessions::manage::{self, DeleteBlocker, Publisher};
use gentle_core::sessions::{MAX_SCAN_BYTES, SessionSummary};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::ButtonVariant;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::*;

use super::discovery::find_session;
use super::summary::{open_regular, open_regular_with};
use super::view::{Row, Target, same_file};
use super::{Renaming, RowKey, SessionsEvent, SessionsView, Source};
use crate::features::session::{RunningConversation, SessionView};
use crate::shared::language;

/// Why a name could not be written.
#[derive(Debug)]
pub(super) enum RenameError {
    /// The file does not start with a session header.
    NotASession,
    /// Its Gentle Shell kept writing to it while the name was placed.
    Busy,
    /// No tab runs it, and one that shows another file reports the same raw
    /// path as one that shows it.
    Ambiguous,
    /// The tab that has it open closed or changed before the name was sent.
    TabChanged,
    /// The agent that runs it said no, and why.
    Refused(String),
    /// The agent that runs it went before it answered.
    NoAnswer,
    /// Its file now holds another conversation.
    Changed,
    Io(io::Error),
}

impl From<io::Error> for RenameError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// Why a session was not deleted.
#[derive(Debug)]
pub(super) enum DeleteError {
    Blocked(DeleteBlocker),
    Changed,
    Trash(String),
}

/// An entry id like Pi's (`randomUUID().slice(0, 8)`): 8 hex characters.
fn short_id() -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher as _, Hasher as _};
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u128(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos(),
    );
    format!("{:08x}", hasher.finish() as u32)
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// Name the session `id` in `path` (an already cleaned name) by appending
/// Pi's `session_info` entry. The file is opened once, to read it and to
/// append to it, so the entry goes to the file that was read, and only while
/// its header names `id`: another conversation may have taken its place.
/// The entry hangs under the file's last entry, so the file is read again if
/// it grew before the write (its Gentle Shell wrote a message meanwhile). One
/// that vanished is not created again. Blocking: call off the UI thread.
pub(super) fn append_name(path: &Path, id: &str, name: &str) -> Result<(), RenameError> {
    let Some((file, _)) = open_regular_with(path, OpenOptions::new().read(true).append(true))?
    else {
        return Err(RenameError::NotASession);
    };
    for _ in 0..3 {
        let mut reader = &file;
        let len = file.metadata()?.len();
        reader.rewind()?;
        let head = BufReader::new(reader.take(len.min(MAX_SCAN_BYTES)));
        match super::summary::header_id(head)? {
            Some(found) if found == id => {}
            Some(_) => return Err(RenameError::Changed),
            None => return Err(RenameError::NotASession),
        }
        let ends_with_newline = len == 0 || {
            let mut last = [0u8; 1];
            reader.seek(SeekFrom::Start(len - 1))?;
            reader.read_exact(&mut last)?;
            last[0] == b'\n'
        };
        reader.rewind()?;
        let lines = BufReader::new(reader.take(len))
            .split(b'\n')
            .map_while(Result::ok)
            .map(|line| {
                String::from_utf8(line)
                    .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
            });
        let timestamp = gentle_core::usage::time::format_iso_ms(now_ms());
        let entry =
            manage::session_info_append(lines, ends_with_newline, name, &timestamp, short_id)
                .map_err(|_| RenameError::NotASession)?;
        if file.metadata()?.len() != len {
            continue;
        }
        (&file).write_all(entry.as_bytes())?;
        return Ok(());
    }
    Err(RenameError::Busy)
}

/// Whether `pid` is a process of this computer that still runs.
fn process_exists(pid: u32) -> bool {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

    let pid = Pid::from_u32(pid);
    let mut system = System::new();
    system.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), ProcessRefreshKind::new());
    system.process(pid).is_some()
}

/// The text of the desktop snapshot at `path`, an error when what is there by
/// now is no regular file ([`open_regular`]).
pub(super) fn read_snapshot(path: &Path) -> io::Result<String> {
    let (mut file, _) = open_regular(path)?.ok_or(io::ErrorKind::InvalidData)?;
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    Ok(text)
}

/// The publishers of the live Gentle Shell desktop snapshots for session
/// `id` under the agent home: one per Gentle Shell that runs it, in a
/// terminal or in an app (`<agent>/desktop/sessions/*.json`). No snapshot
/// folder is no publisher. A check that can't complete (the folder or an
/// entry can't be listed, a snapshot that may be this session's is too
/// large to read, or can't be read or parsed) counts as a publisher nothing proves gone
/// ([`Publisher::Unknown`]), so the delete waits; a snapshot removed
/// meanwhile (its Gentle Shell exited) is none. Gentle Shell names a
/// snapshot after its session (`<sessionId>.json`, an id that isn't a plain
/// `[A-Za-z0-9_-]{1,128}` name gets a hashed one), so an unreadable or
/// oversized snapshot under another plain id's name is that session's and
/// is skipped.
fn publishers(agent: &Path, id: &str) -> Vec<Publisher> {
    /// Gentle Shell's own bound for a snapshot it would sweep.
    const MAX_SNAPSHOT_BYTES: u64 = 2 * 1024 * 1024;
    let gone = |error: &io::Error| error.kind() == io::ErrorKind::NotFound;
    // Whether a snapshot named `path` may be this session's: its own name
    // when the id is a plain name; any name when it is hashed.
    let plain_id = (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    let may_be_ours = |path: &Path| !plain_id || path.file_stem().is_some_and(|stem| stem == id);
    let entries = match std::fs::read_dir(agent.join("desktop").join("sessions")) {
        Ok(entries) => entries,
        Err(error) if gone(&error) => return Vec::new(),
        Err(_) => return vec![Publisher::Unknown],
    };
    let mut found = Vec::new();
    for entry in entries {
        let path = match entry {
            Ok(entry) => entry.path(),
            Err(_) => {
                found.push(Publisher::Unknown);
                continue;
            }
        };
        if path.extension().is_none_or(|e| e != "json") {
            continue;
        }
        let text = match std::fs::metadata(&path) {
            Ok(m) if !m.is_file() => continue,
            Ok(m) if m.len() > MAX_SNAPSHOT_BYTES => {
                found.extend(may_be_ours(&path).then_some(Publisher::Unknown));
                continue;
            }
            Ok(_) => read_snapshot(&path),
            Err(error) => Err(error),
        };
        let publisher = match text {
            Ok(text) if serde_json::from_str::<serde_json::Value>(&text).is_err() => {
                may_be_ours(&path).then_some(Publisher::Unknown)
            }
            Ok(text) => manage::feed_publisher(&text, id),
            Err(error) if gone(&error) => None,
            Err(_) => may_be_ours(&path).then_some(Publisher::Unknown),
        };
        found.extend(publisher);
    }
    found
}

/// The agent home of the store that keeps a session, where a Gentle Shell
/// running it publishes its snapshot, and the backend that home belongs to;
/// with the app's own agent home when it is another one (a Gentle Shell
/// there may run the same transcript, through a session folder both share).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SessionHome {
    agent: PathBuf,
    owner: Backend,
    app: Option<(PathBuf, Backend)>,
}

impl SessionHome {
    /// `home`: an agent home and the backend it belongs to; `app`: the home
    /// the app reads and its owner (one `backend::app_agent_home`
    /// snapshot), also checked when it isn't `home`.
    pub(super) fn new(home: (PathBuf, Backend), app: &(PathBuf, Backend)) -> Self {
        let (agent, owner) = home;
        let app = (app.0 != agent).then(|| app.clone());
        Self { agent, owner, app }
    }

    /// Every agent home whose snapshots guard the session, with its owner:
    /// the store's, then the app's when it differs.
    fn homes(&self) -> impl Iterator<Item = (&Path, &Backend)> {
        std::iter::once((self.agent.as_path(), &self.owner)).chain(
            self.app
                .iter()
                .map(|(agent, owner)| (agent.as_path(), owner)),
        )
    }

    /// The backend the store this home came from belongs to.
    pub(super) fn owner(&self) -> &Backend {
        &self.owner
    }
}

/// Whether a snapshot's pid in a home owned by `owner` is a process of this
/// computer, with `saved` the backend saved now: only when the home is this
/// computer's and so is the saved backend. A home that fell back to this
/// computer's while a WSL distro is saved (the distro's home wasn't found)
/// may hold that distro's Gentle Shells, whose pids aren't this computer's.
fn local_pids(owner: &Backend, saved: &Backend) -> bool {
    *owner == Backend::Local && *saved == Backend::Local
}

/// What stops `session` from being deleted now: a tab of this window that
/// shows it (`open`, the tabs' conversation files), or a Gentle Shell that
/// runs it, publishing its snapshot in `home`, the agent home whose store
/// keeps the session (or in the app's own, when that is another:
/// [`SessionHome::homes`]). A snapshot's pid proves its Gentle Shell gone
/// only when it is this computer's ([`local_pids`], per home, with `saved`,
/// the backend saved as the check runs): a WSL distro's or a VM's pids are
/// not. Blocking: call off the UI thread.
pub(super) fn delete_blocker(
    session: &SessionSummary,
    open: &[PathBuf],
    home: &SessionHome,
    saved: &Backend,
) -> Option<DeleteBlocker> {
    delete_blocker_in(session, open, home, None, saved)
}

/// [`delete_blocker`] also checking `current_app`, the app's agent home and
/// its owner read now, when it is given: the final check before trashing
/// keeps guarding the session when the app's home changed since the delete
/// was first checked.
fn delete_blocker_in(
    session: &SessionSummary,
    open: &[PathBuf],
    home: &SessionHome,
    current_app: Option<&(PathBuf, Backend)>,
    saved: &Backend,
) -> Option<DeleteBlocker> {
    if open.iter().any(|file| same_file(file, &session.path)) {
        return Some(DeleteBlocker::OpenInTab);
    }
    home.homes()
        .chain(
            current_app
                .into_iter()
                .map(|(agent, owner)| (agent.as_path(), owner)),
        )
        .find_map(|(agent, owner)| {
            let local = local_pids(owner, saved);
            manage::delete_blocker(false, &publishers(agent, &session.id), |pid| {
                local && !process_exists(pid)
            })
        })
}

/// Move `session`'s file to the trash, checking the guard again right
/// before in `home` and `current_app` (the app's agent home and its owner
/// read now, when given) with `saved` read now ([`delete_blocker_in`]).
/// Then reads the file's session header fresh from disk, refusing when the
/// path now holds another conversation, no longer reads as a session or
/// can't be read; a missing file is left for the trash move to report as
/// before. A short window remains between that read and the move, because
/// the platform trash takes a path. Blocking: call off the UI thread.
pub(super) fn trash_session(
    session: &SessionSummary,
    open: &[PathBuf],
    home: &SessionHome,
    current_app: Option<&(PathBuf, Backend)>,
    saved: &Backend,
) -> Result<(), DeleteError> {
    if let Some(blocker) = delete_blocker_in(session, open, home, current_app, saved) {
        return Err(DeleteError::Blocked(blocker));
    }
    match confirmed_file(&session.path, &session.id) {
        ConfirmedFile::Changed => return Err(DeleteError::Changed),
        ConfirmedFile::Unreadable(error) => return Err(DeleteError::Trash(error)),
        ConfirmedFile::Same | ConfirmedFile::Missing => {}
    }
    crate::platform::trash::move_to_trash(&session.path).map_err(DeleteError::Trash)
}

/// What a fresh read of the file a delete confirmed says about it.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum ConfirmedFile {
    /// The file is gone: leave the outcome to the trash move, as before.
    Missing,
    /// Its header still names the confirmed session.
    Same,
    /// It exists but holds another id or no longer reads as a session.
    Changed,
    /// It couldn't be read, and why: what it holds now is unknown.
    Unreadable(String),
}

/// Read `path` fresh from disk (never through the summary cache) and compare
/// its session header with `id`. Blocking: call off the UI thread.
pub(super) fn confirmed_file(path: &Path, id: &str) -> ConfirmedFile {
    match super::summary::session_id(path) {
        Ok(Some(found)) if found == id => ConfirmedFile::Same,
        Ok(_) => ConfirmedFile::Changed,
        Err(error) if error.kind() == io::ErrorKind::NotFound => ConfirmedFile::Missing,
        Err(error) => ConfirmedFile::Unreadable(error.to_string()),
    }
}

/// The listed session's file, with the home of the store that keeps it: a
/// file row's own, carried from the store it was listed from, else (none
/// was) the one `cwd`'s listing reads now; found by id for one Gentle Shell
/// listed, in the homes `cwd`'s listing and the app read now. Blocking:
/// call off the UI thread.
fn locate(target: Target, cwd: &Path) -> Option<(SessionSummary, SessionHome)> {
    use crate::features::backend::{app_agent_home, for_tab, listing_home};
    locate_with(
        target,
        |id| {
            let app = app_agent_home();
            let (session, home) = find_session(&app, cwd, id)?;
            Some((session, SessionHome::new(home, &app)))
        },
        || {
            let app = app_agent_home();
            SessionHome::new(listing_home(&for_tab(cwd), &app), &app)
        },
    )
}

/// [`locate`]'s rule, with `find` looking a Gentle Shell's session up by id
/// and `listing` resolving the home `cwd`'s listing reads.
pub(super) fn locate_with(
    target: Target,
    find: impl FnOnce(&str) -> Option<(SessionSummary, SessionHome)>,
    listing: impl FnOnce() -> SessionHome,
) -> Option<(SessionSummary, SessionHome)> {
    match target {
        Target::File(session, home) => Some((*session, home.unwrap_or_else(listing))),
        Target::Shell(entry) => find(&entry.id),
    }
}

impl SessionsView {
    /// Whether this is another machine's tab, whose sessions are files on
    /// that machine: renaming or deleting one would look for it on this
    /// computer. It says so, naming the machine.
    fn refuse_remote_manage(&mut self, cx: &mut Context<Self>) -> bool {
        if self.machine.is_none() {
            return false;
        }
        self.error = Some(self.machine_text("sessions.error.remote_manage", cx));
        cx.notify();
        true
    }

    /// The open tabs' files, each as its tab reports it and as this computer
    /// spells it ([`super::OpenTab::host_file`]).
    fn open_files(&self, cx: &App) -> Vec<(PathBuf, PathBuf)> {
        self.open_tabs
            .iter()
            .map(|tab| (tab.file.clone(), tab.host_file(cx)))
            .collect()
    }

    /// The name field of `row`, when its name is being edited.
    pub(super) fn renaming_input(&self, row: Row) -> Option<Entity<InputState>> {
        let renaming = self.renaming.as_ref()?;
        let same = match (row, &renaming.target) {
            (Row::File(session), Target::File(target, _)) => session.path == target.path,
            (Row::Shell(entry), Target::Shell(target)) => entry.id == target.id,
            _ => false,
        };
        same.then(|| renaming.input.clone())
    }

    /// Edit `target`'s name in its row, starting from the name it has.
    pub(super) fn start_rename(
        &mut self,
        target: &Target,
        title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.finish_rename(false, window, cx);
        if self.refuse_remote_manage(cx) {
            return;
        }
        let name = match target {
            Target::File(session, _) => session.name.clone(),
            Target::Shell(entry) => entry.name.clone(),
        }
        .unwrap_or_default();
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(name)
                .placeholder(title)
        });
        let subscription = cx.subscribe_in(
            &input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                // Enter saves, and so does clicking away, as in the Files tree.
                InputEvent::PressEnter { .. } | InputEvent::Blur => {
                    this.finish_rename(true, window, cx)
                }
                _ => {}
            },
        );
        input.update(cx, |state, cx| {
            state.focus(window, cx);
            state.select_all(window, cx);
        });
        self.error = None;
        self.renaming = Some(Renaming {
            target: target.clone(),
            input,
            _subscription: subscription,
        });
        cx.notify();
    }

    /// End the rename in progress, saving the typed name when `commit` (a
    /// blank one saves nothing, as in Pi).
    pub(super) fn finish_rename(
        &mut self,
        commit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(renaming) = self.renaming.take() else {
            return;
        };
        if renaming.input.focus_handle(cx).is_focused(window) {
            self.filter.update(cx, |state, cx| state.focus(window, cx));
        }
        cx.notify();
        let typed = renaming.input.read(cx).value().to_string();
        let Some(name) = commit.then(|| manage::clean_name(&typed)).flatten() else {
            return;
        };
        let unchanged = match &renaming.target {
            Target::File(session, _) => session.name.as_deref() == Some(name.as_str()),
            Target::Shell(entry) => entry.name.as_deref() == Some(name.as_str()),
        };
        if !unchanged {
            self.rename(renaming.target, name, cx);
        }
    }

    /// Name `target`: through the tab whose backend runs it (it keeps the
    /// session in memory and its title follows), else in the file. The row
    /// takes the name once it is written or that backend confirms it.
    fn rename(&mut self, target: Target, name: String, cx: &mut Context<Self>) {
        let key = target.key();
        let cwd = self.cwd.clone();
        // What each tab shows and runs now, which it may not once the files
        // are compared.
        let open: Vec<_> = self
            .open_tabs
            .iter()
            .zip(self.open_files(cx))
            .map(|(tab, files)| Shown {
                files,
                running: tab.session.as_ref().and_then(|weak| {
                    let tab = weak.upgrade()?;
                    let tab = tab.read(cx);
                    let running = tab.running_conversation()?;
                    let host = super::reported_on_host(&running.file, tab);
                    Some((weak.clone(), running, host))
                }),
            })
            .collect();
        self._manage = cx.spawn(async move |this, cx| {
            let found = cx
                .background_executor()
                .spawn(async move {
                    // A file row names its file: nothing to ask the backend.
                    let (path, id) = match target {
                        Target::File(session, _) => (session.path, session.id),
                        Target::Shell(entry) => {
                            let app = crate::features::backend::app_agent_home();
                            let found = find_session(&app, &cwd, &entry.id)?.0;
                            (found.path, found.id)
                        }
                    };
                    let files = open.iter().map(|tab| tab.files.clone()).collect();
                    let (shown, ambiguous) = shown_tabs(files, &path);
                    let (hosts, running): (Vec<PathBuf>, Vec<_>) = open
                        .into_iter()
                        .filter(|tab| same_file(&tab.files.1, &path))
                        .map(|tab| (tab.files.1, tab.running))
                        .unzip();
                    let running = running
                        .into_iter()
                        .flatten()
                        .find(|(_, _, host)| same_file(host, &path))
                        .map(|(tab, running, _)| (tab, running));
                    Some((path, id, shown, hosts, ambiguous, running))
                })
                .await;
            let Some((path, id, shown, hosts, ambiguous, running)) = found else {
                let _ = this.update(cx, |this, cx| {
                    this.error = Some(language::text(cx, "sessions.error.missing"));
                    cx.notify();
                });
                return;
            };
            let sent = this.update(cx, |this, cx| match &running {
                Some((tab, running)) => this
                    .rename_in_tab(tab, running, &key, &name, cx)
                    .map(|()| true),
                // Its agent started meanwhile: the file is no longer the
                // app's to write.
                None if this.runs_one_of(&hosts, cx) => Err(RenameError::TabChanged),
                // Its tabs are named by the path they report, which another
                // conversation's tab reports too.
                None if ambiguous => Err(RenameError::Ambiguous),
                None => Ok(false),
            });
            let written = match sent {
                // Its answer settles it, or the screen closed.
                Ok(Ok(true)) | Err(_) => return,
                Ok(Ok(false)) => {
                    let name = name.clone();
                    cx.background_executor()
                        .spawn(async move { append_name(&path, &id, &name) })
                        .await
                }
                Ok(Err(error)) => Err(error),
            };
            let _ = this.update(cx, |this, cx| {
                let named = written.is_ok();
                this.rename_ended(&key, &name, written, cx);
                if named && !shown.is_empty() {
                    cx.emit(SessionsEvent::Renamed { files: shown, name });
                }
            });
        });
    }

    /// Whether a tab's running backend has one of `files`, as this computer
    /// spells them, open now.
    fn runs_one_of(&self, files: &[PathBuf], cx: &App) -> bool {
        self.open_tabs.iter().any(|tab| {
            tab.session
                .as_ref()
                .and_then(|tab| tab.upgrade())
                .is_some_and(|tab| {
                    let tab = tab.read(cx);
                    tab.live_session_file()
                        .is_some_and(|file| files.contains(&super::reported_on_host(file, tab)))
                })
        })
    }

    /// Rename through `tab`, as long as its backend still has `running`
    /// open: the command names whatever that backend shows. The row `key`
    /// follows its answer.
    fn rename_in_tab(
        &self,
        tab: &WeakEntity<SessionView>,
        running: &RunningConversation,
        key: &RowKey,
        name: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), RenameError> {
        let tab = tab
            .upgrade()
            .filter(|tab| tab.read(cx).still_runs(running))
            .ok_or(RenameError::TabChanged)?;
        let answered = tab.update(cx, |tab, cx| tab.rename_answered(name.to_string(), cx));
        let (key, name) = (key.clone(), name.to_string());
        cx.spawn(async move |this, cx| {
            let named = match answered.recv().await {
                Ok(answer) => answer.map_err(RenameError::Refused),
                Err(_) => Err(RenameError::NoAnswer),
            };
            let _ = this.update(cx, |this, cx| this.rename_ended(&key, &name, named, cx));
        })
        .detach();
        Ok(())
    }

    /// Show the new name in the row `key`, or why it keeps the one it has.
    fn rename_ended(
        &mut self,
        key: &RowKey,
        name: &str,
        named: Result<(), RenameError>,
        cx: &mut Context<Self>,
    ) {
        match named {
            Ok(()) => self.renamed(key, name),
            Err(error) => self.error = Some(rename_error(&error, cx)),
        }
        cx.notify();
    }

    /// Show the new name in the row, without reading the list again.
    fn renamed(&mut self, key: &RowKey, name: &str) {
        match key {
            RowKey::File(path) => {
                for session in self.sessions.iter_mut().filter(|s| &s.path == path) {
                    session.name = Some(name.to_string());
                }
            }
            RowKey::Shell(id) => {
                for entry in self.entries.iter_mut().filter(|e| &e.id == id) {
                    entry.name = Some(name.to_string());
                }
            }
        }
    }

    /// Ask before deleting `target` (titled `title`), once nothing stops it;
    /// otherwise say what does.
    pub(super) fn ask_delete(
        &mut self,
        target: &Target,
        title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.refuse_remote_manage(cx) {
            return;
        }
        self.error = None;
        let target = target.clone();
        let cwd = self.cwd.clone();
        let open = on_host(self.open_files(cx));
        self._manage = cx.spawn_in(window, async move |this, cx| {
            let checked = cx
                .background_executor()
                .spawn(async move {
                    let (session, home) = locate(target, &cwd)?;
                    let saved = crate::features::backend::saved();
                    let blocker = delete_blocker(&session, &open, &home, &saved);
                    Some((session, home, blocker))
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                match checked {
                    None => this.error = Some(language::text(cx, "sessions.error.missing")),
                    Some((_, _, Some(blocker))) => this.error = Some(blocked(blocker, &title, cx)),
                    Some((session, home, None)) => {
                        this.confirm_delete(session, home, title, window, cx)
                    }
                }
                cx.notify();
            });
        });
    }

    fn confirm_delete(
        &mut self,
        session: SessionSummary,
        home: SessionHome,
        title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let heading = format!(
            "{} \u{201c}{title}\u{201d}?",
            language::text(cx, "sessions.delete.title_prefix")
        );
        let description = language::text(cx, "sessions.delete.why");
        let ok = language::text(cx, "sessions.delete.ok");
        let this = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (this, session, home, title) =
                (this.clone(), session.clone(), home.clone(), title.clone());
            alert
                .title(heading.clone())
                .description(description.clone())
                .ok_text(ok.clone())
                .ok_variant(ButtonVariant::Danger)
                .show_cancel(true)
                .on_ok(move |_, _, cx| {
                    let (session, home, title) = (session.clone(), home.clone(), title.clone());
                    let _ = this.update(cx, |this, cx| this.delete(session, home, title, cx));
                    true
                })
        });
    }

    /// Trash `session`, kept by the store in `home` ([`locate`]).
    fn delete(
        &mut self,
        session: SessionSummary,
        home: SessionHome,
        title: String,
        cx: &mut Context<Self>,
    ) {
        let open = on_host(self.open_files(cx));
        self._manage = cx.spawn(async move |this, cx| {
            let path = session.path.clone();
            let id = session.id.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    let saved = crate::features::backend::saved();
                    let app_now = crate::features::backend::app_agent_home();
                    trash_session(&session, &open, &home, Some(&app_now), &saved)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(()) => this.deleted(&path, &id),
                    Err(DeleteError::Blocked(blocker)) => {
                        this.error = Some(blocked(blocker, &title, cx))
                    }
                    Err(DeleteError::Changed) => this.error = Some(changed_refusal(&title, cx)),
                    Err(DeleteError::Trash(error)) => {
                        this.error = Some(format!(
                            "{} \u{201c}{title}\u{201d} {}: {error}",
                            language::text(cx, "sessions.delete.failed_prefix"),
                            language::text(cx, "sessions.delete.failed_suffix")
                        ))
                    }
                }
                cx.notify();
            });
        });
    }

    /// Drop the deleted session's row, from either source.
    fn deleted(&mut self, path: &Path, id: &str) {
        match self.source {
            Source::Shell => self.entries.retain(|entry| entry.id != id),
            Source::Undecided | Source::Files | Source::Unserved => {
                self.sessions.retain(|session| session.path != path)
            }
        }
    }
}

/// An open tab as a rename compares it.
struct Shown {
    /// Its file, as in [`SessionsView::open_files`].
    files: (PathBuf, PathBuf),
    /// Its tab and what its agent had open, with that file as this computer
    /// spells it.
    running: Option<(WeakEntity<SessionView>, RunningConversation, PathBuf)>,
}

/// The open tabs' files ([`SessionsView::open_files`]) as this computer
/// spells them, the way a delete compares them with the session's.
fn on_host(open: Vec<(PathBuf, PathBuf)>) -> Vec<PathBuf> {
    open.into_iter().map(|(_, host)| host).collect()
}

/// The files of the open tabs (`open`, each as its tab reports it and as
/// this computer spells it) that show the session at `path`, as those tabs
/// report them: the spelling a rename through a tab and its title look for.
/// Blocking when spellings differ ([`same_file`]): call off the UI thread.
pub(super) fn tabs_showing(open: Vec<(PathBuf, PathBuf)>, path: &Path) -> Vec<PathBuf> {
    open.into_iter()
        .filter(|(_, host)| same_file(host, path))
        .map(|(file, _)| file)
        .collect()
}

/// [`tabs_showing`] and whether one of those raw paths is also reported by
/// another open tab that maps to a different host file: naming the tabs by
/// raw path ([`SessionsEvent::Renamed`]) would then name the wrong
/// conversation.
fn shown_tabs(open: Vec<(PathBuf, PathBuf)>, path: &Path) -> (Vec<PathBuf>, bool) {
    let shown = tabs_showing(open.clone(), path);
    let ambiguous = open
        .iter()
        .any(|(file, host)| shown.contains(file) && !same_file(host, path));
    (shown, ambiguous)
}

/// What a blocked delete says.
pub(super) fn blocked(blocker: DeleteBlocker, title: &str, cx: &App) -> String {
    let suffix = match blocker {
        DeleteBlocker::OpenInTab => "sessions.delete.open_in_tab",
        DeleteBlocker::Running => "sessions.delete.running",
        DeleteBlocker::Unverified => "sessions.delete.unverified",
    };
    format!("\u{201c}{title}\u{201d} {}", language::text(cx, suffix))
}

/// What a delete refused because its file now holds another conversation
/// says.
pub(super) fn changed_refusal(title: &str, cx: &App) -> String {
    format!(
        "\u{201c}{title}\u{201d} {}",
        language::text(cx, "sessions.delete.changed")
    )
}

fn rename_error(error: &RenameError, cx: &App) -> String {
    let why = match error {
        RenameError::NotASession => language::text(cx, "sessions.rename.not_a_session"),
        RenameError::Busy => language::text(cx, "sessions.rename.busy"),
        RenameError::Ambiguous => language::text(cx, "sessions.rename.ambiguous"),
        RenameError::TabChanged => language::text(cx, "sessions.rename.tab_changed"),
        RenameError::Refused(why) => why.clone(),
        RenameError::NoAnswer => language::text(cx, "sessions.rename.no_answer"),
        RenameError::Changed => language::text(cx, "sessions.rename.changed"),
        RenameError::Io(error) => error.to_string(),
    };
    format!("{}: {why}", language::text(cx, "sessions.rename.failed"))
}
