//! Remote access: the machines this computer reaches, added from one field
//! (a pairing link, or a server's SSH or tailnet address); then sharing
//! this machine: as a host (on or off, where it listens and the address
//! other machines reach it by), its pairing code, the device asking to pair
//! and its paired devices, and whether it is reachable from the tailnet,
//! with its tailnet address as a QR, and while it is the host, Phone
//! access with the `tailscale serve` command and Notifications (the Web Push
//! phones and ntfy, each with a test). Each machine may be made the host,
//! which keeps the machine list every computer shares. Listening, pairing,
//! revoking, keeping machines connected and the host are
//! `features::remote`'s.

use gentle_core::phone_serve::ServeError;
use gentle_core::remote_host::{RemoteHost, parse_listen, parse_port, parse_reach};
use gentle_core::remote_machines::{HostOffer, NewMachine, THIS_MACHINE};
use gentle_core::remote_tab_close::RemoteTabClose;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{Disableable as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use pi_rpc::remote::phone_serve::{GatewayRoute, ProbeError, probe_diagnosed};
use pi_rpc::remote::relay::{NotifyChannel, NtfySetting};

use super::SettingsView;
use super::layout::{control, field, section, section_described, setting, stacked};
use crate::features::remote;
use crate::features::workspace::remote_close;
use crate::shared::{button::ActionButton, language, qr, ui};

/// The fields a person types into, in the order shown.
#[derive(Clone, Copy)]
enum Field {
    Address,
    Port,
    Reach,
}

impl Field {
    const ALL: [Field; 3] = [Field::Address, Field::Port, Field::Reach];

    /// Its place in [`Self::ALL`], and in [`RemoteUi`]'s arrays.
    fn index(self) -> usize {
        match self {
            Field::Address => 0,
            Field::Port => 1,
            Field::Reach => 2,
        }
    }

    /// The catalog key of its label.
    fn label(self) -> &'static str {
        match self {
            Field::Address => "settings.remote.field.listen",
            Field::Port => "settings.remote.field.port",
            Field::Reach => "settings.remote.field.reach",
        }
    }

    fn text(self, setting: &RemoteHost) -> String {
        match self {
            Field::Address => setting.listen.to_string(),
            Field::Port => setting.port.to_string(),
            Field::Reach => setting.reach.clone(),
        }
    }

    /// `setting` with this field set to `text`, or why `text` is refused.
    fn apply(self, setting: RemoteHost, text: &str) -> Result<RemoteHost, &'static str> {
        Ok(match self {
            Field::Address => RemoteHost {
                listen: parse_listen(text)?,
                ..setting
            },
            Field::Port => RemoteHost {
                port: parse_port(text)?,
                ..setting
            },
            Field::Reach => RemoteHost {
                reach: parse_reach(text)?,
                ..setting
            },
        })
    }
}

/// Validate every visible draft before producing a single setting to apply.
fn switch_host(
    setting: RemoteHost,
    enabled: bool,
    drafts: [&str; 3],
) -> (Option<RemoteHost>, [Option<&'static str>; 3]) {
    if !enabled {
        return (setting.switched(false).ok(), [None; 3]);
    }
    let mut candidate = setting;
    let mut errors = [None; 3];
    for field in Field::ALL {
        match field.apply(candidate.clone(), drafts[field.index()]) {
            Ok(updated) => candidate = updated,
            Err(reason) => errors[field.index()] = Some(reason),
        }
    }
    if errors.iter().any(Option::is_some) {
        (None, errors)
    } else {
        (candidate.switched(true).ok(), errors)
    }
}

/// Read the live inputs at the moment of the switch, and dispatch at most once.
fn dispatch_host_switch(
    setting: RemoteHost,
    enabled: bool,
    inputs: &[Entity<InputState>; 3],
    refused: &mut [Option<&'static str>; 3],
    cx: &mut App,
    dispatch: impl FnOnce(RemoteHost, &mut App),
) {
    let drafts = inputs
        .each_ref()
        .map(|input| input.read(cx).value().to_string());
    let (setting, errors) = switch_host(setting, enabled, drafts.each_ref().map(String::as_str));
    if enabled {
        *refused = errors;
    }
    if let Some(setting) = setting {
        dispatch(setting, cx);
    }
}

fn apply_valid_remote_draft(
    setting: RemoteHost,
    field: Field,
    drafts: [&str; 3],
) -> (Option<RemoteHost>, Option<&'static str>) {
    let applied = field.apply(setting.clone(), drafts[field.index()]);
    let reason = applied.as_ref().err().copied();
    let complete = Field::ALL.into_iter().try_fold(setting, |current, each| {
        each.apply(current, drafts[each.index()])
    });
    (complete.ok(), reason)
}

fn validation_key(reason: &str) -> Option<&'static str> {
    match reason {
        "Enter the address to listen on, like 0.0.0.0." => {
            Some("settings.remote.validation.listen_empty")
        }
        "Enter an IP address to listen on, like 0.0.0.0 or 127.0.0.1." => {
            Some("settings.remote.validation.listen_invalid")
        }
        "Enter a port from 1 to 65535." => Some("settings.remote.validation.port"),
        "Enter the address other machines use to reach this one." => {
            Some("settings.remote.validation.reach")
        }
        "Enter a name." => Some("settings.remote.validation.name"),
        _ => None,
    }
}

fn validation_text(cx: &App, reason: &'static str) -> String {
    validation_key(reason).map_or_else(|| reason.to_string(), |key| language::text(cx, key))
}

fn machine_add_error_text(cx: &App, error: &remote::AddMachineError) -> String {
    error.key().map_or_else(
        || error.message().to_string(),
        |key| language::text(cx, key),
    )
}

/// The catalog key of a choice's label.
fn close_choice_label(choice: RemoteTabClose) -> &'static str {
    match choice {
        RemoteTabClose::Ask => "settings.remote.close_tab.choice_ask",
        RemoteTabClose::End => "settings.remote.close_tab.choice_end",
        RemoteTabClose::Leave => "settings.remote.close_tab.choice_leave",
    }
}

type PhoneError = ProbeError<ServeError>;

fn phone_error_key(error: &PhoneError) -> &'static str {
    match error {
        ProbeError::Verification(ServeError::NoRoute) => "settings.remote.web.no_route",
        ProbeError::Verification(ServeError::Unavailable) => {
            "settings.remote.web.tailscale_unavailable"
        }
        ProbeError::Unavailable => "settings.remote.web.probe_failed",
        ProbeError::Changed | ProbeError::Verification(ServeError::Unsafe) => {
            "settings.remote.web.unsafe_config"
        }
    }
}

/// Why the previews route wasn't verified: what the Serve configuration
/// says, or the gateway not answering `/__gentle/health` through it.
#[derive(Debug, PartialEq)]
enum PreviewsError {
    Route(PhoneError),
    Unreachable,
}

fn previews_error_key(error: &PreviewsError) -> &'static str {
    match error {
        PreviewsError::Route(ProbeError::Verification(ServeError::NoRoute)) => {
            "settings.remote.web.previews.no_route"
        }
        PreviewsError::Route(error) => phone_error_key(error),
        PreviewsError::Unreachable => "settings.remote.web.previews.unreachable",
    }
}

/// The last check of a route to `target`, which finds a `T` (its URL) or
/// fails with `E`: phone access's link ([`PhoneChecks`]), the previews
/// gateway's, or where Serve publishes that ([`PreviewsRoute`]).
struct RouteChecks<E, T = String> {
    generation: u64,
    probe: Option<RouteProbe<E, T>>,
}

/// The checks of phone access's link.
type PhoneChecks = RouteChecks<PhoneError>;

impl<E, T> Default for RouteChecks<E, T> {
    fn default() -> Self {
        Self {
            generation: 0,
            probe: None,
        }
    }
}

struct RouteProbe<E, T> {
    target: String,
    result: Option<Result<T, E>>,
}

impl<E, T> RouteChecks<E, T> {
    fn start(&mut self, target: String) -> u64 {
        self.generation += 1;
        self.probe = Some(RouteProbe {
            target,
            result: None,
        });
        self.generation
    }

    fn for_target(&self, target: &str) -> Option<&RouteProbe<E, T>> {
        self.probe.as_ref().filter(|probe| probe.target == target)
    }

    fn invalidate_unless(&mut self, target: Option<&str>) -> bool {
        if self
            .probe
            .as_ref()
            .is_some_and(|probe| Some(probe.target.as_str()) != target)
        {
            self.probe = None;
            true
        } else {
            false
        }
    }

    fn complete(&mut self, target: &str, generation: u64, result: Result<T, E>) -> bool {
        if self.generation == generation
            && let Some(probe) = &mut self.probe
            && probe.target == target
            && probe.result.is_none()
        {
            probe.result = Some(result);
            return true;
        }
        false
    }
}

impl<E> RouteChecks<E> {
    fn copy_url(&self, target: &str, generation: u64) -> Option<&str> {
        if self.generation != generation {
            return None;
        }
        self.for_target(target)?
            .result
            .as_ref()?
            .as_ref()
            .ok()
            .map(String::as_str)
    }
}

/// The previews gateway's `command` to run, with Copy.
fn previews_command(command: String, cx: &App) -> Div {
    let shown = format!("remote-previews-command:{command}");
    let copied = language::text(cx, "session.view.copied");
    v_flex()
        .gap_2()
        .debug_selector(|| shown.clone())
        .child(
            div()
                .text_xs()
                .text_color(ui::muted())
                .child(language::text(cx, "settings.remote.web.previews.command")),
        )
        .child(
            div()
                .id("remote-previews-command")
                .w_full()
                .min_w_0()
                .p_2()
                .rounded_md()
                .bg(ui::well())
                .text_size(ui::code_rems(12.))
                .font_family(ui::mono())
                .text_color(ui::fg())
                .truncate()
                .child(command.clone()),
        )
        .child(
            h_flex().flex_wrap().child(
                Button::new("remote-copy-previews-command")
                    .debug_selector(|| "remote-copy-previews-command".into())
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::Copy))
                    .label(language::text(cx, "settings.remote.web.copy"))
                    .on_click(move |_, window, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(command.clone()));
                        window.push_notification(Notification::success(copied.clone()), cx);
                    }),
            ),
        )
}

fn phone_check_step(check: Button, outcome: Option<Div>, cx: &App) -> Div {
    v_flex()
        .pt_3()
        .gap_2()
        .child(
            div()
                .text_xs()
                .text_color(ui::muted())
                .child(language::text(cx, "settings.remote.web.check_hint")),
        )
        .child(
            h_flex()
                .flex_wrap()
                .child(check.debug_selector(|| "remote-phone-check-action".into())),
        )
        .children(outcome)
}

fn phone_outcome(
    checks: &PhoneChecks,
    target: &str,
    copy: impl Fn(&u64, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Option<Div> {
    let generation = checks.generation;
    let result = checks.for_target(target)?.result.as_ref()?;
    let Ok(url) = result else {
        let Err(error) = result else { unreachable!() };
        return Some(
            div().child(
                div()
                    .id("remote-phone-unverified")
                    .debug_selector(|| "remote-phone-unverified".into())
                    .pt_2()
                    .child(error_notice(language::text(cx, phone_error_key(error)))),
            ),
        );
    };
    let code = qr::Qr::new(url).map(|code| {
        div()
            .id("remote-phone-qr")
            .debug_selector(|| "remote-phone-qr".into())
            .child(qr::view(std::rc::Rc::new(code), rems(184. / 16.)))
    });
    Some(
        h_flex().pt_2().gap_4().flex_wrap().children(code).child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .text_xs()
                        .text_color(ui::muted())
                        .child(language::text(cx, "settings.remote.web.ready_label")),
                )
                .child(language::text(cx, "settings.remote.web.ready"))
                .child(div().text_xs().text_color(ui::muted()).child(url.clone()))
                .child(
                    Button::new("remote-copy-phone-link")
                        .debug_selector(|| "remote-copy-phone-link".into())
                        .ghost()
                        .small()
                        .icon(Icon::new(IconName::Copy))
                        .label(language::text(cx, "settings.remote.web.copy_link"))
                        .on_click(move |_, window, cx| copy(&generation, window, cx)),
                ),
        ),
    )
}

