//! Embedded Machines configuration and on-demand session discovery.
use std::{collections::{BTreeMap, BTreeSet}, sync::Arc};

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{Icon, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{
    AgentStatus, Config, ExternalDiscovery, ProcessState, Remote, Session, Snapshot, State,
    attachment::{self, Key, Phase}, workspaces::groups,
};
use crate::shared::ui;

const MAX_ROWS: usize = 200;

struct MachineRow {
    id: String,
    name: String,
    remote: Option<Remote>,
    state: Option<State>,
    enabled: bool,
    sessions: usize,
    installing: bool,
}

#[derive(Clone, Debug)]
pub struct OpenAgent(pub super::ExternalAgentRequest);

#[derive(Clone, Debug, PartialEq, Eq)]
struct InstallReview {
    target: String,
    source: String,
}

impl InstallReview {
    fn prepare(config: &Config, target: &str, source: String) -> Option<Self> {
        (saved_machine(config, target) && super::installer::valid_source(&source))
            .then(|| Self { target: target.to_owned(), source })
    }

    fn matches(&self, saved: &Config, current: &Config, target: &str) -> bool {
        saved == current && self.target == target && saved_machine(current, target)
    }
}

pub struct ExternalSessionsView {
    source: Option<String>,
    workspace_search: Entity<InputState>,
    _search_subscription: Subscription,
    editing: bool,
    base_config: Config,
    ssh_aliases: Vec<String>,
    ssh_selected: BTreeSet<String>,
    ssh_scanning: bool,
    ssh_notice: Option<String>,
    install_source: Entity<InputState>,
    suggested_source: Option<String>,
    suggesting_source: bool,
    install_target: String,
    install_review: Option<InstallReview>,
    enabled: bool,
    automatic_local: bool,
    show_advanced: bool,
    show_add_machine: bool,
    remove_candidate: Option<String>,
    editing_machine: bool,
    advanced_local: bool,
    advanced_remote: bool,
    password_auth: bool,
    remember_password: bool,
    password: Entity<InputState>,
    pending_passwords: BTreeMap<String, Arc<super::askpass::Secret>>,
    saving: bool,
    bin: Entity<InputState>,
    cli: Entity<InputState>,
    node: Entity<InputState>,
    remote_id: Entity<InputState>,
    remote_host: Entity<InputState>,
    remote_cli: Entity<InputState>,
    remote_node: Entity<InputState>,
    remotes: Vec<Remote>,
    notice: Option<String>,
    _subscription: Subscription,
}

impl EventEmitter<OpenAgent> for ExternalSessionsView {}

impl ExternalSessionsView {
    pub fn show_sessions(&mut self, cx: &mut Context<Self>) {
        self.editing = false;
        self.install_review = None;
        cx.notify();
    }

    /// Embedded in Configuration → Machines, with no independent overlay.
    pub fn machine_settings(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let config = cx
            .try_global::<ExternalDiscovery>()
            .map(|c| c.config.clone())
            .unwrap_or_default();
        let notice = cx
            .try_global::<ExternalDiscovery>()
            .and_then(|c| c.configuration_error.clone());
        let workspace_search = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Search workspaces or machines")
        });
        let search_subscription = cx.subscribe_in(
            &workspace_search,
            window,
            |_, _, _: &InputEvent, _, cx| cx.notify(),
        );
        let password = cx.new(|cx| {
            InputState::new(window, cx).placeholder("SSH password").masked(true)
        });
        let mut input = |placeholder: &'static str, value: String| {
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .default_value(value)
            })
        };
        Self {
            source: None,
            workspace_search,
            _search_subscription: search_subscription,
            editing: true,
            base_config: config.clone(),
            ssh_aliases: Vec::new(),
            ssh_selected: BTreeSet::new(),
            ssh_scanning: false,
            ssh_notice: None,
            install_source: input("git:github.com/owner/gentle-session-bridge@commit", String::new()),
            suggested_source: None,
            suggesting_source: false,
            install_target: "local".into(),
            install_review: None,
            enabled: config.enabled,
            automatic_local: config.automatic_local,
            show_advanced: false,
            show_add_machine: false,
            remove_candidate: None,
            editing_machine: false,
            advanced_local: !config.automatic_local || config.remotes.iter().any(|r| !r.cli.is_empty()),
            advanced_remote: false,
            password_auth: false,
            remember_password: false,
            password,
            pending_passwords: BTreeMap::new(),
            saving: false,
            bin: input(
                "Absolute path to gentle-bridge-discovery",
                config.bin.to_string_lossy().into_owned(),
            ),
            cli: input(
                "Absolute path to src/cli.ts",
                config.cli.to_string_lossy().into_owned(),
            ),
            node: input(
                "Optional Node executable",
                config
                    .node
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            ),
            remote_id: input("Machine ID (e.g. linux)", String::new()),
            remote_host: input("SSH alias or user@host", String::new()),
            remote_cli: input("Absolute remote path to src/cli.ts", String::new()),
            remote_node: input("Optional remote Node executable", String::new()),
            remotes: config.remotes,
            notice,
            _subscription: cx.observe_global::<ExternalDiscovery>(|_, cx| cx.notify()),
        }
    }

    fn value(input: &Entity<InputState>, cx: &App) -> String {
        input.read(cx).value().trim().to_string()
    }

    fn add_remote(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving { return; }
        let host = Self::value(&self.remote_host, cx);
        if !super::ssh_auto::valid_host(&host) {
            self.notice = Some("Enter a valid SSH alias or user@host.".into());
            cx.notify();
            return;
        }
        let mut id = Self::value(&self.remote_id, cx);
        let cli = if self.advanced_remote { Self::value(&self.remote_cli, cx) } else { String::new() };
        let node = if self.advanced_remote { Self::value(&self.remote_node, cx) } else { String::new() };
        if id.is_empty() {
            if let Some(existing) = self.remotes.iter().find(|r| r.host == host) {
                id = existing.id.clone();
            } else {
                id = super::ssh_config::machine_id(&host, &self.remotes);
            }
        }
        if id == "local"
            || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            || (cli.is_empty() && !node.is_empty())
        {
            self.notice = Some("Invalid machine ID or manual CLI settings.".into());
            cx.notify();
            return;
        }
        if self.remotes.iter().any(|r| r.host == host && r.id != id) {
            self.notice = Some("This SSH alias is already configured.".into());
            cx.notify();
            return;
        }
        if self.password_auth && (!host.contains('@') || !cli.is_empty()) {
            self.notice = Some("Password authentication requires direct username@host and automatic discovery.".into());
            cx.notify();
            return;
        }
        if self.remotes.len() >= 32 && !self.remotes.iter().any(|r| r.id == id) {
            self.notice = Some("At most 32 remote machines are supported.".into());
            cx.notify();
            return;
        }
        if self.password_auth {
            let password = self.password.read(cx).value().to_string();
            let unchanged = self.remotes.iter().any(|r| {
                r.host == host && r.id == id && r.password_auth
                    && r.remember_password == self.remember_password
            });
            if password.is_empty() {
                let available = self.pending_passwords.contains_key(&host)
                    || cx.global::<ExternalDiscovery>().passwords.contains_key(&host)
                    || (unchanged && self.remember_password);
                if !unchanged || !available {
                    self.notice = Some("Enter the SSH password for this machine.".into());
                    cx.notify();
                    return;
                }
            } else {
                match super::askpass::Secret::new(password.into_bytes()) {
                    Ok(secret) => { self.pending_passwords.insert(host.clone(), Arc::new(secret)); }
                    Err(error) => {
                        self.notice = Some(error);
                        cx.notify();
                        return;
                    }
                }
            }
        } else {
            self.pending_passwords.remove(&host);
        }
        let remote = Remote {
            id,
            host,
            cli,
            node: (!node.is_empty()).then_some(node),
            password_auth: self.password_auth,
            remember_password: self.password_auth && self.remember_password,
        };
        if let Some(existing) = self.remotes.iter_mut().find(|r| r.id == remote.id) {
            *existing = remote;
        } else if self.remotes.len() < 32 {
            self.remotes.push(remote);
        } else {
            self.notice = Some("At most 32 remote machines are supported.".into());
            cx.notify();
            return;
        }
        for field in [
            &self.remote_id,
            &self.remote_host,
            &self.remote_cli,
            &self.remote_node,
            &self.password,
        ] {
            field.update(cx, |state, cx| state.set_value("", window, cx));
        }
        self.notice = None;
        self.advanced_remote = false;
        self.password_auth = false;
        self.remember_password = false;
        cx.notify();
    }

    fn connect_machine(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving { return; }
        self.add_remote(window, cx);
        if self.notice.is_some() { return; }
        self.enabled = true;
        self.apply(cx);
    }

    fn apply(&mut self, cx: &mut Context<Self>) {
        if self.saving { return; }
        if [
            &self.remote_id,
            &self.remote_host,
            &self.remote_cli,
            &self.remote_node,
        ]
        .iter()
        .any(|field| !Self::value(field, cx).is_empty())
            || !self.password.read(cx).value().is_empty()
        {
            self.notice = Some("Add or update the pending machine before saving.".into());
            cx.notify();
            return;
        }
        let node = Self::value(&self.node, cx);
        let config = Config {
            enabled: self.enabled,
            automatic_local: self.automatic_local,
            bin: Self::value(&self.bin, cx).into(),
            cli: Self::value(&self.cli, cx).into(),
            node: (!node.is_empty()).then(|| node.into()),
            remotes: self.remotes.clone(),
        };
        if let Err(error) = config.sources() {
            self.notice = Some(error);
            cx.notify();
            return;
        }
        let pending = self.pending_passwords.clone();
        let previous = cx.global::<ExternalDiscovery>().config.clone();
        if previous != self.base_config {
            self.notice = Some("Machine settings changed in another view. Reload saved settings before editing.".into());
            cx.notify();
            return;
        }
        let writes: Vec<_> = config.remotes.iter().filter_map(|remote| {
            if remote.password_auth && remote.remember_password {
                pending.get(&remote.host).map(|secret| (remote.host.clone(), secret.clone()))
            } else { None }
        }).collect();
        let deletes: Vec<_> = previous.remotes.iter().filter(|old| {
            old.password_auth && old.remember_password && !config.remotes.iter().any(|new| {
                new.host == old.host && new.password_auth && new.remember_password
            })
        }).map(|r| r.host.clone()).collect();

        if cx.global::<ExternalDiscovery>().saving_settings {
            self.notice = Some("Machine settings are already being applied in another view.".into());
            cx.notify();
            return;
        }
        cx.global_mut::<ExternalDiscovery>().saving_settings = true;
        self.saving = true;
        self.notice = Some("Applying machine settings…".into());
        cx.notify();
        cx.spawn(async move |this, cx| {
            for (host, secret) in writes {
                let key = super::askpass::credential_key(&host);
                let result = cx.update(|cx| cx.write_credentials(&key, &host, secret.bytes())).await;
                if result.is_err() {
                    cx.update(|cx| cx.global_mut::<ExternalDiscovery>().saving_settings = false);
                    let _ = this.update(cx, |this, cx| {
                        this.saving = false;
                        this.notice = Some("Could not save password in the system credential store. Uncheck Remember password or unlock the store.".into());
                        cx.notify();
                    });
                    return;
                }
            }
            for host in deletes {
                let key = super::askpass::credential_key(&host);
                if cx.update(|cx| cx.delete_credentials(&key)).await.is_err() {
                    cx.update(|cx| cx.global_mut::<ExternalDiscovery>().saving_settings = false);
                    let _ = this.update(cx, |this, cx| {
                        this.saving = false;
                        this.notice = Some("Could not remove a remembered password from the system credential store.".into());
                        cx.notify();
                    });
                    return;
                }
            }
            let result = cx.update(|cx| {
                let result = super::save_config(config.clone(), pending, cx);
                cx.global_mut::<ExternalDiscovery>().saving_settings = false;
                result
            });
            let _ = this.update(cx, |this, cx| {
                this.saving = false;
                match result {
                    Ok(()) => {
                        this.pending_passwords.clear();
                        this.show_add_machine = false;
                        this.editing_machine = false;
                        this.remove_candidate = None;
                        this.base_config = config;
                        this.notice = None;
                        this.editing = true;
                        this.source = None;
                    }
                    Err(error) => this.notice = Some(error),
                }
                cx.notify();
            });
        }).detach();
    }

    fn reload_machine_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving { return; }
        let config = cx.global::<ExternalDiscovery>().config.clone();
        self.enabled = config.enabled;
        self.automatic_local = config.automatic_local;
        self.advanced_local = !config.automatic_local || config.remotes.iter().any(|r| !r.cli.is_empty());
        self.show_add_machine = false;
        self.editing_machine = false;
        self.remove_candidate = None;
        self.advanced_remote = false;
        self.password_auth = false;
        self.remember_password = false;
        self.remotes = config.remotes.clone();
        self.base_config = config.clone();
        self.pending_passwords.clear();
        self.ssh_selected.clear();
        self.install_review = None;
        for (field, value) in [
            (&self.bin, config.bin.to_string_lossy().into_owned()),
            (&self.cli, config.cli.to_string_lossy().into_owned()),
            (&self.node, config.node.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()),
            (&self.remote_id, String::new()), (&self.remote_host, String::new()),
            (&self.remote_cli, String::new()), (&self.remote_node, String::new()),
            (&self.password, String::new()),
        ] {
            field.update(cx, |s, cx| s.set_value(value, window, cx));
        }
        self.notice = None;
        cx.notify();
    }

    fn scan_ssh(&mut self, cx: &mut Context<Self>) {
        if self.saving || self.ssh_scanning { return; }
        self.ssh_scanning = true;
        self.ssh_notice = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async { super::ssh_config::discover() }).await;
            let _ = this.update(cx, |this, cx| {
                this.ssh_scanning = false;
                this.ssh_selected.clear();
                match result {
                    Ok(import) => {
                        this.ssh_aliases = import.aliases;
                        this.ssh_notice = Some(if import.partial {
                            "Some Include files were skipped or exceeded import limits.".into()
                        } else if this.ssh_aliases.is_empty() {
                            "No literal SSH aliases found in your SSH config.".into()
                        } else {
                            "Select the computers you want to connect.".into()
                        });
                    }
                    Err(error) => {
                        this.ssh_aliases.clear();
                        this.ssh_notice = Some(error);
                    }
                }
                cx.notify();
            });
        }).detach();
    }

    fn import_ssh(&mut self, cx: &mut Context<Self>) {
        if self.saving { return; }
        let selected = std::mem::take(&mut self.ssh_selected);
        let count = selected.iter().filter(|host| super::ssh_config::add_alias(&mut self.remotes, host)).count();
        self.ssh_notice = Some(format!("Added {count} machine(s)."));
        if count > 0 { self.enabled = true; self.apply(cx); }
        cx.notify();
    }

    fn suggest_install_source(&mut self, cx: &mut Context<Self>) {
        if self.suggesting_source || self.saving { return; }
        self.suggesting_source = true;
        self.install_review = None;
        self.suggested_source = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(super::installer::suggested_source()).await;
            let _ = this.update(cx, |this, cx| {
                this.suggesting_source = false;
                this.install_review = None;
                match result {
                    Ok(source) => { this.suggested_source = Some(source); this.notice = None; }
                    Err(error) => { this.notice = Some(error); }
                }
                cx.notify();
            });
        }).detach();
    }

    fn review_install(&mut self, cx: &mut Context<Self>, advanced: bool) {
        if self.saving || self.show_add_machine || cx.global::<ExternalDiscovery>().installing { return; }
        self.install_review = None;
        let mut source = if advanced { Self::value(&self.install_source, cx) } else { String::new() };
        if source.is_empty() {
            source = if advanced { self.suggested_source.clone() } else { None }
                .unwrap_or_else(|| super::installer::DEFAULT_SOURCE.to_owned());
        }
        if !super::installer::valid_source(&source) {
            self.notice = Some("Enter a pinned Git source for gentle-session-bridge (40-character commit SHA).".into());
            cx.notify();
            return;
        }
        let catalog = cx.global::<ExternalDiscovery>();
        if catalog.config != self.base_config || !saved_machine(&catalog.config, &self.install_target) {
            self.notice = Some("Save or reload the selected machine before installing.".into());
            cx.notify();
            return;
        }
        self.install_review = InstallReview::prepare(&catalog.config, &self.install_target, source);
        self.notice = None;
        cx.notify();
    }

    fn start_install(&mut self, cx: &mut Context<Self>) {
        if self.saving || self.show_add_machine { return; }
        let Some(review) = self.install_review.take() else { return; };
        let catalog = cx.global::<ExternalDiscovery>();
        if catalog.installing { cx.notify(); return; }
        if !review.matches(&self.base_config, &catalog.config, &self.install_target) {
            self.notice = Some("Reload saved machine settings before installing.".into());
            cx.notify();
            return;
        }
        let remote = if review.target == "local" {
            None
        } else {
            let Some(remote) = catalog.config.remotes.iter().find(|r| r.id == review.target) else {
                self.notice = Some("Save the selected machine before installing.".into());
                cx.notify();
                return;
            };
            Some(remote.clone())
        };
        let password = remote.as_ref().and_then(|r| catalog.passwords.get(&r.host).cloned());
        let source = review.source;
        self.notice = None;
        let label = remote.as_ref().map_or_else(|| "Local machine".to_owned(), |r| r.host.clone());
        cx.update_global::<ExternalDiscovery, _>(|catalog, _| {
            catalog.installing = true;
            catalog.install_notice = Some(format!("Installing bridge on {label}…"));
        });
        cx.notify();
        cx.spawn(async move |_, cx| {
            let result = cx.background_executor().spawn(async move {
                super::installer::install(remote, password, source).await
            }).await;
            cx.update(|cx| cx.update_global::<ExternalDiscovery, _>(|catalog, _| {
                catalog.installing = false;
                catalog.install_notice = Some(match result {
                    Ok(()) => format!("Bridge installed on {label}. Start a new Gentle Shell agent with the extension to register it. Existing agents are untouched."),
                    Err(error) => format!("Bridge installation on {label} failed: {error}"),
                });
            }));
        }).detach();
    }

    fn install_review_panel(&self, cx: &mut Context<Self>) -> Option<Div> {
        let review = self.install_review.as_ref()?;
        let catalog = cx.try_global::<ExternalDiscovery>()?;
        let label = if review.target == "local" {
            "This computer".to_owned()
        } else {
            catalog.config.remotes.iter().find(|remote| remote.id == review.target)?.host.clone()
        };
        let available = !catalog.installing && !self.saving && !self.show_add_machine
            && review.matches(&self.base_config, &catalog.config, &self.install_target);
        Some(v_flex().gap_2().p_3().rounded_md().border_1().border_color(ui::border())
            .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child("Confirm bridge installation"))
            .child(div().text_sm().child(format!("Target: {label}")))
            .child(div().text_xs().text_color(ui::muted()).child(format!("Source: {}", review.source)))
            .child(div().text_xs().text_color(ui::muted()).child("Installs the displayed revision. Running agents are not restarted; start a new agent to register the bridge."))
            .child(h_flex().gap_2().justify_end()
                .child(Button::new("bridge-review-cancel").small().ghost().label("Cancel")
                    .on_click(cx.listener(|this, _, _, cx| { this.install_review = None; cx.notify(); })))
                .child(Button::new("bridge-review-confirm").small().primary()
                    .label(if available { "Confirm install" } else { "Unavailable" })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if available { this.start_install(cx); }
                    })))))
    }

    fn field(label: &'static str, input: &Entity<InputState>) -> Div {
        v_flex()
            .gap_1()
            .child(div().text_xs().text_color(ui::muted()).child(label))
            .child(Input::new(input).small())
    }

    fn clear_machine_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for field in [&self.remote_id, &self.remote_host, &self.remote_cli, &self.remote_node, &self.password] {
            field.update(cx, |s, cx| s.set_value("", window, cx));
        }
        self.password_auth = false;
        self.remember_password = false;
        self.advanced_remote = false;
        self.editing_machine = false;
        self.ssh_selected.clear();
        self.ssh_notice = None;
    }

    fn edit_machine(&mut self, remote: Remote, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving || self.show_add_machine { return; }
        self.clear_machine_form(window, cx);
        self.show_add_machine = true;
        self.editing_machine = true;
        self.remove_candidate = None;
        self.advanced_remote = !remote.cli.is_empty();
        self.password_auth = remote.password_auth;
        self.remember_password = remote.remember_password;
        self.remote_id.update(cx, |s, cx| s.set_value(remote.id, window, cx));
        self.remote_host.update(cx, |s, cx| s.set_value(remote.host, window, cx));
        self.remote_cli.update(cx, |s, cx| s.set_value(remote.cli, window, cx));
        self.remote_node.update(cx, |s, cx| s.set_value(remote.node.unwrap_or_default(), window, cx));
        self.notice = None;
        cx.notify();
    }

    fn machine_row(
        &self,
        ix: usize,
        machine: MachineRow,
        cx: &mut Context<Self>,
    ) -> Div {
        let MachineRow { id, name, remote, state, enabled, sessions, installing } = machine;
        let (status, tone) = if !enabled {
            ("Discovery off".to_owned(), ui::muted())
        } else {
            match state.as_ref() {
                Some(State::Ready) => (format!("Connected · {sessions} {}", if sessions == 1 { "session" } else { "sessions" }), ui::success()),
                Some(State::Loading) => ("Connecting…".to_owned(), ui::muted()),
                Some(State::Unavailable(error)) if bridge_not_registered(error) => ("Bridge not registered".to_owned(), ui::warning()),
                Some(State::Unavailable(_)) => ("Unavailable".to_owned(), ui::warning()),
                None => ("Not connected".to_owned(), ui::muted()),
            }
        };
        let detail = state.as_ref().and_then(|state| match state {
            State::Unavailable(error) if enabled => Some(error.clone()),
            _ => None,
        });
        let needs_bridge = enabled && matches!(state.as_ref(), Some(State::Unavailable(error)) if bridge_not_registered(error));
        let weak = cx.entity().downgrade();
        let busy = self.saving || self.show_add_machine;
        let install_id = id.clone();
        let menu_id = id.clone();
        let remove_id = id.clone();
        let can_install = !installing && !busy;
        let can_reconnect = enabled && !busy && saved_machine(&self.base_config, &id) && !matches!(state, Some(State::Loading));
        let can_view = enabled;
        let saved = saved_machine(&self.base_config, &id);
        let mut row = v_flex().gap_1().p_3();
        if ix > 0 { row = row.border_t_1().border_color(ui::border()); }
        row.child(h_flex().gap_3().items_center()
            .child(Icon::new(if remote.is_some() { IconName::Globe } else { IconName::SquareTerminal }).small().text_color(ui::muted()))
            .child(v_flex().flex_1().min_w_0().gap_1()
                .child(div().truncate().text_sm().font_weight(FontWeight::SEMIBOLD).child(name))
                .child(h_flex().gap_2().items_center()
                    .child(div().size(rems(6. / 16.)).rounded_full().bg(tone))
                    .child(div().text_xs().text_color(ui::muted()).child(status))))
            .when(needs_bridge && saved && can_install, |d| d.child(
                Button::new(("machine-install-missing", ix)).small().ghost().label("Install bridge")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.install_target = install_id.clone();
                        this.review_install(cx, false);
                    }))))
            .child(Button::new(("machine-actions", ix)).ghost().xsmall()
                .icon(Icon::new(IconName::Ellipsis))
                .dropdown_menu(move |mut menu, _, _| {
                    if can_view {
                        let weak = weak.clone();
                        let id = menu_id.clone();
                        menu = menu.item(PopupMenuItem::new("View sessions").on_click(move |_, _, cx| {
                            let _ = weak.update(cx, |this, cx| {
                                this.source = Some(id.clone());
                                this.editing = false;
                                this.install_review = None;
                                cx.notify();
                            });
                        }));
                    }
                    if can_reconnect {
                        let weak = weak.clone();
                        let id = menu_id.clone();
                        menu = menu.item(PopupMenuItem::new("Reconnect").on_click(move |_, _, cx| {
                            let _ = weak.update(cx, |this, cx| {
                                if !this.saving && !this.show_add_machine {
                                    this.notice = super::reconnect_source(&id, cx).err();
                                    cx.notify();
                                }
                            });
                        }));
                    }
                    if !busy && let Some(remote) = remote.clone() {
                        let weak = weak.clone();
                        menu = menu.item(PopupMenuItem::new("Edit connection").on_click(move |_, window, cx| {
                            let _ = weak.update(cx, |this, cx| this.edit_machine(remote.clone(), window, cx));
                        }));
                    }
                    if saved && can_install {
                        let weak = weak.clone();
                        let id = menu_id.clone();
                        menu = menu.item(PopupMenuItem::new("Install / update bridge").on_click(move |_, _, cx| {
                            let _ = weak.update(cx, |this, cx| {
                                this.install_target = id.clone();
                                this.review_install(cx, false);
                            });
                        }));
                    }
                    if remote.is_some() && !busy {
                        let weak = weak.clone();
                        let id = remove_id.clone();
                        menu = menu.item(PopupMenuItem::new("Remove machine").on_click(move |_, _, cx| {
                            let _ = weak.update(cx, |this, cx| {
                                this.remove_candidate = Some(id.clone());
                                cx.notify();
                            });
                        }));
                    }
                    menu
                })))
            .when_some(detail, |d, detail| d.child(div().text_xs().text_color(ui::warning()).child(detail)))
            .when(self.remove_candidate.as_ref() == Some(&id), |d| {
                let id = id.clone();
                d.child(v_flex().gap_2().p_2().rounded_md().bg(ui::well())
                    .child(div().text_xs().child("Remove this connection? Running agents will not be stopped."))
                    .child(h_flex().gap_2().justify_end()
                        .child(Button::new(("machine-cancel-remove", ix)).small().ghost().label("Cancel")
                            .on_click(cx.listener(|this, _, _, cx| { this.remove_candidate = None; cx.notify(); })))
                        .child(Button::new(("machine-confirm-remove", ix)).small().ghost().label("Remove")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if this.saving || this.show_add_machine { return; }
                                if let Some(remote) = this.remotes.iter().find(|r| r.id == id) {
                                    this.pending_passwords.remove(&remote.host);
                                }
                                this.remotes.retain(|r| r.id != id);
                                this.remove_candidate = None;
                                this.apply(cx);
                                cx.notify();
                            })))))
            })
    }

    fn settings(&self, cx: &mut Context<Self>) -> Div {
        let import_rows: Vec<_> = self.ssh_aliases.iter().cloned().enumerate().map(|(ix, host)| {
            let added = self.remotes.iter().any(|r| r.host.eq_ignore_ascii_case(&host));
            let selected = self.ssh_selected.contains(&host);
            h_flex().gap_2()
                .child(div().flex_1().min_w_0().truncate().text_sm().child(host.clone()))
                .child(Button::new(("ssh-import-alias", ix)).small().ghost().selected(selected || added)
                    .label(if added { "Added" } else if selected { "Selected" } else { "Select" })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !added && !this.saving {
                            if !this.ssh_selected.remove(&host) { this.ssh_selected.insert(host.clone()); }
                            cx.notify();
                        }
                    })))
        }).collect();
        let Some(catalog) = cx.try_global::<ExternalDiscovery>() else {
            return v_flex().child("Machine discovery is not initialized.");
        };
        let changed = catalog.config != self.base_config;
        let discovery_enabled = catalog.enabled();
        let installing = catalog.installing;
        let install_notice = catalog.install_notice.clone();
        let mut targets = vec![("local".to_owned(), "Local machine".to_owned())];
        targets.extend(catalog.config.remotes.iter().map(|r| (r.id.clone(), r.host.clone())));
        let workspaces = catalog.workspaces();
        let mut machines = vec![("local".to_owned(), "This computer".to_owned(), None)];
        machines.extend(self.remotes.iter().cloned().map(|r| (r.id.clone(), r.host.clone(), Some(r))));
        let machine_data: Vec<_> = machines.into_iter().map(|(id, name, remote)| {
            let sessions = workspaces.iter().filter(|g| g.key.source == id && g.live).map(|g| g.sessions).sum();
            let state = catalog.sources.get(&id).map(|snapshot| snapshot.state.clone());
            MachineRow { id, name, remote, state, enabled: discovery_enabled, sessions, installing }
        }).collect();
        let rows: Vec<_> = machine_data.into_iter().enumerate().map(|(ix, machine)| {
            self.machine_row(ix, machine, cx)
        }).collect();
        let target_rows: Vec<_> = targets.into_iter().enumerate().map(|(ix, (id, name))| {
            Button::new(("bridge-install-target", ix)).small().ghost()
                .selected(self.install_target == id).label(name)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.install_target = id.clone();
                    this.install_review = None;
                    cx.notify();
                }))
        }).collect();
        v_flex()
            .gap_3()

            .when(changed, |d| d.child(div().text_xs().text_color(ui::warning()).child("Saved settings changed in another view. Reload before applying.")))
            .when(changed, |d| d.child(Button::new("external-reload-settings").small().ghost().label("Reload saved settings")
                .on_click(cx.listener(|this, _, window, cx| this.reload_machine_settings(window, cx)))))
            .child(h_flex().gap_2().items_center()
                .child(v_flex().flex_1().gap_1()
                    .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child("Session discovery"))
                    .child(div().text_xs().text_color(ui::muted()).child("Find running agents automatically.")))
                .child(ui::segmented("external-enable", &["Off", "On"], Some(usize::from(discovery_enabled)),
                    cx.listener(|this, index: &usize, _, cx| {
                        if this.saving || this.show_add_machine { return; }
                        this.enabled = *index == 1;
                        this.apply(cx);
                    }))))
            .child(h_flex().gap_2().items_center()
                .child(div().flex_1().text_sm().font_weight(FontWeight::SEMIBOLD).child("Machines"))
                .child(Button::new("machines-add-toggle").small().primary()
                    .label(if self.show_add_machine { "Cancel" } else { "+ Add machine" })
                    .on_click(cx.listener(|this, _, window, cx| {
                        if this.saving { return; }
                        this.clear_machine_form(window, cx);
                        this.show_add_machine = !this.show_add_machine;
                        this.remove_candidate = None;
                        this.install_review = None;
                        this.notice = None;
                        cx.notify();
                    }))))
            .child(v_flex().rounded_lg().border_1().border_color(ui::border()).children(rows))
            .when(self.show_add_machine, |d| d.child(v_flex().gap_2().p_3().rounded_lg().border_1().border_color(ui::border())
            .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(if self.editing_machine { "Edit connection" } else { "Add machine" }))
            .child(Self::field("SSH address", &self.remote_host))
            .when(!self.editing_machine, |d| d.child(Button::new("ssh-import-scan").small().ghost().label(if self.ssh_scanning { "Reading SSH config…" } else { "Import from SSH config" })
                .on_click(cx.listener(|this, _, _, cx| this.scan_ssh(cx)))))
            .when_some(self.ssh_notice.clone(), |d, note| d.child(div().text_xs().text_color(ui::muted()).child(note)))
            .when(!self.editing_machine && !import_rows.is_empty(), |d| d.child(
                v_flex().gap_1().children(import_rows)
                    .child(Button::new("ssh-import-selected").small().ghost().label(format!("Import selected ({})", self.ssh_selected.len()))
                        .on_click(cx.listener(|this, _, _, cx| this.import_ssh(cx))))
            ))
            .child(h_flex().gap_2()
                .child(div().flex_1().text_xs().text_color(ui::muted()).child("Authentication"))
                .child(Button::new("external-remote-auth").small().ghost()
                    .label(if self.password_auth { "Use SSH keys instead" } else { "Use password instead" })
                    .on_click(cx.listener(|this, _, window, cx| {
                        if this.saving { return; }
                        this.password_auth = !this.password_auth;
                        this.remember_password = false;
                        this.password.update(cx, |s, cx| s.set_value("", window, cx));
                        if this.password_auth {
                            this.advanced_remote = false;
                            this.remote_cli.update(cx, |s, cx| s.set_value("", window, cx));
                            this.remote_node.update(cx, |s, cx| s.set_value("", window, cx));
                        }
                        cx.notify();
                    }))))
            .when(self.password_auth, |d| d
                .child(Self::field("Password", &self.password))
                .child(h_flex().gap_2()
                    .child(div().flex_1().text_sm().child("Remember password"))
                    .child(Button::new("external-remember-password").small().ghost()
                        .selected(self.remember_password)
                        .label(if self.remember_password { "On" } else { "Off" })
                        .on_click(cx.listener(|this, _, _, cx| {
                            if !this.saving {
                                this.remember_password = !this.remember_password;
                                cx.notify();
                            }
                        }))))
                .child(div().text_xs().text_color(ui::muted()).child("Direct SSH requires a trusted host. Without Remember, the password stays in memory until GPUI exits.")))
            .when((self.show_advanced || self.advanced_remote) && !self.password_auth, |d| d.child(Button::new("external-advanced-remote").small().ghost()
                .label(if self.advanced_remote { "Use automatic discovery" } else { "Advanced remote settings" })
                .on_click(cx.listener(|this, _, window, cx| {
                    if this.saving { return; }
                    this.advanced_remote = !this.advanced_remote;
                    if !this.advanced_remote {
                        this.remote_cli.update(cx, |s, cx| s.set_value("", window, cx));
                        this.remote_node.update(cx, |s, cx| s.set_value("", window, cx));
                    }
                    cx.notify();
                }))))
            .when(!self.password_auth && self.advanced_remote, |d| d
                .child(Self::field("Machine ID (optional)", &self.remote_id))
                .child(Self::field("Remote CLI (manual)", &self.remote_cli))
                .child(Self::field("Remote Node (optional)", &self.remote_node)))
            .child(h_flex().gap_2().justify_end()
                .child(Button::new("machines-cancel-add").small().ghost().label("Cancel")
                    .on_click(cx.listener(|this, _, window, cx| {
                        if this.saving { return; }
                        this.clear_machine_form(window, cx);
                        this.show_add_machine = false;
                        this.notice = None;
                        cx.notify();
                    })))
                .child(Button::new("external-add-machine").small().primary()
                    .label(if self.saving { "Connecting…" } else if self.editing_machine { "Save connection" } else { "Connect" })
                    .on_click(cx.listener(|this, _, window, cx| this.connect_machine(window, cx)))))))
            .when_some(self.notice.clone(), |d, note| d.child(div().text_xs().text_color(ui::warning()).child(note)))
            .child(h_flex().gap_2().items_center()
                .child(div().flex_1().text_sm().child("Sessions"))
                .child(Button::new("machines-show-sessions").small().ghost().label("View sessions")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.source = None;
                        this.editing = false;
                        this.install_review = None;
                        cx.notify();
                    }))))
            .child(h_flex().gap_2().items_center().border_t_1().border_color(ui::border()).pt_2()
                .child(div().flex_1().text_sm().child("Advanced settings"))
                .child(Button::new("machines-advanced-toggle").small().ghost().label(if self.show_advanced { "Hide" } else { "Show" })
                    .on_click(cx.listener(|this, _, _, cx| { this.show_advanced = !this.show_advanced; cx.notify(); }))))
            .when(self.show_advanced, |d| d.child(h_flex().gap_2()
                .child(div().flex_1().text_sm().child("Local discovery"))
                .child(ui::segmented(
                    "external-local-mode",
                    &["Automatic", "Manual"],
                    Some(usize::from(!self.automatic_local)),
                    cx.listener(|this, index: &usize, _, cx| {
                        this.automatic_local = *index == 0;
                        if !this.automatic_local { this.advanced_local = true; }
                        cx.notify();
                    }),
                ))))
            .when(self.show_advanced && self.automatic_local, |d| d.child(
                div().text_xs().text_color(ui::muted()).child("Start Gentle Shell with the updated bridge extension once. The local machine will be discovered without paths.")
            ))
            .when(self.show_advanced && self.automatic_local, |d| d.child(
                Button::new("external-advanced-local").small().ghost()
                    .label(if self.advanced_local { "Hide advanced paths" } else { "Advanced paths (legacy SSH)" })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.advanced_local = !this.advanced_local;
                        cx.notify();
                    }))
            ))
            .when(self.show_advanced && (!self.automatic_local || self.advanced_local), |d| d
                .child(Self::field("Discovery executable", &self.bin))
                .child(Self::field("Local CLI", &self.cli))
                .child(Self::field("Local Node (optional)", &self.node)))
            .when(self.show_advanced, |d| d.child(Button::new("external-save-config").primary().label(if self.saving { "Applying…" } else { "Save advanced settings" })
                .on_click(cx.listener(|this, _, _, cx| this.apply(cx)))))
            .when(self.show_advanced, |d| d.child(v_flex().gap_2()
            .child(div().pt_3().font_weight(FontWeight::SEMIBOLD).child("Install / update session bridge"))
            .child(div().text_xs().text_color(ui::muted()).child("Choose a computer and install the compatible bridge. Existing agents are not stopped."))
            .child(h_flex().gap_1().flex_wrap().children(target_rows))
            .when(self.show_advanced, |d| d.child(Button::new("bridge-install-suggest").small().ghost()
                .label(if self.suggesting_source { "Reading local checkout…" } else { "Use installed local bridge source" })
                .on_click(cx.listener(|this, _, _, cx| this.suggest_install_source(cx)))))
            .when_some(self.suggested_source.clone(), |d, source| d.child(div().text_xs().text_color(ui::muted()).child(format!("Suggested source: {source}"))))
            .when(self.show_advanced, |d| d.child(Self::field("Pinned bridge Git source (optional override)", &self.install_source)))
            .child(Button::new("bridge-install-run").small().ghost()
                .label(if installing { "Installing…" } else { "Review installation" })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.review_install(cx, true);
                })))
            ))
            .children(self.install_review_panel(cx))
            .when_some(install_notice, |d, note| d.child(div().text_xs().text_color(ui::muted()).child(note)))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowStatus {
    Stale,
    Suspended,
    Working,
    Idle,
}

