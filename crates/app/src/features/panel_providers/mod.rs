//! Panel providers: programs named in `settings.json`'s `panelProviders`
//! that the app runs for as long as it runs, one each for every window.
//! Each prints `gentle-shell.panel/v1` panels as JSON lines on stdout and
//! reads `{"type":"action","id":"…"}` lines on stdin when one of its
//! buttons is clicked (`gentle_core::panel_provider`,
//! `docs/integrations.md#panel-providers`). Their icons sit in the right
//! rail of every window, after the built-in tools; the panel itself is the
//! extension panel dock (`features/extension_panels`).

mod process;

use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gentle_core::extension_panel::Panel;
use gentle_core::panel_provider::{self as core, Backoff, LogoFormat, ProviderConfig};
use gpui_kit::*;

use process::{Event, Process};

/// The longest quitting waits on providers: the app's quit handlers block.
const QUIT_WAIT: Duration = Duration::from_secs(2);
/// How long a provider may clean up after SIGTERM before it is killed.
const STOP_GRACE: Duration = Duration::from_millis(1500);

/// Where a provider is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    /// Started, with no panel since.
    Starting,
    Running,
    /// It exited; it starts again after the backoff.
    Restarting,
    /// It exited too often; it stays stopped until the app restarts. Its
    /// last stderr line, if any.
    Failed(Option<String>),
}

impl State {
    /// The catalog key that names it.
    pub fn label_key(&self) -> &'static str {
        match self {
            Self::Starting => "panel_providers.state.starting",
            Self::Running => "panel_providers.state.running",
            Self::Restarting => "panel_providers.state.restarting",
            Self::Failed(_) => "panel_providers.state.failed",
        }
    }
}

pub struct Provider {
    config: ProviderConfig,
    state: State,
    panel: Option<Rc<Panel>>,
    /// The configured rail icon, when it is a valid SVG.
    icon: Option<Arc<[u8]>>,
    /// The configured header logo, when it is a valid image.
    logo: Option<Arc<Image>>,
    process: Option<Process>,
    started: Instant,
    backoff: Backoff,
    last_stderr: Option<String>,
    _events: Task<()>,
    _restart: Task<()>,
}

impl Provider {
    pub fn id(&self) -> &str {
        &self.config.id
    }

    pub fn state(&self) -> &State {
        &self.state
    }

    pub fn panel(&self) -> Option<Rc<Panel>> {
        self.panel.clone()
    }

    pub fn icon(&self) -> Option<Arc<[u8]>> {
        self.icon.clone()
    }

    pub fn logo(&self) -> Option<Arc<Image>> {
        self.logo.clone()
    }

    /// The name its rail icon and the Integrations list show: its panel's
    /// title, else its id.
    pub fn title(&self) -> SharedString {
        self.panel
            .as_ref()
            .map_or_else(|| self.config.id.clone(), |panel| panel.title.clone())
            .into()
    }

    /// The program it runs, as Integrations lists it.
    pub fn command_line(&self) -> String {
        self.config.command.join(" ")
    }

    /// Whether its actions can be sent now.
    pub fn accepts_actions(&self) -> bool {
        self.state == State::Running && self.process.is_some()
    }
}

pub struct Providers {
    list: Vec<Provider>,
    quitting: bool,
    _quit: Subscription,
}

struct ProvidersGlobal(Entity<Providers>);

impl Global for ProvidersGlobal {}

/// The app's providers, when `settings.json` names any.
pub fn providers(cx: &App) -> Option<Entity<Providers>> {
    cx.try_global::<ProvidersGlobal>()
        .map(|global| global.0.clone())
}

/// Start the providers `settings.json` names (read once: no hot reload).
pub fn init(cx: &mut App) {
    let Some(path) = crate::shared::themes::store_path() else {
        return;
    };
    let Some(value) = crate::shared::themes::read_key(&path, core::SETTINGS_KEY) else {
        return;
    };
    start(core::configs(&value), cx);
}

/// Start `configs` as the app's providers.
pub fn start(configs: Vec<ProviderConfig>, cx: &mut App) -> Entity<Providers> {
    let entity = cx.new(|cx| Providers::new(configs, cx));
    cx.set_global(ProvidersGlobal(entity.clone()));
    entity
}