fn phone_target(cx: &App) -> Option<String> {
    let state = remote::get(cx)?;
    if state.host() != Some(THIS_MACHINE) {
        return None;
    }
    let web = state.web().filter(|web| web.on && web.error.is_none())?;
    Some(format!("http://127.0.0.1:{}/{}", web.port, web.prefix))
}

/// The preview gateway's loopback port, while it serves beside phone access
/// on this machine, the host.
fn previews_port(cx: &App) -> Option<u16> {
    phone_target(cx)?;
    let gateway = remote::get(cx)?.web()?.gateway.as_ref()?;
    gateway.on.then_some(gateway.port)
}

/// What a previews check is of: the gateway on loopback `port`.
fn previews_target(port: u16) -> String {
    format!("http://127.0.0.1:{port}")
}

/// How the preview gateway stands, as this machine's server says it.
#[derive(Debug, PartialEq)]
enum PreviewsStanding<'a> {
    /// A server from before the gateway, which doesn't report it.
    OldServer,
    /// Phone access serves, but the gateway doesn't: why.
    Failed(&'a str),
    /// Off with no error: it serves only while phone access does, which
    /// doesn't now (just switched on, or not running on the server).
    PhoneOff,
    /// Serving on its loopback port.
    Serving(u16),
}

impl PreviewsStanding<'_> {
    /// The catalog key of the note shown instead of the gateway's rows.
    fn note_key(&self) -> Option<&'static str> {
        match self {
            Self::OldServer => Some("settings.remote.web.previews.old_server"),
            Self::PhoneOff => Some("settings.remote.web.previews.phone_off"),
            Self::Failed(_) | Self::Serving(_) => None,
        }
    }
}

/// How `gateway`, the server's `web.gateway`, stands.
fn previews_standing(
    gateway: Option<&pi_rpc::remote::relay::GatewayStatus>,
) -> PreviewsStanding<'_> {
    match gateway {
        None => PreviewsStanding::OldServer,
        Some(gateway) => match (&gateway.error, gateway.on) {
            (Some(error), _) => PreviewsStanding::Failed(error),
            (None, true) => PreviewsStanding::Serving(gateway.port),
            (None, false) => PreviewsStanding::PhoneOff,
        },
    }
}

/// Where this node's Serve configuration publishes the gateway, or why that
/// couldn't be read.
type PreviewsRoute = Result<GatewayRoute, PhoneError>;

/// Where this node's Serve configuration `status` publishes the gateway on
/// loopback `gateway`, on its current name (`node_status`), by the rule the
/// server's `api/previews` and `phone-url` read it by too
/// ([`pi_rpc::remote::phone_serve::gateway_route`]). Connected without such
/// a name nowhere, to publish on a port nothing uses, as there.
fn diagnose_gateway(
    status: &str,
    gateway: u16,
    node_status: &str,
) -> Result<GatewayRoute, ServeError> {
    let host = match gentle_core::phone_serve::current_host(node_status) {
        Err(ServeError::Unsafe) if connected(node_status) => String::new(),
        host => host?,
    };
    let status: serde_json::Value = serde_json::from_str(status).map_err(|_| ServeError::Unsafe)?;
    Ok(pi_rpc::remote::phone_serve::gateway_route(
        &status, gateway, &host,
    ))
}

/// Whether `node_status` (`tailscale status --json`) says Tailscale is
/// connected.
fn connected(node_status: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(node_status)
        .is_ok_and(|node| node["BackendState"] == "Running")
}

/// [`diagnose_gateway`] of the gateway on loopback `port`, now. Blocks (it
/// runs `tailscale`): call from a background executor.
fn read_previews_route(port: u16) -> PreviewsRoute {
    probe_diagnosed(|status, node| diagnose_gateway(status, port, node))
}

/// The HTTPS URL (`https://<this node>:<port>`, no path) `route`
/// publishes the gateway at.
fn published_url(route: &PreviewsRoute) -> Result<String, PhoneError> {
    let route = route.as_ref().map_err(Clone::clone)?;
    route.url().ok_or(ProbeError::Verification(match route {
        GatewayRoute::Missing { .. } => ServeError::NoRoute,
        _ => ServeError::Unsafe,
    }))
}

/// How to publish the gateway on loopback `gateway`, `route` as read: the
/// command, on the port it is published on or one nothing uses. Else the
/// text that says why there is none, and how to go on: with an unsafe route
/// it would leave it so; with none that could be read, it could replace
/// what already uses its port.
fn previews_publishing(route: &PreviewsRoute, gateway: u16, cx: &App) -> Result<String, String> {
    match route {
        Ok(route) => route
            .command(gateway)
            .ok_or_else(|| language::text(cx, "settings.remote.web.previews.unsafe_route")),
        Err(error) => Err(
            language::text(cx, "settings.remote.web.previews.command_unread")
                .replace("{}", &language::text(cx, phone_error_key(error))),
        ),
    }
}

/// `route`, as read, verified by the gateway answering its health check
/// through it: its URL. Blocks: call from a background executor.
fn check_previews_route(route: &PreviewsRoute) -> Result<String, PreviewsError> {
    let url = published_url(route).map_err(PreviewsError::Route)?;
    if gateway_answers(&url) {
        Ok(url)
    } else {
        Err(PreviewsError::Unreachable)
    }
}

/// Whether the preview gateway answers its health check at `url`, within
/// 5 s. Blocks.
fn gateway_answers(url: &str) -> bool {
    use std::io::Read as _;
    let agent: ureq::Agent = crate::shared::http::config()
        .timeout_global(Some(std::time::Duration::from_secs(5)))
        .http_status_as_error(false)
        // The tailnet isn't reached through a proxy, nor does the gateway
        // redirect: another server's answer would be taken for its own.
        .proxy(None)
        .max_redirects(0)
        .build()
        .into();
    let Ok(mut answer) = agent.get(format!("{url}/__gentle/health")).call() else {
        return false;
    };
    let status = answer.status().as_u16();
    let mut body = String::new();
    let read = answer
        .body_mut()
        .as_reader()
        .take(4096)
        .read_to_string(&mut body);
    read.is_ok() && gentle_core::phone_serve::gateway_health_ok(status, &body)
}

pub(super) struct RemoteUi {
    phone_checks: PhoneChecks,
    phone_task: Option<Task<()>>,
    previews_checks: RouteChecks<PreviewsError>,
    previews_task: Option<Task<()>>,
    /// Where Serve publishes the previews gateway: read once its rows show
    /// ([`SettingsView::ask_previews_route`]), and again by each check.
    previews_route: RouteChecks<PhoneError, GatewayRoute>,
    previews_route_task: Option<Task<()>>,
    /// [`read_previews_route`], but in tests.
    read_previews_route: fn(u16) -> PreviewsRoute,
    /// One input per [`Field`], in its order.
    inputs: [Entity<InputState>; Field::ALL.len()],
    /// Why the text in each field was refused; the setting kept its value.
    refused: [Option<&'static str>; Field::ALL.len()],
    /// Add a machine: a pairing link, or a server's SSH or tailnet address.
    machine_add: Entity<InputState>,
    /// The name this computer goes by on the machines it pairs with; asked
    /// for only while `machine_add` holds a pairing link.
    machine_device: Entity<InputState>,
    /// The new name of the machine being renamed, whose key is `renaming`.
    machine_name: Entity<InputState>,
    renaming: Option<String>,
    /// Why the name typed was refused.
    name_refused: Option<&'static str>,
    /// The add count last seen: a newer one clears `machine_add`.
    seen_adds: u64,
    /// ntfy's topic URL and access token, as typed.
    ntfy_url: Entity<InputState>,
    ntfy_token: Entity<InputState>,
    /// The catalog key of why the ntfy fields were refused.
    ntfy_refused: Option<&'static str>,
    /// ntfy's URL as the server last said it: a new one fills `ntfy_url`.
    seen_ntfy_url: Option<String>,
    _inputs: Vec<Subscription>,
}

impl RemoteUi {
    pub(super) fn new(window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        let setting = remote::get(cx).map(|remote| remote.setting().clone());
        let inputs = Field::ALL.map(|field| {
            let text = setting.as_ref().map(|s| field.text(s)).unwrap_or_default();
            cx.new(|cx| {
                let mut state = InputState::new(window, cx);
                state.set_value(text, window, cx);
                state
            })
        });
        let mut subscriptions: Vec<Subscription> = Field::ALL
            .iter()
            .zip(&inputs)
            .map(|(field, input)| {
                let field = *field;
                cx.subscribe(input, move |this, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                        this.apply_remote_field(field, cx);
                    }
                })
            })
            .collect();
        let machine_add = cx.new(|cx| {
            InputState::new(window, cx).placeholder(language::text(
                cx,
                "settings.remote.machines.add_placeholder",
            ))
        });
        let host_name = sysinfo::System::host_name().unwrap_or_default();
        let machine_device = cx.new(|cx| {
            let mut state = InputState::new(window, cx);
            state.set_value(host_name, window, cx);
            state
        });
        let machine_name = cx.new(|cx| InputState::new(window, cx));
        let ntfy_url = cx.new(|cx| {
            InputState::new(window, cx).placeholder(language::text(
                cx,
                "settings.remote.notify.ntfy.url_placeholder",
            ))
        });
        let ntfy_token = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder(language::text(
                    cx,
                    "settings.remote.notify.ntfy.token_placeholder",
                ))
        });
        for input in [&ntfy_url, &ntfy_token] {
            subscriptions.push(cx.subscribe_in(
                input,
                window,
                |this, _, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                        this.apply_ntfy(false, window, cx);
                    }
                },
            ));
        }
        subscriptions.push(cx.subscribe(
            &machine_add,
            |this, _, event: &InputEvent, cx| match event {
                InputEvent::PressEnter { .. } => this.add_machine(cx),
                // This computer's name shows while the text is a link.
                InputEvent::Change => cx.notify(),
                _ => {}
            },
        ));
        subscriptions.push(
            cx.subscribe(&machine_name, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    this.apply_machine_name(cx);
                }
            }),
        );
        subscriptions.push(
            cx.observe_global_in::<remote::Remote>(window, |this, window, cx| {
                this.clear_added_field(window, cx);
                this.show_ntfy_url(window, cx);
                if this
                    .remote
                    .phone_checks
                    .invalidate_unless(phone_target(cx).as_deref())
                {
                    this.remote.phone_task = None;
                    cx.notify();
                }
                let previews = previews_port(cx).map(previews_target);
                if this.remote.forget_previews_unless(previews.as_deref()) {
                    cx.notify();
                }
            }),
        );
        // How many phones subscribed changes on the phone: asked afresh.
        remote::ask_notify(cx);
        Self {
            inputs,
            refused: [None; Field::ALL.len()],
            machine_add,
            machine_device,
            machine_name,
            renaming: None,
            name_refused: None,
            seen_adds: remote::get(cx).map_or(0, |state| state.adds()),
            ntfy_url,
            ntfy_token,
            ntfy_refused: None,
            seen_ntfy_url: None,
            phone_checks: PhoneChecks::default(),
            phone_task: None,
            previews_checks: RouteChecks::default(),
            previews_task: None,
            previews_route: RouteChecks::default(),
            previews_route_task: None,
            read_previews_route,
            _inputs: subscriptions,
        }
    }

    /// Forget what was read and checked of the previews gateway unless it is
    /// `target`'s; whether anything was.
    fn forget_previews_unless(&mut self, target: Option<&str>) -> bool {
        let checked = self.previews_checks.invalidate_unless(target);
        if checked {
            self.previews_task = None;
        }
        let read = self.previews_route.invalidate_unless(target);
        if read {
            self.previews_route_task = None;
        }
        checked || read
    }
}