fn row_status(row: &Session, state: &State) -> RowStatus {
    if !matches!(state, State::Ready) {
        RowStatus::Stale
    } else if row.process_state == ProcessState::Suspended {
        RowStatus::Suspended
    } else if row.status == AgentStatus::Working {
        RowStatus::Working
    } else {
        RowStatus::Idle
    }
}

impl RowStatus {
    fn display(self) -> (&'static str, Hsla) {
        match self {
            Self::Stale => ("Last seen", ui::muted()),
            Self::Suspended => ("Suspended", ui::warning()),
            Self::Working => ("Working", ui::accent()),
            Self::Idle => ("Idle", ui::muted()),
        }
    }
}

fn session_row(source: &str, row: &Session, state: &State, catalog: &ExternalDiscovery, emitter: &WeakEntity<ExternalSessionsView>) -> Div {
    let (label, color) = row_status(row, state).display();
    let key = Key { source: source.into(), instance: row.instance_id.clone() };
    let phase = catalog.attachments.get(&key).map(|entry| entry.phase.clone());
    let can_attach = matches!(state, State::Ready) && row.process_state == ProcessState::Running;
    let active = matches!(phase, Some(Phase::Connecting | Phase::Attached));
    let automatic = catalog.supports_agent_tabs(source);
    let chat_open = catalog.chats.contains_key(&key);
    let request = super::ExternalAgentRequest {
        workspace: super::WorkspaceKey { source: source.into(), cwd: row.cwd.clone() },
        instance: row.instance_id.clone(),
    };
    let emitter = emitter.clone();
    let chat_id = SharedString::from(format!("external-chat-{}-{}", key.source, key.instance));
    let can_open_chat = automatic && (chat_open || catalog.can_open_agent(&request));
    let action_label = match &phase {
        Some(Phase::Connecting) => "Cancel",
        Some(Phase::Attached) => "Detach",
        Some(Phase::Failed(_)) => "Retry",
        None => "Open",
    };
    let attachment_label = match &phase {
        Some(Phase::Connecting) => Some(("Connecting…", ui::muted())),
        Some(Phase::Attached) => Some(("Attached", ui::accent())),
        Some(Phase::Failed(_)) => Some(("Connection failed", ui::warning())),
        None => None,
    };
    let error = match phase { Some(Phase::Failed(error)) => Some(error), _ => None };
    let button_id = SharedString::from(format!("external-attach-{}-{}", key.source, key.instance));
    v_flex().gap_1().p_2().rounded_md().bg(ui::well()).child(h_flex()
        .gap_3()
        .child(Icon::new(IconName::Bot).small().text_color(ui::muted()))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(
                    div()
                        .truncate()
                        .text_sm()
                        .text_color(ui::fg())
                        .child(row.model.clone().unwrap_or_else(|| "External agent".into())),
                )
                .child(
                    div()
                        .truncate()
                        .text_xs()
                        .text_color(ui::muted())
                        .child(row.cwd.clone()),
                )
                .child(
                    div()
                        .truncate()
                        .text_xs()
                        .text_color(ui::faint())
                        .child(if row.process_state == ProcessState::Suspended { "Suspended" } else { "" }),
                ),
        )
        .child(ui::chip(label, color).flex_shrink_0()))
        .child(
            h_flex().gap_2()
                .when_some(attachment_label, |d, (label, color)| d.child(ui::chip(label, color)))
                .child(div().flex_1())
                .when(can_open_chat, |d| d.child(Button::new(chat_id).small().ghost()
                    .label(if chat_open { "Show tab" } else { "Open session" })
                    .on_click(move |_, _, cx| {
                        let _ = emitter.update(cx, |_, cx| cx.emit(OpenAgent(request.clone())));
                    })))
                .when(active || (can_attach && !automatic), |d| {
                    d.child(Button::new(button_id).small().ghost().label(action_label)
                        .on_click(move |_, _, cx| {
                            if active { attachment::detach(&key, cx); }
                            else { attachment::attach(key.clone(), cx); }
                        }))
                }),
        )
        .when_some(error, |d, error| {
            d.child(div().text_xs().text_color(ui::warning()).child(error))
        })
}

