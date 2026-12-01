//! Read-only discovery screen. Opening it does not create or attach an agent.
use std::{collections::BTreeMap, sync::Arc};

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Icon, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{
    AgentStatus, Config, ExternalDiscovery, ProcessState, Remote, Session, Snapshot, State,
    WorkspaceKey, attachment::{self, Key, Phase}, workspaces::groups,
};
use crate::shared::ui;

const MAX_ROWS: usize = 200;

pub struct Close;

pub struct ExternalSessionsView {
    source: Option<String>,
    workspace: Option<WorkspaceKey>,
    workspace_search: Entity<InputState>,
    _search_subscription: Subscription,
    editing: bool,
    docked: bool,
    enabled: bool,
    automatic_local: bool,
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

impl EventEmitter<Close> for ExternalSessionsView {}

impl ExternalSessionsView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let config = cx
            .try_global::<ExternalDiscovery>()
            .map(|c| c.config.clone())
            .unwrap_or_default();
        let notice = cx
            .try_global::<ExternalDiscovery>()
            .and_then(|c| c.configuration_error.clone());
        let workspace_search = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Search external workspaces by path or machine")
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
            workspace: None,
            workspace_search,
            _search_subscription: search_subscription,
            editing: !config.enabled || notice.is_some(),
            docked: false,
            enabled: config.enabled,
            automatic_local: config.automatic_local,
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

    pub fn new_docked(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut view = Self::new(window, cx);
        view.docked = true;
        view
    }

    /// Open an external workspace without touching the native pane tree.
    pub fn show_workspace(&mut self, key: WorkspaceKey) {
        self.source = Some(key.source.clone());
        self.workspace = Some(key);
        self.editing = false;
    }

    pub fn show_all_workspaces(&mut self) {
        self.source = None;
        self.workspace = None;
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
                let base: String = host.chars().map(|c| {
                    if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' }
                }).collect();
                id = if base == "local" { "remote-local".into() } else { base.clone() };
                let mut suffix = 2;
                while self.remotes.iter().any(|r| r.id == id) {
                    id = format!("{base}-{suffix}");
                    suffix += 1;
                }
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

        self.saving = true;
        self.notice = Some("Applying machine settings…".into());
        cx.notify();
        cx.spawn(async move |this, cx| {
            for (host, secret) in writes {
                let key = super::askpass::credential_key(&host);
                let result = cx.update(|cx| cx.write_credentials(&key, &host, secret.bytes())).await;
                if result.is_err() {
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
                    let _ = this.update(cx, |this, cx| {
                        this.saving = false;
                        this.notice = Some("Could not remove a remembered password from the system credential store.".into());
                        cx.notify();
                    });
                    return;
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.saving = false;
                match super::save_config(config, pending, cx) {
                    Ok(()) => {
                        this.pending_passwords.clear();
                        this.notice = None;
                        this.editing = false;
                        this.source = None;
                        this.workspace = None;
                    }
                    Err(error) => this.notice = Some(error),
                }
                cx.notify();
            });
        }).detach();
    }

    fn field(label: &'static str, input: &Entity<InputState>) -> Div {
        v_flex()
            .gap_1()
            .child(div().text_xs().text_color(ui::muted()).child(label))
            .child(Input::new(input).small())
    }