impl Providers {
    fn new(configs: Vec<ProviderConfig>, cx: &mut Context<Self>) -> Self {
        let list = configs
            .into_iter()
            .map(|config| Provider {
                config,
                state: State::Starting,
                panel: None,
                icon: None,
                logo: None,
                process: None,
                started: Instant::now(),
                backoff: Backoff::default(),
                last_stderr: None,
                _events: Task::ready(()),
                _restart: Task::ready(()),
            })
            .collect::<Vec<_>>();
        for index in 0..list.len() {
            let config = list[index].config.clone();
            // Read once, off the main thread.
            cx.spawn(async move |this, cx| {
                let (icon, logo) = cx
                    .background_executor()
                    .spawn(async move {
                        (
                            config.icon.as_deref().and_then(load_icon),
                            config.logo.as_deref().and_then(load_logo),
                        )
                    })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    let provider = &mut this.list[index];
                    provider.icon = icon;
                    provider.logo = logo;
                    cx.notify();
                    cx.refresh_windows();
                });
            })
            .detach();
        }
        let mut this = Self {
            list,
            quitting: false,
            _quit: cx.on_app_quit(|this, _| {
                this.quit();
                async {}
            }),
        };
        for index in 0..this.list.len() {
            this.launch(index, cx);
        }
        this
    }

    pub fn list(&self) -> &[Provider] {
        &self.list
    }

    pub fn get(&self, id: &str) -> Option<&Provider> {
        self.list.iter().find(|provider| provider.config.id == id)
    }

    /// Start provider `index`'s program and follow what it prints.
    fn launch(&mut self, index: usize, cx: &mut Context<Self>) {
        let (events, received) = async_channel::unbounded();
        let provider = &mut self.list[index];
        provider.state = State::Starting;
        provider.started = Instant::now();
        let config = provider.config.clone();
        provider._events = cx.spawn(async move |this, cx| {
            let spawned = cx
                .background_executor()
                .spawn(async move { Process::spawn(&config, events) })
                .await;
            let started = this.update(cx, |this, cx| match spawned {
                Ok(process) => {
                    this.list[index].process = Some(process);
                    true
                }
                Err(error) => {
                    this.list[index].last_stderr = core::stderr_line(error.as_bytes());
                    this.exited(index, cx);
                    false
                }
            });
            if !matches!(started, Ok(true)) {
                return;
            }
            while let Ok(event) = received.recv().await {
                let exited = matches!(event, Event::Exited);
                if this
                    .update(cx, |this, cx| this.apply(index, event, cx))
                    .is_err()
                    || exited
                {
                    return;
                }
            }
        });
        cx.notify();
        cx.refresh_windows();
    }

    fn apply(&mut self, index: usize, event: Event, cx: &mut Context<Self>) {
        let provider = &mut self.list[index];
        match event {
            Event::Panel(panel) => {
                let titled = provider.panel.as_ref().map(|old| &old.title) != Some(&panel.title);
                let changed = provider.panel.as_deref() != Some(&panel);
                let started = provider.state != State::Running;
                provider.state = State::Running;
                if changed {
                    provider.panel = Some(Rc::new(panel));
                }
                if changed || started {
                    cx.notify();
                }
                // The rail of every window names it by its title.
                if titled || started {
                    cx.refresh_windows();
                }
            }
            Event::Stderr(line) => {
                eprintln!("panel provider {}: {line}", provider.config.id);
                provider.last_stderr = Some(line);
            }
            Event::Exited => self.exited(index, cx),
        }
    }

    /// Provider `index` exited: start it again after the backoff, or leave
    /// it failed.
    fn exited(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.quitting {
            return;
        }
        let provider = &mut self.list[index];
        provider.process = None;
        let now = Instant::now();
        let ran = now.saturating_duration_since(provider.started);
        match provider.backoff.exited(now, ran) {
            Some(wait) => {
                provider.state = State::Restarting;
                provider._restart = cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(wait).await;
                    let _ = this.update(cx, |this, cx| {
                        if !this.quitting {
                            this.launch(index, cx);
                        }
                    });
                });
            }
            None => provider.state = State::Failed(provider.last_stderr.clone()),
        }
        cx.notify();
        cx.refresh_windows();
    }

    /// Action `action` of provider `id`'s panel was clicked: tell it.
    /// False when it isn't running (the button is disabled then).
    pub fn send_action(&mut self, id: &str, action: &str) -> bool {
        let Some(provider) = self.list.iter().find(|provider| provider.config.id == id) else {
            return false;
        };
        provider.accepts_actions()
            && provider
                .process
                .as_ref()
                .is_some_and(|process| process.send(core::action_message(action)))
    }

    /// The app is quitting: stop every provider and what it started, all
    /// at once and for at most [`QUIT_WAIT`].
    pub(crate) fn quit(&mut self) {
        self.quitting = true;
        let (done, all_done) = std::sync::mpsc::channel::<()>();
        for provider in &mut self.list {
            provider._restart = Task::ready(());
            if let Some(process) = provider.process.take() {
                let done = done.clone();
                std::thread::spawn(move || {
                    process.stop(STOP_GRACE);
                    drop(done);
                });
            }
        }
        drop(done);
        let _ = all_done.recv_timeout(QUIT_WAIT);
    }
}

/// The bytes of `path`, when it is a file of at most `max` bytes.
fn read_capped(path: &Path, max: usize) -> Option<Vec<u8>> {
    use std::io::Read as _;
    let file = std::fs::File::open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(max as u64 + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() <= max).then_some(bytes)
}

/// A provider's rail icon: an SVG of at most 64 KiB that parses; else none
/// (the puzzle piece).
pub(crate) fn load_icon(path: &Path) -> Option<Arc<[u8]>> {
    let bytes = read_capped(path, core::ICON_MAX_BYTES)?;
    if !core::icon_svg(&bytes) {
        return None;
    }
    resvg::usvg::Tree::from_data(&bytes, &Default::default()).ok()?;
    Some(bytes.into())
}

/// A provider's header logo: a PNG, JPEG or SVG of at most 1 MiB and 4096
/// px per side, checked as project logos are; else none.
pub(crate) fn load_logo(path: &Path) -> Option<Arc<Image>> {
    let bytes = read_capped(path, core::LOGO_MAX_BYTES)?;
    let format = match core::logo_format(&bytes)? {
        LogoFormat::Png => ImageFormat::Png,
        LogoFormat::Jpeg => ImageFormat::Jpeg,
        LogoFormat::Svg => ImageFormat::Svg,
    };
    let (_, bytes) = crate::features::workspace::checked_logo(bytes).ok()?;
    Some(Arc::new(Image::from_bytes(format, bytes)))
}

#[cfg(test)]
pub(crate) mod tests;