impl SettingsView {
    /// How closing a tab whose agent runs on another machine ends or leaves
    /// it there: ask every time, end it there, or leave it running.
    pub(super) fn remote_close_section(&self, cx: &mut Context<Self>) -> Div {
        let choice = remote_close::choice(cx);
        let labels: Vec<String> = RemoteTabClose::ALL
            .iter()
            .map(|choice| language::text(cx, close_choice_label(*choice)))
            .collect();
        let now = language::text(cx, "settings.remote.close_tab.now")
            .replace("{}", &language::text(cx, close_choice_label(choice)));
        section_described(
            IconName::X,
            language::text(cx, "settings.remote.close_tab.title"),
            language::text(cx, "settings.remote.close_tab.description"),
        )
        .child(div().pt_2().child(ui::segmented(
            "remote-close-tab",
            language::text(cx, "settings.remote.close_tab.title"),
            &labels,
            RemoteTabClose::ALL.iter().position(|each| *each == choice),
            cx.listener(|_, index: &usize, _, cx| {
                remote_close::set_choice(RemoteTabClose::ALL[*index], cx);
                cx.notify();
            }),
        )))
        .child(div().pt_2().text_xs().text_color(ui::muted()).child(now))
    }

    /// Open on Remote access (the title bar's Host chip, the sidebar).
    pub(crate) fn show_remote_access(&mut self, cx: &mut Context<Self>) {
        self.navigate_to(super::navigation::SettingsPage::RemoteAccess, cx);
    }