    fn settings(&self, cx: &mut Context<Self>) -> Div {
        let rows: Vec<_> = self.remotes.iter().cloned().enumerate().map(|(ix, remote)| {
            let edit = remote.clone();
            let id = remote.id.clone();
            h_flex()
                .gap_2()
                .child(v_flex().flex_1().min_w_0()
                    .child(div().truncate().text_sm().child(format!("{} · {}", remote.id, remote.host)))
                    .child(div().truncate().text_xs().text_color(ui::muted()).child(
                        if remote.password_auth {
                            if remote.remember_password { "Password · remembered".into() } else { "Password · this app session".into() }
                        } else if remote.cli.is_empty() { "Automatic discovery · SSH keys".into() } else { remote.cli }
                    )))
                .child(Button::new(("external-edit-machine", ix)).small().ghost().label("Edit")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if this.saving { return; }
                        this.advanced_remote = !edit.cli.is_empty();
                        this.password_auth = edit.password_auth;
                        this.remember_password = edit.remember_password;
                        this.password.update(cx, |s, cx| s.set_value("", window, cx));
                        this.remote_id.update(cx, |s, cx| s.set_value(edit.id.clone(), window, cx));
                        this.remote_host.update(cx, |s, cx| s.set_value(edit.host.clone(), window, cx));
                        this.remote_cli.update(cx, |s, cx| s.set_value(edit.cli.clone(), window, cx));
                        this.remote_node.update(cx, |s, cx| s.set_value(edit.node.clone().unwrap_or_default(), window, cx));
                        cx.notify();
                    })))
                .child(Button::new(("external-remove-machine", ix)).small().ghost().label("Remove")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.saving { return; }
                        if let Some(remote) = this.remotes.iter().find(|r| r.id == id) {
                            this.pending_passwords.remove(&remote.host);
                        }
                        this.remotes.retain(|r| r.id != id);
                        cx.notify();
                    })))
        }).collect();
        v_flex()
            .gap_3()
            .child(div().text_sm().text_color(ui::muted()).child("Discover local and remote sessions automatically. SSH always verifies the remote host key."))
            .child(h_flex().gap_2()
                .child(div().flex_1().text_sm().child("External discovery"))
                .child(Button::new("external-enable").small().ghost().selected(self.enabled)
                    .label(if self.enabled { "Enabled" } else { "Disabled" })
                    .on_click(cx.listener(|this, _, _, cx| { this.enabled = !this.enabled; cx.notify(); }))))
            .child(h_flex().gap_2()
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
                )))
            .when(self.automatic_local, |d| d.child(
                div().text_xs().text_color(ui::muted()).child("Start Gentle Shell with the updated bridge extension once. The local machine will be discovered without paths.")
            ))
            .when(self.automatic_local, |d| d.child(
                Button::new("external-advanced-local").small().ghost()
                    .label(if self.advanced_local { "Hide advanced paths" } else { "Advanced paths (legacy SSH)" })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.advanced_local = !this.advanced_local;
                        cx.notify();
                    }))
            ))
            .when(!self.automatic_local || self.advanced_local, |d| d
                .child(Self::field("Discovery executable", &self.bin))
                .child(Self::field("Local CLI", &self.cli))
                .child(Self::field("Local Node (optional)", &self.node)))
            .child(div().pt_2().font_weight(FontWeight::SEMIBOLD).child("Remote machines"))
            .child(div().text_xs().text_color(ui::muted()).child("Enter an SSH alias or user@host. The bridge and active sessions are discovered automatically."))
            .children(rows)
            .child(h_flex().gap_2()
                .child(div().flex_1().text_sm().child("Authentication"))
                .child(ui::segmented(
                    "external-remote-auth",
                    &["SSH keys / alias", "Password"],
                    Some(usize::from(self.password_auth)),
                    cx.listener(|this, index: &usize, window, cx| {
                        if this.saving { return; }
                        this.password_auth = *index == 1;
                        this.remember_password = false;
                        this.password.update(cx, |s, cx| s.set_value("", window, cx));
                        if this.password_auth {
                            this.advanced_remote = false;
                            this.remote_cli.update(cx, |s, cx| s.set_value("", window, cx));
                            this.remote_node.update(cx, |s, cx| s.set_value("", window, cx));
                        }
                        cx.notify();
                    }),
                )))
            .child(Self::field(if self.password_auth { "Username@host (direct SSH)" } else { "SSH alias / host" }, &self.remote_host))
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
            .when(!self.password_auth, |d| d.child(Button::new("external-advanced-remote").small().ghost()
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
            .child(Button::new("external-add-machine").small().ghost().label("Add / update machine")
                .on_click(cx.listener(|this, _, window, cx| this.add_remote(window, cx))))
            .when_some(self.notice.clone(), |d, note| d.child(div().text_xs().text_color(ui::warning()).child(note)))
            .child(Button::new("external-save-config").primary().label(if self.saving { "Applying…" } else { "Save and apply" })
                .on_click(cx.listener(|this, _, _, cx| this.apply(cx))))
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

fn session_row(source: &str, row: &Session, state: &State, catalog: &ExternalDiscovery) -> Div {
    let (label, color) = row_status(row, state).display();
    let key = Key { source: source.into(), instance: row.instance_id.clone() };
    let phase = catalog.attachments.get(&key).map(|entry| entry.phase.clone());
    let can_attach = matches!(state, State::Ready) && row.process_state == ProcessState::Running;
    let active = matches!(phase, Some(Phase::Connecting | Phase::Attached));
    let action_label = match &phase {
        Some(Phase::Connecting) => "Cancel",
        Some(Phase::Attached) => "Detach",
        Some(Phase::Failed(_)) => "Retry",
        None => "Attach",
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
                        .child(format!("PID {} · {}", row.pid, row.instance_id)),
                ),
        )
        .child(ui::chip(label, color).flex_shrink_0()))
        .child(
            h_flex().gap_2()
                .when_some(attachment_label, |d, (label, color)| d.child(ui::chip(label, color)))
                .child(div().flex_1())
                .when(active || can_attach, |d| {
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

fn source_section(
    id: &str,
    snapshot: &Snapshot,
    selected: Option<&str>,
    query: &str,
    remaining: &mut usize,
    catalog: &ExternalDiscovery,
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
                .children(rows.into_iter().take(count).map(|row| session_row(id, row, &snapshot.state, catalog))),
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
                        State::Ready if !query.is_empty() => "No matching external workspaces.",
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
        let catalog = cx.try_global::<ExternalDiscovery>();
        let ids = catalog
            .map(|c| c.sources.keys().cloned().collect::<Vec<_>>())
            .unwrap_or_default();
        if self.source.as_ref().is_some_and(|source| !ids.contains(source)) {
            self.source = None;
            self.workspace = None;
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
                    self.workspace.as_ref().map(|key| key.cwd.as_str()),
                    &query,
                    &mut remaining,
                    catalog,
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
                let label = id.clone().unwrap_or_else(|| "All machines".into());
                Button::new(("external-source", ix))
                    .small()
                    .ghost()
                    .label(label)
                    .selected(active)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.source = id.clone();
                        this.workspace = None;
                        cx.notify();
                    }))
            })
            .collect();
        let workspace_path = self.workspace.as_ref().map(|key| key.cwd.clone());
        let settings = self.editing.then(|| self.settings(cx));
        let (backdrop, panel) = ui::workspace_screen(Some(760.));
        let panel = if self.docked {
            v_flex().size_full().min_w_0().min_h_0().overflow_hidden()
        } else {
            panel.w_full().max_w(rems(760. / 16.))
        };
        let panel = panel
                .child(
                    ui::screen_header()
                        .when(self.docked, |header| header.px_2().gap_1())
                        .child(Icon::new(IconName::Globe).small().text_color(ui::muted()))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_base()
                                .when(self.docked, |d| d.text_sm())
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(if self.docked { "External" } else { "External sessions" }),
                        )
                        .child(
                            Button::new("external-settings")
                                .small()
                                .ghost()
                                .selected(self.editing)
                                .label(if self.editing { "Sessions" } else { "Configure" })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.editing = !this.editing;
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("external-sessions-close")
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::X))
                                .on_click(cx.listener(|_, _, _, cx| cx.emit(Close))),
                        ),
                )
                .when(!self.editing, |panel| panel.child(
                    div()
                        .id("external-filters")
                        .child(h_flex().flex_wrap().gap_1().px_4().when(self.docked, |d| d.px_2()).py_3().children(filters)),
                ))
                .when(!self.editing && self.workspace.is_none(), |panel| {
                    panel.child(
                        div()
                            .px_4()
                            .when(self.docked, |d| d.px_2())
                            .pb_2()
                            .child(Input::new(&self.workspace_search).small()),
                    )
                })
                .when_some(workspace_path.filter(|_| !self.editing), |panel, cwd| {
                    panel.child(
                        h_flex()
                            .px_4()
                            .gap_2()
                            .child(Icon::new(IconName::Folder).small().text_color(ui::muted()))
                            .child(div().flex_1().min_w_0().text_sm().child(cwd))
                            .child(
                                Button::new("external-clear-workspace")
                                    .small()
                                    .ghost()
                                    .label("All workspaces")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.workspace = None;
                                        cx.notify();
                                    })),
                            ),
                    )
                })
                .child(
                    div()
                        .id("external-sessions-body")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .px_4()
                        .when(self.docked, |d| d.px_2())
                        .pt_2()
                        .pb_4()
                        .children(settings)
                        .when(!self.editing, |body| body.child(
                            v_flex()
                                .gap_3()
                                .when_some(error, |d, error| {
                                    d.child(div().text_sm().text_color(ui::warning()).child(error))
                                })
                                .when(sections.is_empty(), |d| {
                                    d.child(div().py_4().text_sm().text_color(ui::muted()).child(
                                        "Discovery is disabled or no sources are configured. Open Configure to get started.",
                                    ))
                                })
                                .children(sections),
                        )),
                )
                .child(
                    div()
                        .px_4()
                        .py_3()
                        .border_t_1()
                        .border_color(ui::border())
                        .text_xs()
                        .text_color(ui::muted())
                        .child("Attach / Detach affects only the connection. Closing this view does not stop agents."),
                );
        if self.docked {
            panel.into_any_element()
        } else {
            backdrop
                .occlude()
                .child(ui::pop_in("external-sessions-screen", panel))
                .into_any_element()
        }
    }
}

#[cfg(test)]
mod tests {
    // Do not import GPUI's glob re-exports: this is a plain Rust unit test,
    // not a GPUI application test.
    use super::{AgentStatus, ProcessState, RowStatus, Session, State, row_status};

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