fn saved_machine(config: &Config, id: &str) -> bool {
    id == "local" || config.remotes.iter().any(|remote| remote.id == id)
}

fn bridge_not_registered(error: &str) -> bool {
    error.starts_with("Bridge not registered yet.")
        || error.starts_with("Remote bridge not registered.")
        || error.starts_with("Bridge installation moved or was removed.")
}

fn source_section(
    id: &str,
    snapshot: &Snapshot,
    selected: Option<&str>,
    query: &str,
    remaining: &mut usize,
    catalog: &ExternalDiscovery,
    emitter: &WeakEntity<ExternalSessionsView>,
) -> Div {
    let (label, color) = match &snapshot.state {
        State::Loading => ("Connecting", ui::muted()),
        State::Ready => ("Ready", ui::accent()),
        State::Unavailable(_) => ("Unavailable", ui::warning()),
    };
    let groups = groups(snapshot);
    let workspace_count = groups.len();
    let machine_matches = query.is_empty()
        || id.to_lowercase().contains(query)
        || snapshot.label.to_lowercase().contains(query);
    let matches = |cwd: &str| {
        selected.is_none_or(|key| key == cwd)
            && (selected.is_some() || machine_matches || cwd.to_lowercase().contains(query))
    };
    let total = groups
        .iter()
        .filter_map(|(cwd, rows)| matches(cwd).then_some(rows.len()))
        .sum::<usize>();
    let mut shown = 0;
    let mut sections = Vec::new();
    for (cwd, rows) in groups {
        if !matches(cwd) || *remaining == 0 {
            continue;
        }
        let count = rows.len().min(*remaining);
        *remaining -= count;
        shown += count;
        sections.push(
            v_flex()
                .gap_1()
                .child(
                    h_flex()
                        .gap_2()
                        .child(Icon::new(IconName::Folder).small().text_color(ui::muted()))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(cwd.to_owned()),
                        )
                        .child(ui::chip(format!("{} agents", rows.len()), ui::muted())),
                )
                .children(rows.into_iter().take(count).map(|row| session_row(id, row, &snapshot.state, catalog, emitter))),
        );
    }
    v_flex()
        .gap_2()
        .p_3()
        .rounded_lg()
        .border_1()
        .border_color(ui::border())
        .child(
            h_flex()
                .gap_2()
                .child(
                    Icon::new(if id == "local" {
                        IconName::SquareTerminal
                    } else {
                        IconName::Globe
                    })
                    .small()
                    .text_color(ui::muted()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(snapshot.label.clone()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(ui::muted())
                        .child(format!("{workspace_count} workspaces · {} sessions", snapshot.sessions.len())),
                )
                .child(ui::chip(label, color)),
        )
        .when_some(
            match &snapshot.state {
                State::Unavailable(error) => Some(error.clone()),
                _ => None,
            },
            |d, error| d.child(div().text_xs().text_color(ui::warning()).child(error)),
        )
        .when(total == 0, |d| {
            d.child(
                div()
                    .py_2()
                    .text_xs()
                    .text_color(ui::muted())
                    .child(match &snapshot.state {
                        State::Loading => "Looking for sessions…",
                        State::Ready if selected.is_some() => {
                            "No running sessions remain in this workspace."
                        }
                        State::Ready if !query.is_empty() => "No matching workspaces.",
                        State::Ready => "No running sessions found.",
                        State::Unavailable(_) => "No last-known sessions.",
                    }),
            )
        })
        .children(sections)
        .when(shown < total, |d| {
            d.child(
                div()
                    .text_xs()
                    .text_color(ui::muted())
                    .child("More sessions — narrow the search or choose a machine."),
            )
        })
}

impl Render for ExternalSessionsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.editing {
            return self.settings(cx).p_4().into_any_element();
        }
        let emitter = cx.weak_entity();
        let catalog = cx.try_global::<ExternalDiscovery>();
        let ids = catalog
            .map(|c| c.sources.keys().cloned().collect::<Vec<_>>())
            .unwrap_or_default();
        let labels: BTreeMap<String, String> = catalog.map(|c| {
            c.config.remotes.iter().map(|remote| (remote.id.clone(), remote.host.clone())).collect()
        }).unwrap_or_default();
        if self.source.as_ref().is_some_and(|source| !ids.contains(source)) {
            self.source = None;
        }
        let query = Self::value(&self.workspace_search, cx).to_lowercase();
        let mut remaining = MAX_ROWS;
        let sections: Vec<_> = catalog
            .into_iter()
            .flat_map(|c| c.sources.iter().map(move |(id, snapshot)| (c, id, snapshot)))
            .filter(|(_, id, _)| {
                self.source
                    .as_ref()
                    .is_none_or(|selected| selected == *id)
            })
            .map(|(catalog, id, snapshot)| {
                source_section(
                    id,
                    snapshot,
                    None,
                    &query,
                    &mut remaining,
                    catalog,
                    &emitter,
                )
            })
            .collect();
        let error = catalog.and_then(|c| c.configuration_error.clone());
        let mut filters = vec![None];
        filters.extend(ids.into_iter().map(Some));
        let filters: Vec<_> = filters
            .into_iter()
            .enumerate()
            .map(|(ix, id)| {
                let active = self.source == id;
                let label = id.as_ref().map(|id| if id == "local" { "This computer".to_owned() } else { labels.get(id).cloned().unwrap_or_else(|| id.clone()) }).unwrap_or_else(|| "All machines".into());
                Button::new(("external-source", ix))
                    .small()
                    .ghost()
                    .label(label)
                    .selected(active)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.source = id.clone();
                        cx.notify();
                    }))
            })
            .collect();
        let missing_bridges: Vec<_> = catalog.into_iter().flat_map(|c| c.sources.iter())
            .filter(|(id, snapshot)| {
                self.source.as_ref().is_none_or(|selected| selected == *id)
                    && matches!(&snapshot.state, State::Unavailable(error) if bridge_not_registered(error))
            })
            .map(|(id, snapshot)| (id.clone(), snapshot.label.clone()))
            .collect();
        let installing = catalog.is_some_and(|c| c.installing);
        let install_notice = catalog.and_then(|c| c.install_notice.clone());
        let install_actions: Vec<_> = missing_bridges.into_iter().enumerate().map(|(ix, (id, name))| {
            v_flex().gap_1().p_2().rounded_md().border_1().border_color(ui::border())
                .child(div().text_sm().child(format!("Enable sessions on {name}")))
                .child(div().text_xs().text_color(ui::muted()).child("Install the session bridge, then start an agent to register it."))
                .child(Button::new(("machines-quick-install", ix)).small().primary()
                    .label(if installing { "Installing…" } else { "Review installation" })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !installing {
                            this.install_target = id.clone();
                            this.show_advanced = false;
                            this.review_install(cx, false);
                        }
                    })))
        }).collect();
        v_flex().p_4().gap_3()
            .child(h_flex().gap_2()
                .child(div().flex_1().font_weight(FontWeight::SEMIBOLD).child("Sessions"))
                .child(Button::new("machines-back-settings").small().ghost().label("Back to machines")
                    .on_click(cx.listener(|this, _, _, cx| { this.editing = true; this.install_review = None; cx.notify(); }))))
            .child(h_flex().flex_wrap().gap_1().children(filters))
            .child(Input::new(&self.workspace_search).small())
            .when_some(error, |d, error| d.child(div().text_sm().text_color(ui::warning()).child(error)))
            .when(sections.is_empty(), |d| d.child(div().py_4().text_sm().text_color(ui::muted()).child("No machines connected.")))
            .children(install_actions)
            .when_some(self.notice.clone(), |d, note| d.child(div().text_xs().text_color(ui::warning()).child(note)))
            .children(self.install_review_panel(cx))
            .when_some(install_notice, |d, note| d.child(div().text_xs().text_color(ui::muted()).child(note)))
            .children(sections)
            .child(div().text_xs().text_color(ui::muted()).child("Closing a session view does not stop the original agent."))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    // Do not import GPUI's glob re-exports: this is a plain Rust unit test,
    // not a GPUI application test.
    use super::{AgentStatus, ProcessState, RowStatus, Session, State, row_status};

    #[::core::prelude::v1::test]
    fn install_review_binds_target_revision_and_saved_configuration() {
        use super::{Config, InstallReview};
        let saved = Config::default();
        let source = super::super::installer::DEFAULT_SOURCE.to_owned();
        let review = InstallReview::prepare(&saved, "local", source.clone()).unwrap();
        assert_eq!(review.source, source);
        assert!(review.matches(&saved, &saved, "local"));
        assert!(!review.matches(&saved, &saved, "other"));
        let mut changed = saved.clone();
        changed.enabled = !saved.enabled;
        assert!(!review.matches(&saved, &changed, "local"));
        assert!(InstallReview::prepare(&saved, "unknown", source).is_none());
        assert!(InstallReview::prepare(&saved, "local", "git:github.com/owner/gentle-session-bridge@main".into()).is_none());
    }

    #[::core::prelude::v1::test]
    fn unavailable_rows_never_show_live_working_status() {
        let mut row: Session = serde_json::from_value(serde_json::json!({
            "schemaVersion": 1, "protocolVersion": 1,
            "instanceId": "00000000-0000-4000-8000-000000000001",
            "pid": 42, "sessionId": "session", "cwd": "/project",
            "model": null, "status": "working", "processState": "running"
        }))
        .unwrap();
        assert_eq!(row_status(&row, &State::Ready), RowStatus::Working);
        assert_eq!(
            row_status(&row, &State::Unavailable("offline".into())),
            RowStatus::Stale
        );
        row.process_state = ProcessState::Suspended;
        assert_eq!(row_status(&row, &State::Ready), RowStatus::Suspended);
        row.process_state = ProcessState::Running;
        row.status = AgentStatus::Idle;
        assert_eq!(row_status(&row, &State::Ready), RowStatus::Idle);
    }
}