    /// A machine added: empty Add a machine.
    fn clear_added_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(adds) = remote::get(cx).map(|state| state.adds()) else {
            return;
        };
        if adds == self.remote.seen_adds {
            return;
        }
        self.remote.seen_adds = adds;
        self.remote
            .machine_add
            .update(cx, |state, cx| state.set_value("", window, cx));
        cx.notify();
    }

    /// The server said another ntfy URL: show it.
    fn show_ntfy_url(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let said = remote::get(cx)
            .and_then(|state| state.notify()?.ntfy.as_ref())
            .map(|ntfy| ntfy.url.clone());
        if said.is_none() || said == self.remote.seen_ntfy_url {
            return;
        }
        self.remote.seen_ntfy_url = said.clone();
        self.remote.ntfy_url.update(cx, |state, cx| {
            state.set_value(said.unwrap_or_default(), window, cx)
        });
    }

    /// Send ntfy as typed: when `switch_on`, or while it is on and the
    /// fields changed. A token typed is sent once and cleared; left empty,
    /// the server keeps the one it has for the same URL. What isn't valid
    /// is refused under the fields and changes nothing.
    fn apply_ntfy(&mut self, switch_on: bool, window: &mut Window, cx: &mut Context<Self>) {
        let kept = remote::get(cx).and_then(|state| state.notify()?.ntfy.clone());
        if !switch_on && kept.is_none() {
            return;
        }
        let url = self.remote.ntfy_url.read(cx).value().trim().to_string();
        let token = self.remote.ntfy_token.read(cx).value().trim().to_string();
        if !switch_on && token.is_empty() && kept.is_some_and(|kept| kept.url == url) {
            self.remote.ntfy_refused = None;
            cx.notify();
            return;
        }
        let mut typed = serde_json::json!({"url": url});
        if !token.is_empty() {
            typed["token"] = token.into();
        }
        match NtfySetting::parse(&typed) {
            Ok(setting) => {
                self.remote.ntfy_refused = None;
                remote::set_ntfy(Some(&setting), cx);
                self.remote
                    .ntfy_token
                    .update(cx, |state, cx| state.set_value("", window, cx));
            }
            Err(_) => {
                let url_ok = NtfySetting::parse(&serde_json::json!({"url": url})).is_ok();
                self.remote.ntfy_refused = Some(if url_ok {
                    "settings.remote.notify.ntfy.token_invalid"
                } else {
                    "settings.remote.notify.ntfy.url_invalid"
                });
            }
        }
        cx.notify();
    }

    /// Take what was typed in `field`: a valid value is saved and applied,
    /// an invalid one is refused with the reason and changes nothing.
    fn apply_remote_field(&mut self, field: Field, cx: &mut Context<Self>) {
        let Some(setting) = remote::get(cx).map(|remote| remote.setting().clone()) else {
            return;
        };
        let drafts = self
            .remote
            .inputs
            .each_ref()
            .map(|input| input.read(cx).value().to_string());
        let (applied, reason) =
            apply_valid_remote_draft(setting, field, drafts.each_ref().map(String::as_str));
        self.remote.refused[field.index()] = reason;
        if let Some(setting) = applied {
            remote::set(setting, cx);
        }
        cx.notify();
    }

    pub(super) fn remote_host_section(&self, cx: &mut Context<Self>) -> Div {
        let Some(state) = remote::get(cx) else {
            return section(
                IconName::Server,
                language::text(cx, "settings.remote.this_machine"),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(ui::muted())
                    .child(language::text(cx, "settings.remote.unavailable")),
            );
        };
        let setting = state.setting().clone();
        let listening = state.listening();
        let error = state.error().map(str::to_string);
        let unsaved = state.save_error().map(|error| {
            error_notice(language::text(cx, "settings.remote.unsaved").replace("{}", error))
        });
        let switch = cx.listener(|this, index: &usize, _, cx| {
            if let Some(setting) = remote::get(cx).map(|remote| remote.setting().clone()) {
                dispatch_host_switch(
                    setting,
                    *index == 1,
                    &this.remote.inputs,
                    &mut this.remote.refused,
                    cx,
                    remote::set,
                );
            }
            cx.notify();
        });
        let status = match (listening, error) {
            (Some(address), _) => Some(status_line(
                IconName::CircleCheck,
                ui::success(),
                language::text(cx, "settings.remote.listening").replace("{}", &address.to_string()),
            )),
            (None, Some(error)) => Some(error_notice(
                language::text(cx, "settings.remote.not_listening").replace("{}", &error),
            )),
            (None, None) => None,
        };
        section(
            IconName::Server,
            language::text(cx, "settings.remote.this_machine"),
        )
        .child(control(
            language::text(cx, "settings.remote.host"),
            false,
            ui::segmented(
                "remote-host",
                language::text(cx, "settings.remote.host"),
                &[
                    language::text(cx, "settings.toggle.off"),
                    language::text(cx, "settings.toggle.on"),
                ],
                Some(usize::from(setting.enabled)),
                switch,
            ),
        ))
        .children(unsaved)
        .children(status)
        .children(Field::ALL.map(|field| self.remote_field(field, cx)))
        .child(
            div()
                .pt_2()
                .text_xs()
                .text_color(ui::faint())
                .child(language::text(cx, "settings.remote.hint")),
        )
    }

    /// A field over the page's width (in a row of its own, an input
    /// shrinks to nothing), its refusal under it.
    fn remote_field(&self, which: Field, cx: &App) -> Div {
        let refused = self.remote.refused[which.index()];
        stacked(
            language::text(cx, which.label()),
            None,
            v_flex()
                .gap_1()
                .child(field(
                    Input::new(&self.remote.inputs[which.index()])
                        .appearance(false)
                        .small(),
                    refused.is_some(),
                ))
                .children(refused.map(|reason| error_notice(validation_text(cx, reason)))),
        )
    }

    pub(super) fn remote_pairing_section(&self, cx: &mut Context<Self>) -> Div {
        let section = section(
            IconName::Link,
            language::text(cx, "settings.remote.pair.section"),
        );
        let Some(state) = remote::get(cx).filter(|remote| remote.listening().is_some()) else {
            let on = remote::get(cx).is_some_and(|remote| remote.setting().enabled);
            return section.child(
                div()
                    .text_xs()
                    .text_color(ui::muted())
                    .child(language::text(
                        cx,
                        if on {
                            "settings.remote.pair.until_listening"
                        } else {
                            "settings.remote.pair.switch_on"
                        },
                    )),
            );
        };
        let asking = state
            .pairing_request()
            .map(|request| pairing_request(request, cx));
        let shown = state.pairing();
        let code: AnyElement = match shown {
            None => div().into_any_element(),
            Some(Err(error)) => error_notice(error.clone()).into_any_element(),
            Some(Ok(pairing)) => {
                let link = pairing.link.clone();
                let copied = language::text(cx, "session.view.copied");
                h_flex()
                    .pt_3()
                    .gap_4()
                    .flex_wrap()
                    .items_start()
                    .child(qr::view(pairing.qr.clone(), rems(184. / 16.)))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(rems(200. / 16.))
                            .gap_2()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(ui::muted())
                                    .child(language::text(cx, "settings.remote.pair.scan")),
                            )
                            .child(
                                div()
                                    .id("remote-pairing-link")
                                    .p_2()
                                    .rounded_md()
                                    .bg(ui::well())
                                    .text_size(ui::code_rems(12.))
                                    .font_family(ui::mono())
                                    .text_color(ui::fg())
                                    .child(link.clone()),
                            )
                            .child(
                                h_flex().child(
                                    Button::new("remote-copy-link")
                                        .ghost()
                                        .small()
                                        .icon(Icon::new(IconName::Copy))
                                        .label(language::text(cx, "settings.remote.pair.copy_link"))
                                        .on_click(move |_, window, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                link.clone(),
                                            ));
                                            window.push_notification(
                                                Notification::success(copied.clone()),
                                                cx,
                                            );
                                        }),
                                ),
                            )
                            .child(div().text_xs().text_color(ui::faint()).child(
                                language::text(cx, "settings.remote.pair.valid_for").replace(
                                    "{}",
                                    &(pi_rpc::remote::CODE_LIFETIME.as_secs() / 60).to_string(),
                                ),
                            )),
                    )
                    .into_any_element()
            }
        };
        section
            .children(asking)
            .child(
                h_flex().child(
                    Button::new("remote-new-code")
                        .ghost()
                        .small()
                        .icon(Icon::new(IconName::Link))
                        .label(language::text(
                            cx,
                            if matches!(shown, Some(Ok(_))) {
                                "settings.remote.pair.new_code"
                            } else {
                                "settings.remote.pair.create"
                            },
                        ))
                        .on_click(|_, _, cx| remote::new_pairing(cx)),
                ),
            )
            .child(code)
    }

    /// Reachable from the tailnet: the switch, how the server's tailnet
    /// listener stands under it and, while it listens there with a name,
    /// the address as a QR another of the owner's devices scans.
    pub(super) fn remote_tailnet_section(&self, cx: &mut Context<Self>) -> Div {
        let section = section(
            IconName::Globe,
            language::text(cx, "settings.remote.tailnet.section"),
        );
        let phone = self.remote_phone_rows(cx);
        let section = section.children(phone);
        let Some(state) = remote::get(cx) else {
            return section;
        };
        // Dimmed while this machine's server isn't connected.
        let on = state.tailnet_on();
        let status = match (on, state.tailnet_error()) {
            (Some(true), Some(error)) => Some(error_notice(
                language::text(cx, "settings.remote.tailnet.not_listening").replace("{}", error),
            )),
            (Some(true), None) => Some(status_line(
                IconName::CircleCheck,
                ui::success(),
                language::text(cx, "settings.remote.tailnet.listening"),
            )),
            _ => None,
        };
        let switch = cx.listener(|_, index: &usize, _, cx| {
            remote::set_tailnet(*index == 1, cx);
            cx.notify();
        });
        let section = section
            .child(control(
                language::text(cx, "settings.remote.tailnet.switch"),
                on.is_none(),
                ui::segmented(
                    "remote-tailnet",
                    language::text(cx, "settings.remote.tailnet.switch"),
                    &[
                        language::text(cx, "settings.toggle.off"),
                        language::text(cx, "settings.toggle.on"),
                    ],
                    on.map(usize::from),
                    switch,
                ),
            ))
            .children(status)
            .child(
                div()
                    .pt_2()
                    .text_xs()
                    .text_color(ui::faint())
                    .child(language::text(cx, "settings.remote.tailnet.switch_hint")),
            );
        let Some(tailnet) = state.tailnet() else {
            return section;
        };
        let address = tailnet.address.clone();
        let copied = language::text(cx, "session.view.copied");
        section.child(
            h_flex()
                .gap_4()
                .flex_wrap()
                .items_start()
                .child(qr::view(tailnet.qr.clone(), rems(184. / 16.)))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w(rems(200. / 16.))
                        .gap_2()
                        .child(
                            div()
                                .text_xs()
                                .text_color(ui::muted())
                                .child(language::text(cx, "settings.remote.tailnet.hint")),
                        )
                        .child(
                            div()
                                .id("remote-tailnet-address")
                                .p_2()
                                .rounded_md()
                                .bg(ui::well())
                                .text_size(ui::code_rems(12.))
                                .font_family(ui::mono())
                                .text_color(ui::fg())
                                .child(address.clone()),
                        )
                        .child(
                            h_flex().child(
                                Button::new("remote-copy-tailnet")
                                    .ghost()
                                    .small()
                                    .icon(Icon::new(IconName::Copy))
                                    .label(language::text(cx, "settings.remote.tailnet.copy"))
                                    .on_click(move |_, window, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            address.clone(),
                                        ));
                                        window.push_notification(
                                            Notification::success(copied.clone()),
                                            cx,
                                        );
                                    }),
                            ),
                        ),
                ),
        )
    }

    /// Phone access, while this machine is the host: the switch, how it
    /// stands and, while it serves, its loopback address and the exact
    /// `tailscale serve` command that puts it on the owner's tailnet.
    /// While another machine (or none) is the host, why the switch isn't
    /// here: only the host serves the phone, and a Windows machine can't be
    /// the host.
    fn remote_phone_rows(&self, cx: &mut Context<Self>) -> Option<Div> {
        let state = remote::get(cx)?;
        if state.host() != Some(THIS_MACHINE) {
            let windows = state.machines().iter().any(|machine| {
                machine.saved.is_this_machine() && machine.host_offer() == HostOffer::Windows
            });
            let why = if windows {
                "settings.remote.web.needs_host_windows"
            } else {
                "settings.remote.web.needs_host"
            };
            return Some(
                v_flex().pb_4().child(stacked(
                    language::text(cx, "settings.remote.web.switch"),
                    None,
                    div()
                        .text_xs()
                        .text_color(ui::muted())
                        .child(language::text(cx, why)),
                )),
            );
        }
        let web = state.web().cloned();
        let on = web.as_ref().map(|web| web.on);
        let status = match &web {
            Some(web) if web.on => Some(match &web.error {
                Some(error) => error_notice(
                    language::text(cx, "settings.remote.web.not_serving").replace("{}", error),
                ),
                None => status_line(
                    IconName::CircleCheck,
                    ui::success(),
                    language::text(cx, "settings.remote.web.serving"),
                ),
            }),
            _ => None,
        };
        let switch = cx.listener(|this, index: &usize, _, cx| {
            this.remote.phone_checks.invalidate_unless(None);
            this.remote.phone_task = None;
            this.remote.forget_previews_unless(None);
            remote::set_web(*index == 1, cx);
            cx.notify();
        });
        let rows = v_flex()
            .pb_4()
            .child(control(
                language::text(cx, "settings.remote.web.switch"),
                on.is_none(),
                ui::segmented(
                    "remote-web",
                    language::text(cx, "settings.remote.web.switch"),
                    &[
                        language::text(cx, "settings.toggle.off"),
                        language::text(cx, "settings.toggle.on"),
                    ],
                    on.map(usize::from),
                    switch,
                ),
            ))
            .children(status)
            .child(
                div()
                    .pt_2()
                    .text_xs()
                    .text_color(ui::faint())
                    .child(language::text(cx, "settings.remote.web.switch_hint")),
            );
        let Some(target) = phone_target(cx) else {
            return Some(rows);
        };
        let command = format!("tailscale serve --bg {target}");
        let checking = self
            .remote
            .phone_checks
            .for_target(&target)
            .is_some_and(|probe| probe.result.is_none());
        let copied = language::text(cx, "session.view.copied");
        let link_copied = copied.clone();
        let copy = cx.listener(move |this, generation: &u64, window, cx| {
            if let Some(target) = phone_target(cx)
                && let Some(url) = this.remote.phone_checks.copy_url(&target, *generation)
            {
                cx.write_to_clipboard(ClipboardItem::new_string(url.to_owned()));
                window.push_notification(Notification::success(link_copied.clone()), cx);
            }
        });
        let outcome = phone_outcome(&self.remote.phone_checks, &target, copy, cx);
        let check = Button::new("remote-check-phone-link")
            .primary()
            .small()
            .disabled(checking)
            .label(language::text(
                cx,
                if checking {
                    "settings.remote.web.checking"
                } else {
                    "settings.remote.web.check"
                },
            ))
            .on_click(cx.listener(|this, _, _, cx| this.check_phone_connection(cx)));
        Some(
            rows.child(
                div()
                    .pt_2()
                    .text_xs()
                    .text_color(ui::muted())
                    .child(language::text(cx, "settings.remote.web.command")),
            )
            .child(
                div()
                    .id("remote-web-command")
                    .mt_2()
                    .w_full()
                    .min_w_0()
                    .p_2()
                    .rounded_md()
                    .bg(ui::well())
                    .text_size(ui::code_rems(12.))
                    .font_family(ui::mono())
                    .text_color(ui::fg())
                    .truncate()
                    .child(command.clone()),
            )
            .child(
                h_flex().pt_2().gap_2().flex_wrap().child(
                    Button::new("remote-copy-web-command")
                        .ghost()
                        .small()
                        .icon(Icon::new(IconName::Copy))
                        .label(language::text(cx, "settings.remote.web.copy"))
                        .on_click(move |_, window, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(command.clone()));
                            window.push_notification(Notification::success(copied.clone()), cx);
                        }),
                ),
            )
            .child(phone_check_step(check, outcome, cx))
            .children(self.remote_previews_rows(cx)),
        )
    }

    /// Previews, under Phone access while it serves: how the preview
    /// gateway beside it stands (serving on its port, or why not, from the
    /// server; off, with phone access not serving, said plainly), the second
    /// `tailscale serve` command that publishes it, once Serve's
    /// configuration was read ([`previews_publishing`]), with Copy, and a
    /// check that the HTTPS route reaches it.
    fn remote_previews_rows(&self, cx: &mut Context<Self>) -> Option<Div> {
        let gateway = remote::get(cx)?.web()?.gateway.clone();
        let title = language::text(cx, "settings.remote.web.previews.title");
        let hint = Some(language::text(cx, "settings.remote.web.previews.hint").into());
        let standing = previews_standing(gateway.as_ref());
        if let Some(note) = standing.note_key() {
            return Some(
                stacked(
                    title,
                    hint,
                    div()
                        .debug_selector(|| "remote-previews-note".into())
                        .text_xs()
                        .text_color(ui::muted())
                        .child(language::text(cx, note)),
                )
                .mt_3(),
            );
        }
        let gateway_port = match standing {
            PreviewsStanding::Failed(error) => {
                return Some(
                    stacked(
                        title,
                        hint,
                        error_notice(
                            language::text(cx, "settings.remote.web.previews.not_serving")
                                .replace("{}", error),
                        ),
                    )
                    .mt_3(),
                );
            }
            PreviewsStanding::Serving(port) => port,
            // Said by their note, above.
            PreviewsStanding::OldServer | PreviewsStanding::PhoneOff => return None,
        };
        let status = status_line(
            IconName::CircleCheck,
            ui::success(),
            language::text(cx, "settings.remote.web.previews.serving")
                .replace("{}", &gateway_port.to_string()),
        )
        .pt_0();
        let target = previews_target(gateway_port);
        // Read once shown: this draws again when it comes.
        let read = self.remote.previews_route.for_target(&target);
        if read.is_none() {
            let view = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = view.update(cx, |this, cx| this.ask_previews_route(cx));
            });
        }
        let publishing = read
            .and_then(|probe| probe.result.as_ref())
            .map(|route| previews_publishing(route, gateway_port, cx));
        let no_command = matches!(publishing, Some(Err(_)));
        let publishing = match publishing {
            None => div()
                .debug_selector(|| "remote-previews-reading".into())
                .text_xs()
                .text_color(ui::muted())
                .child(language::text(cx, "settings.remote.web.previews.reading")),
            Some(Err(why)) => error_notice(why),
            Some(Ok(command)) => previews_command(command, cx),
        };
        let check = self.remote.previews_checks.for_target(&target);
        let checking = check.is_some_and(|probe| probe.result.is_none());
        let outcome = check
            .and_then(|probe| probe.result.as_ref())
            // Said above, with why there is no command.
            .filter(|_| !no_command)
            .map(|result| match result {
                Ok(url) => status_line(
                    IconName::CircleCheck,
                    ui::success(),
                    language::text(cx, "settings.remote.web.previews.ready").replace("{}", url),
                )
                .debug_selector(|| "remote-previews-ready".into()),
                Err(error) => error_notice(language::text(cx, previews_error_key(error))),
            });
        let check = Button::new("remote-check-previews")
            .debug_selector(|| "remote-check-previews".into())
            .ghost()
            .small()
            .disabled(checking)
            .label(language::text(
                cx,
                if checking {
                    "settings.remote.web.checking"
                } else {
                    "settings.remote.web.previews.check"
                },
            ))
            .on_click(cx.listener(|this, _, _, cx| this.check_previews_connection(cx)));
        Some(
            stacked(
                title,
                hint,
                v_flex()
                    .gap_2()
                    .child(status)
                    .child(publishing)
                    .child(
                        div()
                            .text_xs()
                            .text_color(ui::muted())
                            .child(language::text(
                                cx,
                                "settings.remote.web.previews.check_hint",
                            )),
                    )
                    .child(h_flex().flex_wrap().child(check))
                    .children(outcome),
            )
            .mt_3(),
        )
    }

    /// Read, in the background, where Serve publishes the previews gateway,
    /// for its command; once for each gateway while this screen is open, as
    /// each check reads it again.
    fn ask_previews_route(&mut self, cx: &mut Context<Self>) {
        let Some(port) = previews_port(cx) else {
            return;
        };
        let target = previews_target(port);
        if self.remote.previews_route.for_target(&target).is_some() {
            return;
        }
        let generation = self.remote.previews_route.start(target.clone());
        let read = self.remote.read_previews_route;
        self.remote.previews_route_task = Some(cx.spawn(async move |this, cx| {
            let route = cx
                .background_executor()
                .spawn(async move { read(port) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this
                    .remote
                    .previews_route
                    .complete(&target, generation, route)
                {
                    cx.notify();
                }
            });
        }));
    }

    fn check_previews_connection(&mut self, cx: &mut Context<Self>) {
        let Some(port) = previews_port(cx) else {
            return;
        };
        let target = previews_target(port);
        if self
            .remote
            .previews_checks
            .for_target(&target)
            .is_some_and(|probe| probe.result.is_none())
        {
            return;
        }
        let generation = self.remote.previews_checks.start(target.clone());
        let read = self.remote.read_previews_route;
        self.remote.previews_task = Some(cx.spawn(async move |this, cx| {
            let (route, result) = cx
                .background_executor()
                .spawn(async move {
                    let route = read(port);
                    let result = check_previews_route(&route);
                    (route, result)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if previews_port(cx).map(previews_target).as_deref() == Some(target.as_str())
                    && this
                        .remote
                        .previews_checks
                        .complete(&target, generation, result)
                {
                    // Its command follows what was just read.
                    let read = this.remote.previews_route.start(target.clone());
                    this.remote.previews_route.complete(&target, read, route);
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    fn check_phone_connection(&mut self, cx: &mut Context<Self>) {
        let Some(target) = phone_target(cx) else {
            return;
        };
        if self
            .remote
            .phone_checks
            .for_target(&target)
            .is_some_and(|probe| probe.result.is_none())
        {
            return;
        }
        // The preview gateway's route, beside the phone's, is not in its way.
        let gateway = remote::get(cx)
            .and_then(|state| state.web()?.gateway.as_ref())
            .map(|gateway| gateway.port);
        let generation = self.remote.phone_checks.start(target.clone());
        self.remote.phone_task = Some(cx.spawn(async move |this, cx| {
            let upstream = target.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    pi_rpc::remote::phone_serve::probe_diagnosed(|status, node| {
                        let status = match gateway {
                            Some(gateway) => {
                                pi_rpc::remote::phone_serve::without_gateway_routes(status, gateway)
                            }
                            None => status.to_string(),
                        };
                        gentle_core::phone_serve::diagnose_current_https_url(
                            &status, &upstream, node,
                        )
                    })
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if phone_target(cx).as_deref() == Some(target.as_str())
                    && this
                        .remote
                        .phone_checks
                        .complete(&target, generation, result)
                {
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    /// Notifications, while this machine is the host: the phones Web Push
    /// reaches, ntfy (on or off, its topic URL and access token), a test
    /// for each and how the last one went.
    pub(super) fn remote_notify_section(&self, cx: &mut Context<Self>) -> Div {
        let Some(state) = remote::get(cx).filter(|state| state.host() == Some(THIS_MACHINE)) else {
            return div();
        };
        let status = state.notify().cloned();
        let tested = state.notify_test().cloned();
        let outcome = |channel: NotifyChannel, cx: &App| {
            let (tested_channel, outcome) = tested.as_ref()?;
            (*tested_channel == channel).then(|| match outcome {
                None => status_line(
                    IconName::Loader,
                    ui::muted(),
                    language::text(cx, "settings.remote.notify.testing"),
                ),
                Some(Ok(())) => status_line(
                    IconName::CircleCheck,
                    ui::success(),
                    language::text(cx, "settings.remote.notify.tested"),
                ),
                Some(Err(why)) => error_notice(
                    language::text(cx, "settings.remote.notify.test_failed").replace("{}", why),
                ),
            })
        };
        let test_button = |id: &'static str, channel: NotifyChannel, enabled: bool, cx: &App| {
            Button::new(id)
                .ghost()
                .small()
                .icon(Icon::new(IconName::Bell))
                .label(language::text(cx, "settings.remote.notify.test"))
                .disabled(!enabled)
                .on_click(move |_, _, cx| remote::test_notify(channel, cx))
        };
        let phones = status.as_ref().map_or(0, |status| status.push_phones);
        let phones_text = match phones {
            0 => language::text(cx, "settings.remote.notify.push.none"),
            1 => language::text(cx, "settings.remote.notify.push.one"),
            n => {
                language::text(cx, "settings.remote.notify.push.many").replace("{}", &n.to_string())
            }
        };
        let ntfy = status.as_ref().map(|status| status.ntfy.clone());
        let ntfy_on = ntfy.as_ref().map(Option::is_some);
        let token_set = ntfy.flatten().is_some_and(|ntfy| ntfy.token_set);
        let switch = cx.listener(|this, index: &usize, window, cx| {
            if *index == 1 {
                this.apply_ntfy(true, window, cx);
            } else {
                remote::set_ntfy(None, cx);
            }
            cx.notify();
        });
        let refused = self
            .remote
            .ntfy_refused
            .map(|key| error_notice(language::text(cx, key)));
        section(
            IconName::Bell,
            language::text(cx, "settings.remote.notify.section"),
        )
        .child(
            setting(
                language::text(cx, "settings.remote.notify.push"),
                Some(phones_text.into()),
                test_button("remote-test-push", NotifyChannel::Push, phones > 0, cx),
            )
            .when(status.is_none(), |row| row.opacity(0.6)),
        )
        .children(outcome(NotifyChannel::Push, cx))
        .child(control(
            language::text(cx, "settings.remote.notify.ntfy"),
            ntfy_on.is_none(),
            ui::segmented(
                "remote-ntfy",
                language::text(cx, "settings.remote.notify.ntfy"),
                &[
                    language::text(cx, "settings.toggle.off"),
                    language::text(cx, "settings.toggle.on"),
                ],
                ntfy_on.map(usize::from),
                switch,
            ),
        ))
        .child(stacked(
            language::text(cx, "settings.remote.notify.ntfy.url"),
            Some(language::text(cx, "settings.remote.notify.ntfy.url_hint").into()),
            field(
                Input::new(&self.remote.ntfy_url).appearance(false).small(),
                self.remote.ntfy_refused == Some("settings.remote.notify.ntfy.url_invalid"),
            ),
        ))
        .child(stacked(
            language::text(cx, "settings.remote.notify.ntfy.token"),
            Some(
                language::text(
                    cx,
                    if token_set {
                        "settings.remote.notify.ntfy.token_saved"
                    } else {
                        "settings.remote.notify.ntfy.token_hint"
                    },
                )
                .into(),
            ),
            v_flex()
                .gap_1()
                .child(field(
                    Input::new(&self.remote.ntfy_token)
                        .appearance(false)
                        .small(),
                    self.remote.ntfy_refused == Some("settings.remote.notify.ntfy.token_invalid"),
                ))
                .children(refused),
        ))
        .child(h_flex().child(test_button(
            "remote-test-ntfy",
            NotifyChannel::Ntfy,
            ntfy_on == Some(true),
            cx,
        )))
        .children(outcome(NotifyChannel::Ntfy, cx))
        .child(
            div()
                .pt_2()
                .text_xs()
                .text_color(ui::faint())
                .child(language::text(cx, "settings.remote.notify.hint")),
        )
    }

    pub(super) fn remote_devices_section(&self, cx: &mut Context<Self>) -> Div {
        let section = section(
            IconName::Smartphone,
            language::text(cx, "settings.remote.devices.section"),
        );
        let Some(state) = remote::get(cx) else {
            return section;
        };
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        let rows = state.devices().iter().enumerate().map(|(ix, device)| {
            let key = device.key.clone();
            let short: String = device.key.chars().take(12).collect();
            let added =
                gentle_core::sessions::relative_time(now_ms, device.added as i64 * 1000, &|key| {
                    language::text(cx, key)
                });
            let added = language::text(cx, "settings.remote.devices.added")
                .replace("{added}", &added)
                .replace("{key}", &short);
            h_flex()
                .py_1()
                .gap_2()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .truncate()
                                .text_sm()
                                .text_color(ui::fg())
                                .child(device.name.clone()),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_xs()
                                .text_color(ui::faint())
                                .child(added),
                        ),
                )
                .child(
                    Button::new(("remote-revoke", ix))
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::Unlink))
                        .label(language::text(cx, "settings.remote.devices.revoke"))
                        .tooltip(language::text(cx, "settings.remote.devices.revoke_tip"))
                        .on_click(move |_, _, cx| remote::revoke(&key, cx)),
                )
        });
        section
            .children(
                state
                    .devices_error()
                    .map(|error| error_notice(error.to_string())),
            )
            .when(state.devices().is_empty(), |section| {
                section.child(
                    div()
                        .text_xs()
                        .text_color(ui::muted())
                        .child(language::text(cx, "settings.remote.devices.none")),
                )
            })
            .children(rows)
    }
}

impl SettingsView {
    /// Add the machine typed in Add a machine: pair with it from its link,
    /// or reach it at its server's address.
    fn add_machine(&mut self, cx: &mut Context<Self>) {
        let text = self.remote.machine_add.read(cx).value().to_string();
        let device = self.remote.machine_device.read(cx).value().to_string();
        remote::add_machine(&text, &device, cx);
        cx.notify();
    }

    /// Rename the machine being renamed to what was typed; an empty name is
    /// refused and the field stays.
    fn apply_machine_name(&mut self, cx: &mut Context<Self>) {
        let Some(fingerprint) = self.remote.renaming.clone() else {
            return;
        };
        let name = self.remote.machine_name.read(cx).value().to_string();
        self.remote.name_refused = remote::rename_machine(&fingerprint, &name, cx).err();
        if self.remote.name_refused.is_none() {
            self.remote.renaming = None;
        }
        cx.notify();
    }

    pub(super) fn remote_machines_section(&self, cx: &mut Context<Self>) -> Div {
        let section = section(
            IconName::Monitor,
            language::text(cx, "settings.remote.machines.section"),
        );
        let Some(state) = remote::get(cx) else {
            return section;
        };
        let machines: Vec<Listed> = state
            .machines()
            .iter()
            .map(|machine| {
                let sessions = machine
                    .sessions
                    .iter()
                    .map(|info| (info.id.clone(), info.title.clone(), machine.status(info)))
                    .collect();
                let open_error = machine.open_error.clone();
                let (offer, blocked_reason) = state.host_offer_for(machine);
                let host = HostPart {
                    offer,
                    blocked_reason,
                    is_host: state.host() == Some(machine.saved.fingerprint.as_str()),
                };
                (
                    machine.saved.clone(),
                    machine.state.clone(),
                    sessions,
                    open_error,
                    host,
                    machine
                        .idle_timeout
                        .as_ref()
                        .map(|timeout| idle_timeout_row(&machine.saved.fingerprint, timeout, cx)),
                )
            })
            .collect();
        let adding = state.adding_machine();
        // While the other machine's owner confirms this computer.
        let confirming = state.confirming().map(|code| {
            status_line(
                IconName::Smartphone,
                ui::muted(),
                language::text(cx, "settings.remote.machines.confirming").replace("{}", code),
            )
        });
        // The last add's outcome, under the field.
        let outcome = state
            .add_machine_error_detail()
            .map(|error| error_notice(machine_add_error_text(cx, error)))
            .or_else(|| {
                state.added_machine().map(|added| {
                    status_line(IconName::CircleCheck, ui::success(), added.to_string())
                })
            });
        let list_error = state.machines_error().map(str::to_string);
        // This machine's sessions list under Workspaces in the sidebar,
        // where new ones start too.
        let rows: Vec<Div> = machines
            .into_iter()
            .enumerate()
            .map(
                |(ix, (saved, connection, sessions, open_error, host, idle_timeout))| {
                    v_flex()
                        .child(self.machine_row(ix, &saved, &connection, host, cx))
                        .children(idle_timeout)
                        .when(!saved.is_this_machine(), |rows| {
                            rows.children(self.new_session_row(
                                ix,
                                &saved,
                                open_error.as_deref(),
                                cx,
                            ))
                            .children(
                                sessions.iter().enumerate().map(|(n, (id, title, status))| {
                                    session_row((ix, n), &saved, id, title, status.as_ref(), cx)
                                }),
                            )
                        })
                },
            )
            .collect();
        // This computer's name there matters only when pairing.
        let pairing = matches!(
            NewMachine::parse(&self.remote.machine_add.read(cx).value()),
            Ok(NewMachine::PairingLink)
        );
        let add = v_flex()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div().flex_1().min_w_0().child(field(
                            Input::new(&self.remote.machine_add)
                                .appearance(false)
                                .small(),
                            false,
                        )),
                    )
                    .child(
                        Button::new("remote-add-machine")
                            .ghost()
                            .small()
                            .flex_none()
                            .icon(Icon::new(IconName::Plus))
                            .label(language::text(cx, "settings.remote.machines.add"))
                            .loading(adding)
                            .disabled(adding)
                            .on_click(cx.listener(|this, _, _, cx| this.add_machine(cx))),
                    ),
            )
            .when(pairing, |add| {
                add.child(
                    v_flex()
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .text_color(ui::muted())
                                .child(language::text(cx, "settings.remote.machines.device")),
                        )
                        .child(field(
                            Input::new(&self.remote.machine_device)
                                .appearance(false)
                                .small(),
                            false,
                        )),
                )
            })
            .children(confirming)
            .children(outcome);
        section
            .child(
                div()
                    .text_xs()
                    .text_color(ui::muted())
                    .child(language::text(cx, "settings.remote.machines.hint")),
            )
            .children(list_error.map(error_notice))
            .children(rows)
            .child(stacked(
                language::text(cx, "settings.remote.machines.add_title"),
                None,
                add,
            ))
    }

    /// Under a machine: New session, which opens the folder explorer on that
    /// machine, and why the last one didn't start.
    fn new_session_row(
        &self,
        ix: usize,
        saved: &remote::SavedMachine,
        open_error: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let fingerprint = saved.fingerprint.clone();
        let opening = remote::opening_session(&fingerprint, cx);
        let row = h_flex().pl_4().child(
            Button::new(("remote-new-session", ix))
                .ghost()
                .xsmall()
                .icon(Icon::new(IconName::Plus))
                .label(language::text(cx, "settings.remote.machines.new_session"))
                .loading(opening)
                .disabled(opening)
                .tooltip(language::text(
                    cx,
                    "settings.remote.machines.new_session_tip",
                ))
                .on_click(cx.listener(move |_, _, window, cx| {
                    window.dispatch_action(Box::new(remote::BrowseMachine(fingerprint.clone())), cx)
                })),
        );
        Some(
            v_flex()
                .py_0p5()
                .child(row)
                .children(open_error.map(|why| div().pl_4().child(error_notice(why.to_string())))),
        )
    }

    /// One machine: its name (or the field renaming it), where it is, how
    /// its connection stands and whether it is the host, then Make host,
    /// Rename and Remove, which never yield. A Windows machine says why it
    /// can't be the host instead.
    fn machine_row(
        &self,
        ix: usize,
        saved: &remote::SavedMachine,
        connection: &remote::MachineState,
        host: HostPart,
        cx: &mut Context<Self>,
    ) -> Div {
        let fingerprint = saved.fingerprint.clone();
        let renaming = self.remote.renaming.as_deref() == Some(fingerprint.as_str());
        let (label, color, reason) = match connection {
            remote::MachineState::Connecting => {
                ("settings.remote.machines.connecting", ui::muted(), None)
            }
            remote::MachineState::Connected => {
                ("settings.remote.machines.connected", ui::success(), None)
            }
            remote::MachineState::Unreachable(why) => (
                "settings.remote.machines.unreachable",
                ui::warning(),
                Some(why),
            ),
            remote::MachineState::Refused(why) => {
                ("settings.remote.machines.refused", ui::danger(), Some(why))
            }
        };
        let label = language::text(cx, label);
        let connected = matches!(connection, remote::MachineState::Connected);
        let (make_host, windows) = host.row_elements(ix, &fingerprint, connected, cx);
        let name: AnyElement = if renaming {
            v_flex()
                .gap_1()
                .child(
                    ui::field().w_full().h(rems(30. / 16.)).child(
                        Input::new(&self.remote.machine_name)
                            .appearance(false)
                            .small(),
                    ),
                )
                .children(
                    self.remote
                        .name_refused
                        .map(|reason| error_notice(validation_text(cx, reason))),
                )
                .into_any_element()
        } else {
            div()
                .truncate()
                .text_sm()
                .text_color(ui::fg())
                .child(remote_machine_display_name(saved, || {
                    language::text(cx, "settings.remote.this_machine")
                }))
                .into_any_element()
        };
        let rename = {
            let (fingerprint, current) = (fingerprint.clone(), saved.name.clone());
            cx.listener(move |this, _, window, cx| {
                this.remote.renaming = Some(fingerprint.clone());
                this.remote.name_refused = None;
                this.remote.machine_name.update(cx, |state, cx| {
                    state.set_value(current.clone(), window, cx);
                    state.focus(window, cx);
                });
                cx.notify();
            })
        };
        h_flex()
            .py_1()
            .gap_2()
            .items_start()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(name)
                    .child(div().truncate().text_xs().text_color(ui::faint()).child(
                        if saved.is_this_machine() {
                            language::text(cx, "settings.remote.machines.this_machine_server")
                        } else {
                            saved.address()
                        },
                    ))
                    .children(reason.map(|why| {
                        if matches!(connection, remote::MachineState::Refused(_)) {
                            error_notice(why.clone())
                        } else {
                            remote_notice(IconName::TriangleAlert, ui::warning(), why.clone())
                        }
                    }))
                    .children(windows),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap_1()
                    .when(host.is_host, |row| {
                        row.child(ui::chip(
                            language::text(cx, "settings.remote.machines.host_chip"),
                            ui::accent(),
                        ))
                    })
                    .child(ui::chip(label, color))
                    .children(make_host)
                    // This machine is always there, under its own name.
                    .when(!saved.is_this_machine(), |row| {
                        row.child(
                            Button::new(("remote-rename-machine", ix))
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::Pencil))
                                .tooltip(language::text(cx, "settings.remote.machines.rename"))
                                .on_click(rename),
                        )
                        .child(
                            Button::new(("remote-remove-machine", ix))
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::Trash))
                                .tooltip(language::text(
                                    cx,
                                    if saved.is_server() {
                                        "settings.remote.machines.remove_server_tip"
                                    } else {
                                        "settings.remote.machines.remove_tip"
                                    },
                                ))
                                .on_click(move |_, _, cx| remote::remove_machine(&fingerprint, cx)),
                        )
                    }),
            )
    }
}

fn remote_machine_display_name(
    saved: &remote::SavedMachine,
    localized: impl FnOnce() -> String,
) -> String {
    if saved.is_this_machine() && saved.name == remote::SavedMachine::this_machine().name {
        localized()
    } else {
        saved.name.clone()
    }
}

/// A saved machine, how its connection stands, its sessions, why the last
/// one it was asked to start didn't, and its part as the host.
type Listed = (
    remote::SavedMachine,
    remote::MachineState,
    Vec<(
        String,
        String,
        Option<gentle_core::remote_machines::SessionStatus>,
    )>,
    Option<String>,
    HostPart,
    Option<Div>,
);

const IDLE_TIMEOUT_CHOICES: [u64; 6] = [0, 300, 900, 1800, 3600, 7200];

fn idle_timeout_label(seconds: u64, cx: &App) -> String {
    match seconds {
        0 => language::text(cx, "settings.remote.idle_timeout.off"),
        300 | 900 | 1800 | 3600 => language::text(cx, "settings.remote.idle_timeout.minutes")
            .replace("{}", &(seconds / 60).to_string()),
        7200 => language::text(cx, "settings.remote.idle_timeout.two_hours"),
        1 => language::text(cx, "settings.remote.idle_timeout.one_second"),
        _ => language::text(cx, "settings.remote.idle_timeout.seconds")
            .replace("{}", &seconds.to_string()),
    }
}

fn idle_timeout_row(fingerprint: &str, timeout: &remote::IdleTimeout, cx: &App) -> Div {
    let id = format!("idle-timeout:{fingerprint}");
    let selected = timeout.seconds;
    let label = match selected {
        Some(seconds) => idle_timeout_label(seconds, cx),
        None if timeout.error.is_some() => {
            language::text(cx, "settings.remote.idle_timeout.unavailable")
        }
        None => language::text(cx, "settings.remote.idle_timeout.reading"),
    };
    let shown = format!("{id}:{label}");
    let picker = ActionButton::new(SharedString::from(id.clone()))
        .ghost()
        .small()
        .dropdown_caret(true)
        .label(label);
    let picker = if selected.is_none() || timeout.reading_or_saving() {
        picker.disabled(true).into_any_element()
    } else {
        let fingerprint = fingerprint.to_string();
        picker
            .dropdown_menu(move |menu, _, cx| {
                IDLE_TIMEOUT_CHOICES
                    .into_iter()
                    .fold(menu, |menu, seconds| {
                        let fingerprint = fingerprint.clone();
                        let label = idle_timeout_label(seconds, cx);
                        menu.item(
                            PopupMenuItem::element(move |_, _| {
                                div()
                                    .debug_selector(|| format!("idle-timeout-choice:{seconds}"))
                                    .child(label.clone())
                            })
                            .checked(selected == Some(seconds))
                            .on_click(move |_, _, cx| {
                                remote::set_idle_timeout(&fingerprint, seconds, cx)
                            }),
                        )
                    })
            })
            .into_any_element()
    };
    v_flex()
        .debug_selector(|| id.clone())
        .child(setting(
            language::text(cx, "settings.remote.idle_timeout.title"),
            Some(language::text(cx, "settings.remote.idle_timeout.hint").into()),
            div().debug_selector(|| shown.clone()).child(picker),
        ))
        .children(timeout.error.as_ref().map(|error| {
            let refused = format!("{id}:error:{error}");
            error_notice(error.clone()).debug_selector(|| refused.clone())
        }))
}

/// A machine's part as the host: whether its row offers Make host, and
/// whether it is the host.
#[derive(Clone, Copy)]
struct HostPart {
    offer: HostOffer,
    blocked_reason: Option<&'static str>,
    is_host: bool,
}

impl HostPart {
    fn row_elements(
        self,
        ix: usize,
        fingerprint: &str,
        connected: bool,
        cx: &App,
    ) -> (Option<gpui_kit::AnyElement>, Option<Div>) {
        let make_host = (self.offer == HostOffer::Offered && !self.is_host)
            .then(|| {
                let fingerprint = fingerprint.to_owned();
                Button::new(("remote-make-host", ix))
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::Crown))
                    .label(language::text(cx, "settings.remote.machines.make_host"))
                    .tooltip(language::text(cx, "settings.remote.machines.make_host_tip"))
                    .disabled(!connected)
                    .on_click(move |_, window, cx| {
                        if let Err(why) = remote::make_host(&fingerprint, cx) {
                            window.push_notification(Notification::warning(why), cx);
                        }
                    })
            })
            .map(|button| {
                div()
                    .debug_selector(|| "remote-make-host".to_owned())
                    .child(button)
                    .into_any_element()
            });
        let windows = (self.offer == HostOffer::Windows).then(|| {
            let text = if self.blocked_reason
                == Some("settings.remote.machines.windows_host_confirmation_pending")
            {
                language::text(
                    cx,
                    "settings.remote.machines.windows_host_confirmation_pending",
                )
            } else if self.is_host {
                language::text(cx, "settings.remote.machines.windows_host_active")
            } else if let Some(reason) = self.blocked_reason {
                language::text(cx, reason)
            } else {
                language::text(cx, "settings.remote.machines.host_windows")
            };
            v_flex()
                .min_w_0()
                .child(
                    div()
                        .debug_selector(|| format!("remote-host-guidance:{text}"))
                        .text_xs()
                        .text_color(ui::muted())
                        .child(text),
                )
                .when(
                    self.blocked_reason
                        == Some("settings.remote.machines.windows_host_confirmation_pending"),
                    |row| {
                        row.child(
                            h_flex().flex_wrap().child(
                                Button::new(("remote-retry-first-host", ix))
                                    .debug_selector(|| "remote-retry-first-host".into())
                                    .ghost()
                                    .xsmall()
                                    .disabled(!connected)
                                    .label(language::text(
                                        cx,
                                        "settings.remote.machines.windows_host_retry",
                                    ))
                                    .on_click(|_, _, cx| remote::retry_first_host(cx)),
                            ),
                        )
                    },
                )
        });
        (make_host, windows)
    }
}

#[cfg(test)]
mod host_offer_tests;
#[cfg(test)]
mod host_validation_tests;
#[cfg(test)]
mod idle_timeout_notice_tests;

/// One of a machine's sessions: its title, what it does, and Open, which
/// never yields; it opens as a tab of the shown workspace.
fn session_row(
    ix: (usize, usize),
    machine: &remote::SavedMachine,
    id: &str,
    title: &str,
    status: Option<&gentle_core::remote_machines::SessionStatus>,
    cx: &App,
) -> Div {
    let at = remote::SessionRef {
        machine: machine.fingerprint.clone(),
        machine_name: machine.name.clone(),
        session: id.to_string(),
        title: title.to_string(),
    };
    h_flex()
        .pl_4()
        .py_0p5()
        .gap_2()
        .child(
            Icon::new(IconName::MessageSquare)
                .xsmall()
                .text_color(ui::muted()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_xs()
                .text_color(ui::fg())
                .child(title.to_string()),
        )
        .children(status.map(|status| {
            let detail: SharedString = status.detail.clone().into();
            div()
                .id(SharedString::from(format!(
                    "remote-session-status-{}-{}",
                    ix.0, ix.1
                )))
                .flex_none()
                .text_xs()
                .text_color(remote::status_color(status.tone))
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(detail.clone()).build(window, cx)
                })
                .child(status.short.clone())
        }))
        .child(
            Button::new(SharedString::from(format!(
                "remote-open-session-{}-{}",
                ix.0, ix.1
            )))
            .ghost()
            .xsmall()
            .flex_none()
            .icon(Icon::new(IconName::ExternalLink))
            .label(language::text(cx, "settings.remote.machines.open"))
            .tooltip(language::text(cx, "settings.remote.machines.open_tip"))
            .on_click(move |_, window, cx| {
                window.dispatch_action(Box::new(remote::OpenSession(at.clone())), cx)
            }),
        )
}

/// A device asking to pair: its name, the code it shows, and Confirm or
/// Deny, which never yield.
fn pairing_request(request: &pi_rpc::remote::PairingRequest, cx: &App) -> Div {
    let (confirm, deny) = (request.key.clone(), request.key.clone());
    v_flex()
        .mt_3()
        .p_3()
        .gap_2()
        .rounded_lg()
        .bg(ui::well())
        .child(
            div().text_sm().text_color(ui::fg()).child(
                language::text(cx, "settings.remote.pair.asks").replace("{}", &request.name),
            ),
        )
        .child(
            div()
                .font_family(ui::mono())
                .text_size(ui::code_rems(20.))
                .text_color(ui::fg())
                .child(request.code.clone()),
        )
        .child(
            div()
                .text_xs()
                .text_color(ui::muted())
                .child(language::text(cx, "settings.remote.pair.confirm_hint")),
        )
        .child(
            h_flex()
                .gap_2()
                .child(
                    Button::new("remote-confirm-device")
                        .primary()
                        .small()
                        .icon(Icon::new(IconName::Check))
                        .label(language::text(cx, "settings.remote.pair.confirm"))
                        .on_click(move |_, _, cx| remote::decide(&confirm, true, cx)),
                )
                .child(
                    Button::new("remote-deny-device")
                        .ghost()
                        .small()
                        .icon(Icon::new(IconName::X))
                        .label(language::text(cx, "settings.remote.pair.deny"))
                        .on_click(move |_, _, cx| remote::decide(&deny, false, cx)),
                ),
        )
}

/// A Remote-only tinted notice; Settings' shared notes remain unchanged.
fn remote_notice(icon: IconName, color: Hsla, text: impl Into<SharedString>) -> Div {
    let text = text.into();
    notice_contents(icon, color, text, ui::muted())
        .w_full()
        .px_3()
        .py_2()
        .rounded_lg()
        .bg(color.opacity(0.08))
}

fn error_notice(text: impl Into<SharedString>) -> Div {
    remote_notice(IconName::CircleX, ui::danger(), text)
        .debug_selector(|| "remote-error-notice".into())
}

/// Center the icon in the first text line, not in the full wrapped block.
fn notice_contents(icon: IconName, color: Hsla, text: SharedString, text_color: Hsla) -> Div {
    let detail = format!("remote-error-detail:{text}");
    h_flex()
        .gap_2()
        .items_start()
        .text_xs()
        .child(
            div().flex_none().h(rems(1.)).flex().items_center().child(
                div()
                    .debug_selector(|| "remote-notice-icon".into())
                    .child(Icon::new(icon).xsmall().text_color(color)),
            ),
        )
        .child(
            div()
                .debug_selector(|| "remote-notice-text".into())
                .flex_1()
                .min_w_0()
                .text_xs()
                .line_height(rems(1.))
                .text_color(text_color)
                .child(
                    div()
                        .text_xs()
                        .line_height(rems(1.))
                        .debug_selector(|| detail.clone())
                        .child(text),
                ),
        )
}

/// A status line under a control: an icon and wrapping text in `color`.
fn status_line(icon: IconName, color: Hsla, text: String) -> Div {
    notice_contents(icon, color, text.into(), color).pt_2()
}

#[cfg(test)]
mod notice_alignment_tests;
#[cfg(test)]
mod phone_access_tests;

#[cfg(test)]
mod previews_tests {
    use super::{
        PreviewsError, PreviewsRoute, PreviewsStanding, RouteChecks, diagnose_gateway,
        previews_error_key, previews_publishing, previews_standing, previews_target, published_url,
    };
    use gentle_core::phone_serve::ServeError;
    use pi_rpc::remote::phone_serve::{GatewayRoute, ProbeError};
    use serde_json::{Value, json};

    const NODE: &str = r#"{"BackendState":"Running","Self":{"DNSName":"studio.example.ts.net."}}"#;
    const PHONE: &str = "http://127.0.0.1:47472/prefix";

    /// The phone's route on 443 and the gateway's on 8444, as the two
    /// `tailscale serve --bg` commands leave them.
    fn both() -> Value {
        json!({
            "TCP": {"443": {"HTTPS": true}, "8444": {"HTTPS": true}},
            "Web": {
                "studio.example.ts.net:443": {"Handlers": {"/": {"Proxy": PHONE}}},
                "studio.example.ts.net:8444":
                    {"Handlers": {"/": {"Proxy": "http://127.0.0.1:47473"}}}
            }
        })
    }

    /// The same status JSONs the server's `api/previews` and `phone-url`
    /// are pinned on (`crates/server/src/previews.rs`,
    /// `the_server_reads_the_gateway_route_as_the_desktop_does`), with the
    /// same URL: where the server says previews open, this check verifies
    /// a route, and where it says none, this one says why.
    #[test]
    fn the_desktop_check_reads_the_gateway_route_as_the_server_does() {
        let mut funnel = both();
        funnel["AllowFunnel"] = json!({"studio.example.ts.net:8444": true});
        let mut extra = both();
        extra["Web"]["studio.example.ts.net:8444"]["Handlers"]["/x"] =
            json!({"Proxy": "http://127.0.0.1:1"});
        let mut plain = both();
        plain["TCP"]["8444"] = json!({"HTTP": true});
        let foreground = json!({"Foreground": {"abc": both()}});
        let renamed = json!({"TCP": {"8444": {"HTTPS": true}}, "Web": {"old.example.ts.net:8444":
            {"Handlers": {"/": {"Proxy": "http://127.0.0.1:47473"}}}}});
        // Phone access's port, whose command would replace it there.
        let on_443 = json!({"TCP": {"443": {"HTTPS": true}}, "Web": {"studio.example.ts.net:443":
            {"Handlers": {"/": {"Proxy": "http://localhost:47473/"}}}}});
        for (status, expected) in [
            (both(), Ok("https://studio.example.ts.net:8444")),
            (on_443, Err(ServeError::NoRoute)),
            (funnel, Err(ServeError::Unsafe)),
            (extra, Err(ServeError::Unsafe)),
            (plain, Err(ServeError::Unsafe)),
            (foreground, Err(ServeError::Unsafe)),
            (renamed, Err(ServeError::NoRoute)),
        ] {
            let read = diagnose_gateway(&status.to_string(), 47473, NODE);
            let said = published_url(&read.map_err(ProbeError::Verification));
            let expected = expected.map(str::to_string);
            assert_eq!(said, expected.map_err(ProbeError::Verification), "{status}");
            // The server's own reading of it, on the same name.
            let route =
                pi_rpc::remote::phone_serve::gateway_route(&status, 47473, "studio.example.ts.net");
            assert_eq!(said.ok(), route.url(), "{status}");
        }
    }

    #[test]
    fn the_gateway_check_needs_tailscale_connected_and_a_readable_configuration() {
        let status = both().to_string();
        assert_eq!(
            diagnose_gateway(&status, 47473, r#"{"BackendState":"NeedsLogin"}"#),
            Err(ServeError::Unavailable)
        );
        assert_eq!(
            diagnose_gateway(&status, 47473, "{}"),
            Err(ServeError::Unsafe)
        );
        assert_eq!(
            diagnose_gateway("not json", 47473, NODE),
            Err(ServeError::Unsafe)
        );
        assert_eq!(
            diagnose_gateway("{}", 47473, NODE),
            Ok(GatewayRoute::Missing { https: 8444 })
        );
        // Connected with no name to publish on: none is published, and the
        // port still comes from the configuration, as the server's does.
        let nameless = r#"{"BackendState":"Running","Self":{"DNSName":""}}"#;
        assert_eq!(
            diagnose_gateway(&status, 47473, nameless),
            Ok(GatewayRoute::Missing { https: 8445 })
        );
        assert_eq!(
            diagnose_gateway("not json", 47473, nameless),
            Err(ServeError::Unsafe)
        );
    }

    #[test]
    fn the_phone_route_is_verified_beside_the_gateway_route() {
        use gentle_core::phone_serve::diagnose_current_https_url;
        use pi_rpc::remote::phone_serve::without_gateway_routes;
        let status = both().to_string();
        // Two routes on this node: the phone's alone can't be told apart.
        assert_eq!(
            diagnose_current_https_url(&status, PHONE, NODE),
            Err(ServeError::Unsafe)
        );
        let phone = without_gateway_routes(&status, 47473);
        assert_eq!(
            diagnose_current_https_url(&phone, PHONE, NODE),
            Ok("https://studio.example.ts.net/".into())
        );
        // Only a route that is the gateway's alone is left out.
        let mut extra = both();
        extra["Web"]["studio.example.ts.net:8444"]["Handlers"]["/x"] =
            json!({"Proxy": "http://127.0.0.1:1"});
        let extra = extra.to_string();
        assert_eq!(
            diagnose_current_https_url(&without_gateway_routes(&extra, 47473), PHONE, NODE),
            Err(ServeError::Unsafe)
        );
        assert_eq!(
            diagnose_current_https_url(&without_gateway_routes(&status, 47474), PHONE, NODE),
            Err(ServeError::Unsafe)
        );
    }

    #[test]
    fn previews_failures_say_what_to_do_and_share_the_phone_texts_for_tailscale() {
        let route = |error| previews_error_key(&PreviewsError::Route(error));
        assert_eq!(
            route(ProbeError::Verification(ServeError::NoRoute)),
            "settings.remote.web.previews.no_route"
        );
        assert_eq!(
            previews_error_key(&PreviewsError::Unreachable),
            "settings.remote.web.previews.unreachable"
        );
        assert_eq!(
            route(ProbeError::Verification(ServeError::Unavailable)),
            "settings.remote.web.tailscale_unavailable"
        );
        assert_eq!(
            route(ProbeError::Unavailable),
            "settings.remote.web.probe_failed"
        );
        assert_eq!(
            route(ProbeError::Changed),
            "settings.remote.web.unsafe_config"
        );
    }

    #[test]
    fn previews_say_why_they_dont_serve_and_never_wait_on_a_gateway_that_is_off() {
        use pi_rpc::remote::relay::GatewayStatus;
        let gateway = |on, error: Option<&str>| GatewayStatus {
            port: 47473,
            on,
            error: error.map(str::to_string),
        };
        // Off with no error: phone access doesn't serve, so neither does the
        // gateway; said plainly, never a "starting" spinner that never ends.
        assert_eq!(
            previews_standing(Some(&gateway(false, None))).note_key(),
            Some("settings.remote.web.previews.phone_off")
        );
        assert_eq!(
            previews_standing(None).note_key(),
            Some("settings.remote.web.previews.old_server")
        );
        let serving = gateway(true, None);
        assert_eq!(
            previews_standing(Some(&serving)),
            PreviewsStanding::Serving(47473)
        );
        assert_eq!(previews_standing(Some(&serving)).note_key(), None);
        let failed = gateway(false, Some("port 47473 is taken"));
        assert_eq!(
            previews_standing(Some(&failed)),
            PreviewsStanding::Failed("port 47473 is taken")
        );
        assert_eq!(previews_standing(Some(&failed)).note_key(), None);
    }

    #[gpui::test]
    fn the_previews_note_while_phone_access_is_off_reads_in_each_language(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            for (language, expected) in [
                (
                    "en",
                    "The preview gateway runs only while phone access serves, and phone access \
                     isn’t serving yet. It starts as soon as phone access does.",
                ),
                (
                    "es",
                    "La pasarela de vistas previas solo funciona mientras el acceso desde el \
                     teléfono está activo, y todavía no lo está. Se inicia en cuanto lo esté.",
                ),
            ] {
                crate::shared::language::use_for_test(language, cx);
                assert_eq!(
                    crate::shared::language::text(cx, "settings.remote.web.previews.phone_off"),
                    expected
                );
            }
        });
    }

    /// The command is on the port Serve has it on, else on one nothing uses
    /// there, never phone access's; an unsafe route and what can't be read
    /// give none, but why and how to go on.
    #[gpui::test]
    fn the_previews_command_follows_the_serve_configuration(cx: &mut gpui_kit::TestAppContext) {
        use crate::shared::language::use_for_test;
        let published = |https: u16| {
            Ok(format!(
                "tailscale serve --bg --https={https} http://127.0.0.1:47473"
            ))
        };
        let read = |status: &Value| {
            let route = diagnose_gateway(&status.to_string(), 47473, NODE);
            route.map_err(ProbeError::Verification)
        };
        // Something else on 8444, then on 8445 too.
        let mut taken = both();
        taken["Web"]["studio.example.ts.net:8444"]["Handlers"]["/"]["Proxy"] =
            json!("http://127.0.0.1:3000");
        let mut both_taken = taken.clone();
        both_taken["TCP"]["8445"] = json!({"TCPForward": "127.0.0.1:22"});
        let on_443 = json!({"TCP": {"443": {"HTTPS": true}}, "Web": {"studio.example.ts.net:443":
            {"Handlers": {"/": {"Proxy": "http://127.0.0.1:47473"}}}}});
        let mut shared = both();
        shared["Web"]["studio.example.ts.net:8444"]["Handlers"]["/api"] =
            json!({"Proxy": "http://127.0.0.1:3000"});
        cx.update(|cx| {
            for (status, https) in [
                (json!({}), 8444),
                (both(), 8444),
                (taken, 8445),
                (both_taken, 8446),
                (on_443, 8444),
            ] {
                let said = previews_publishing(&read(&status), 47473, cx);
                assert_eq!(said, published(https), "{status}");
            }
            use_for_test("en", cx);
            let why = |route: &PreviewsRoute, cx: &gpui_kit::App| {
                previews_publishing(route, 47473, cx).unwrap_err()
            };
            assert!(why(&read(&shared), cx).starts_with("Tailscale Serve reaches the preview"));
            let unread = "The command that publishes previews shows here once Serve’s \
                          configuration can be read, since it could replace what a port already \
                          serves.";
            for (error, reason) in [
                (
                    ProbeError::Unavailable,
                    "Could not check Tailscale Serve. Check that Tailscale is available, then \
                     try again.",
                ),
                (
                    ProbeError::Verification(ServeError::Unavailable),
                    "Tailscale is not connected. Connect Tailscale on this computer, then check \
                     again.",
                ),
                (
                    ProbeError::Verification(ServeError::Unsafe),
                    "Could not verify this Serve configuration as a private route. Review the \
                     configuration and check again.",
                ),
            ] {
                assert_eq!(why(&Err(error), cx), format!("{reason} {unread}"));
            }
            use_for_test("es", cx);
            assert_eq!(
                why(&Err(ProbeError::Unavailable), cx),
                "No se pudo comprobar Tailscale Serve. Comprueba que Tailscale esté disponible y \
                 vuelve a intentarlo. El comando que publica las vistas previas aparece aquí \
                 cuando se puede leer la configuración de Serve, porque podría reemplazar lo que \
                 ya se sirve en un puerto."
            );
        });
    }

    /// The health check takes only the route's own answer: one it is
    /// redirected to would be another server's.
    #[test]
    fn the_gateway_s_health_is_its_own_answer_not_a_redirect_s() {
        use std::io::{Read as _, Write as _};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for mut socket in listener.incoming().flatten() {
                let mut head = [0u8; 2048];
                let read = socket.read(&mut head).unwrap_or(0);
                let answer = if head[..read].starts_with(b"GET /__gentle/health ") {
                    "HTTP/1.1 200 OK\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}"
                } else {
                    "HTTP/1.1 302 Found\r\nLocation: /__gentle/health\r\nContent-Length: 0\r\n\
                     Connection: close\r\n\r\n"
                };
                let _ = socket.write_all(answer.as_bytes());
            }
        });
        assert!(super::gateway_answers(&url));
        assert!(!super::gateway_answers(&format!("{url}/moved")));
    }

    #[test]
    fn a_previews_check_of_another_gateway_port_is_dropped() {
        let mut checks = RouteChecks::<PreviewsError>::default();
        let target = previews_target(47473);
        let generation = checks.start(target.clone());
        assert!(!checks.complete(&target, generation + 1, Err(PreviewsError::Unreachable)));
        assert!(checks.invalidate_unless(Some(&previews_target(47474))));
        assert!(!checks.complete(&target, generation, Ok("https://box.ts.net:8444".into())));
        let generation = checks.start(target.clone());
        assert!(checks.complete(&target, generation, Ok("https://box.ts.net:8444".into())));
        assert_eq!(
            checks.copy_url(&target, generation),
            Some("https://box.ts.net:8444")
        );
    }
}

/// Apart: [`settings_capture_window`](crate::features::workspace) is Unix's.
#[cfg(all(test, unix))]
mod previews_capture_tests {
    use super::PreviewsRoute;
    use pi_rpc::remote::phone_serve::{GatewayRoute, ProbeError};
    use serde_json::json;

    /// How often [`fake_route`] was read, and what it says.
    static READS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    static SAYS: std::sync::Mutex<Option<PreviewsRoute>> = std::sync::Mutex::new(None);

    fn fake_route(port: u16) -> PreviewsRoute {
        assert_eq!(port, 47473);
        READS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        SAYS.lock().unwrap().clone().expect("a route to say")
    }

    /// Remote access shown while the gateway serves reads Serve's
    /// configuration once, in the background, and shows the command on the
    /// port it gives; drawing again reads nothing more. A check reads it
    /// again and its command follows; an unsafe route, or one that can't be
    /// read, shows why and no command. With the gateway off nothing is read.
    #[gpui::test]
    fn the_previews_command_is_read_once_shown_and_again_by_a_check(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use crate::features::remote;
        use crate::features::workspace::{isolate_test_homes, settings_capture_window};
        use gpui_kit::{px, size};
        use std::sync::atomic::Ordering::SeqCst;
        if isolate_test_homes(
            "features::settings::remote::previews_capture_tests::the_previews_command_is_read_once_shown_and_again_by_a_check",
        ) {
            return;
        }
        fn draw(cx: &mut gpui_kit::VisualTestContext) {
            for _ in 0..3 {
                cx.run_until_parked();
                cx.update(|window, cx| {
                    let _ = window.draw(cx);
                });
            }
        }
        let hosting = |on: bool| {
            json!({"type": "hosting", "web": {"on": true, "port": 47472, "error": null,
                "prefix": "p", "gateway": {"port": 47473, "on": on, "error": null}}})
        };
        let say = |route: PreviewsRoute| *SAYS.lock().unwrap() = Some(route);
        const ON_8445: &str =
            "remote-previews-command:tailscale serve --bg --https=8445 http://127.0.0.1:47473";
        const ON_8444: &str =
            "remote-previews-command:tailscale serve --bg --https=8444 http://127.0.0.1:47473";
        const UNREAD: &str = "remote-error-detail:Could not check Tailscale Serve. Check that \
             Tailscale is available, then try again. The command that publishes previews shows \
             here once Serve’s configuration can be read, since it could replace what a port \
             already serves.";

        let (settings, mut cx) = settings_capture_window(cx);
        cx.simulate_resize(size(px(1200.), px(900.)));
        cx.update(|_, cx| {
            remote::load(None, None, false, cx);
            remote::host_here(cx);
            assert!(remote::heard_from_this_machine(&hosting(false), cx));
            settings.update(cx, |this, cx| {
                this.remote.read_previews_route = fake_route;
                this.show_remote_access(cx);
            });
        });
        draw(&mut cx);
        assert_eq!(READS.load(SeqCst), 0, "the gateway doesn't serve");
        assert!(cx.debug_bounds("remote-previews-note").is_some());

        say(Ok(GatewayRoute::Missing { https: 8445 }));
        cx.update(|_, cx| remote::heard_from_this_machine(&hosting(true), cx));
        draw(&mut cx);
        assert!(cx.debug_bounds(ON_8445).is_some(), "the free port");
        assert!(cx.debug_bounds("remote-error-notice").is_none());
        assert_eq!(READS.load(SeqCst), 1);
        cx.update(|_, cx| remote::heard_from_this_machine(&hosting(true), cx));
        settings.update(&mut cx, |_, cx| cx.notify());
        draw(&mut cx);
        assert_eq!(READS.load(SeqCst), 1, "read once, however often drawn");

        let check = |cx: &mut gpui_kit::VisualTestContext| {
            settings.update(cx, |this, cx| this.check_previews_connection(cx));
            draw(cx);
        };
        say(Ok(GatewayRoute::Unsafe));
        check(&mut cx);
        assert_eq!(READS.load(SeqCst), 2, "a check reads it, once");
        for command in [ON_8444, ON_8445, "remote-copy-previews-command"] {
            assert!(cx.debug_bounds(command).is_none(), "{command}");
        }
        assert!(cx.debug_bounds("remote-error-notice").is_some());

        say(Err(ProbeError::Unavailable));
        check(&mut cx);
        for command in [ON_8444, ON_8445, "remote-copy-previews-command"] {
            assert!(cx.debug_bounds(command).is_none(), "{command}");
        }
        assert!(cx.debug_bounds(UNREAD).is_some());

        // Its gateway gone and back: read again.
        say(Ok(GatewayRoute::Missing { https: 8444 }));
        cx.update(|_, cx| remote::heard_from_this_machine(&hosting(false), cx));
        draw(&mut cx);
        cx.update(|_, cx| remote::heard_from_this_machine(&hosting(true), cx));
        draw(&mut cx);
        assert_eq!(READS.load(SeqCst), 4);
        assert!(cx.debug_bounds(ON_8444).is_some());
        assert!(cx.debug_bounds("remote-error-notice").is_none());
    }
}
