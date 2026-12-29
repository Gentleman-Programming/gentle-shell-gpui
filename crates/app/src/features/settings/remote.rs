//! Remote access: the machines this computer reaches, added from one field
//! (a pairing link, or a server's SSH or tailnet address); then sharing
//! this machine: as a host (on or off, where it listens and the address
//! other machines reach it by), its pairing code, the device asking to pair
//! and its paired devices, and whether it is reachable from the tailnet,
//! with its tailnet address as a QR, and while it is the host, Phone
//! access with the `tailscale serve` command, sharing links with those that
//! publish the addresses they open at, and Notifications (the Web Push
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
use pi_rpc::remote::phone_serve::{
    GatewaySetup, ProbeError, gateway_routes, probe_diagnosed, serve_publishes_gateway,
};
use pi_rpc::remote::proxy::WebProxy;
use pi_rpc::remote::relay::{NotifyChannel, NtfySetting, WebStatus};

use super::SettingsView;
use super::layout::{control, field, section, section_described, setting, stacked, switch};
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

/// The last check of a route to `target`, which finds a `T` (its URL) or
/// fails with `E`: phone access's link ([`PhoneChecks`]), or where Serve
/// publishes links and whether they are reached there ([`LinksSetup`]).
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
    Some(remote::web_serve_target(web))
}

/// The serving status' key: behind the owner's own proxy while the server
/// serves with an identity header, else the tailscale serve wording.
fn web_serving_key(web: &WebStatus) -> &'static str {
    if web.proxy.identity_header.is_some() {
        "settings.remote.web.serving_proxy"
    } else {
        "settings.remote.web.serving"
    }
}

/// The switch's hint key: the owner's own proxy while the server serves
/// with an identity header, else the tailscale serve wording — and that
/// one while the server has said nothing yet.
fn web_switch_hint_key(web: Option<&WebStatus>) -> &'static str {
    if web.is_some_and(|web| web.proxy.identity_header.is_some()) {
        "settings.remote.web.switch_hint_proxy"
    } else {
        "settings.remote.web.switch_hint"
    }
}

/// The status under the Phone access switch: why the last change didn't
/// take — `web`'s error, on or off, so a save the server couldn't write is
/// told even while Phone access is off; while the switch is on and the
/// previous listener still serves (`prefix` is set only while one runs, so
/// that is a save that failed while the old configuration keeps serving),
/// the notice says what remains accessible instead of claiming Phone
/// access is off — or, while it is on and has no error, that it serves.
fn web_status(web: &WebStatus, cx: &App) -> Option<Div> {
    match &web.error {
        Some(error) if web.on && !web.prefix.is_empty() => Some(error_notice(
            language::text(cx, "settings.remote.web.still_serving").replace("{}", error),
        )),
        Some(error) => Some(error_notice(
            language::text(cx, "settings.remote.web.not_serving").replace("{}", error),
        )),
        None => web.on.then(|| {
            status_line(
                IconName::CircleCheck,
                ui::success(),
                language::text(cx, web_serving_key(web)),
            )
        }),
    }
}

/// The status under the switch for sharing links: that it needs Phone access
/// while that is off, why links don't open although they are shared, or that
/// they do. None from a server without it.
fn links_status(web: &WebStatus, cx: &App) -> Option<Div> {
    let links = web.gateway.as_ref()?;
    if !web.on {
        return Some(status_line(
            IconName::Info,
            ui::muted(),
            language::text(cx, "settings.remote.web.links.needs_phone"),
        ));
    }
    match &links.error {
        Some(error) => Some(error_notice(
            language::text(cx, "settings.remote.web.links.not_serving").replace("{}", error),
        )),
        None => links.on.then(|| {
            status_line(
                IconName::CircleCheck,
                ui::success(),
                language::text(cx, "settings.remote.web.links.serving"),
            )
        }),
    }
}

/// What Serve publishes of links and what is left to publish, or why that
/// couldn't be read.
type LinksSetup = Result<GatewaySetup, PhoneError>;

/// Each published URL, and how the gateway answered there.
type LinksAnswers = Vec<(String, Result<(), Unreached>)>;

/// Why a published address doesn't reach the gateway.
#[derive(Debug, Clone, PartialEq)]
enum Unreached {
    /// Nothing answered there: what failed.
    NoAnswer(String),
    /// Something did, but not as the gateway: its status, and why if it said.
    Answered(String),
}

/// How long a published address may take to answer: the first time,
/// Tailscale gets its certificate meanwhile.
const LINKS_CHECK_DEADLINE: std::time::Duration = std::time::Duration::from_secs(15);

/// How `status` (`tailscale serve status --json`) publishes the gateway's
/// `listeners` on the node `node_status` says this is, by the server's own
/// rule ([`gateway_routes`]).
fn links_setup(
    status: &str,
    listeners: &[u16],
    node_status: &str,
) -> Result<GatewaySetup, ServeError> {
    let host = gentle_core::phone_serve::node_name(node_status)?;
    let status: serde_json::Value = serde_json::from_str(status).map_err(|_| ServeError::Unsafe)?;
    let routes = gateway_routes(&status, listeners, &host);
    Ok(GatewaySetup::new(listeners, &routes))
}

/// [`links_setup`] now. Blocks (it runs `tailscale`, which only reads): call
/// from a background executor.
fn read_links_setup(listeners: &[u16]) -> LinksSetup {
    probe_diagnosed(|status, node| links_setup(status, listeners, node))
}

/// Whether the gateway answers its health check at `url`. Blocks.
fn gateway_answers(url: &str) -> Result<(), Unreached> {
    use std::io::Read as _;
    let agent: ureq::Agent = crate::shared::http::config()
        .timeout_global(Some(LINKS_CHECK_DEADLINE))
        .http_status_as_error(false)
        // The tailnet isn't reached through a proxy, nor does the gateway
        // redirect: another server's answer would be taken for its own.
        .proxy(None)
        .max_redirects(0)
        .build()
        .into();
    let mut answer = agent
        .get(format!("{url}/__gentle/health"))
        .call()
        .map_err(|error| Unreached::NoAnswer(error.to_string()))?;
    let status = answer.status().as_u16();
    let mut body = String::new();
    // Text or not: what can't be read is no answer of the gateway's.
    let _ = answer
        .body_mut()
        .as_reader()
        .take(4096)
        .read_to_string(&mut body);
    if gentle_core::phone_serve::gateway_health_ok(status, &body) {
        return Ok(());
    }
    // The gateway says why it lets nobody in.
    let why = serde_json::from_str::<serde_json::Value>(&body)
        .ok()
        .and_then(|body| {
            Some(
                body["error"]
                    .as_str()?
                    .chars()
                    .take(200)
                    .collect::<String>(),
            )
        });
    Err(Unreached::Answered(match why {
        Some(why) => format!("{status}: {why}"),
        None => status.to_string(),
    }))
}

/// The ports links open through on this machine, the host, while they are on.
fn links_listeners(cx: &App) -> Option<(&WebStatus, &[u16])> {
    let state = remote::get(cx).filter(|state| state.host() == Some(THIS_MACHINE))?;
    let web = state.web()?;
    let gateway = web.gateway.as_ref()?;
    (gateway.on && !gateway.ports.is_empty()).then_some((web, gateway.ports.as_slice()))
}

/// Those `tailscale serve` can publish: none behind the owner's own proxy.
fn links_to_serve(cx: &App) -> Option<Vec<u16>> {
    let (web, listeners) = links_listeners(cx)?;
    serve_publishes_gateway(&web.proxy).then(|| listeners.to_vec())
}

/// What a check of links is of: the gateway on `listeners`.
fn links_target(listeners: &[u16]) -> String {
    format!("{listeners:?}")
}

/// A `tailscale serve` command, whole, with Copy: beside it, or under it when
/// there is no room.
fn links_command(index: usize, command: &str, cx: &App) -> Div {
    let command = command.to_string();
    let shown = format!("remote-links-command:{command}");
    let copied = language::text(cx, "session.view.copied");
    h_flex()
        .w_full()
        .gap_2()
        .flex_wrap()
        .child(
            div()
                .debug_selector(|| shown)
                .flex_1()
                .min_w(rems(160. / 16.))
                .p_2()
                .rounded_md()
                .bg(ui::well())
                .text_size(ui::code_rems(12.))
                .font_family(ui::mono())
                .text_color(ui::fg())
                .child(command.clone()),
        )
        .child(
            Button::new(("remote-links-copy", index))
                .debug_selector(move || format!("remote-links-copy-{index}"))
                .ghost()
                .small()
                .icon(Icon::new(IconName::Copy))
                .label(language::text(cx, "settings.remote.web.copy"))
                .on_click(move |_, window, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(command.clone()));
                    window.push_notification(Notification::success(copied.clone()), cx);
                }),
        )
}

/// How a published address stands: what its last check in `answers` found.
fn links_address(url: &str, answers: Option<&LinksAnswers>, cx: &App) -> Div {
    let answer = answers
        .and_then(|answers| answers.iter().find(|(asked, _)| asked == url))
        .map(|(_, answer)| answer);
    let text = |key| language::text(cx, key).replace("{url}", url);
    match answer {
        None => status_line(
            IconName::Globe,
            ui::muted(),
            text("settings.remote.web.links.published"),
        ),
        Some(Ok(())) => status_line(
            IconName::CircleCheck,
            ui::success(),
            text("settings.remote.web.links.reached"),
        ),
        Some(Err(Unreached::NoAnswer(why))) => {
            error_notice(text("settings.remote.web.links.no_answer").replace("{why}", why))
        }
        Some(Err(Unreached::Answered(said))) => {
            error_notice(text("settings.remote.web.links.other_answer").replace("{said}", said))
        }
    }
}

/// The addresses links open at, as `setup` has them: those published, the
/// command that is enough to start, the ones only for more pages, and what
/// can't be published. `answers` are the last check's.
fn links_addresses(setup: &GatewaySetup, answers: Option<&LinksAnswers>, cx: &App) -> Div {
    let step = |key| {
        div()
            .text_xs()
            .text_color(ui::muted())
            .child(language::text(cx, key))
    };
    let commands = setup.start.iter().chain(&setup.more);
    let mut commands = commands
        .enumerate()
        .map(|(index, command)| links_command(index, command, cx));
    let start = setup.start.as_ref().and_then(|_| commands.next());
    let more: Vec<Div> = commands.collect();
    let ports = |ports: &[u16]| {
        let ports: Vec<String> = ports.iter().map(ToString::to_string).collect();
        ports.join(", ")
    };
    v_flex()
        .gap_2()
        .children(
            setup
                .published
                .iter()
                .map(|url| links_address(url, answers, cx)),
        )
        .when(!setup.unsafe_routes.is_empty(), |rows| {
            rows.child(error_notice(
                language::text(cx, "settings.remote.web.links.unsafe_route")
                    .replace("{ports}", &ports(&setup.unsafe_routes)),
            ))
        })
        .when(!setup.foreground.is_empty(), |rows| {
            rows.child(error_notice(
                language::text(cx, "settings.remote.web.links.foreground")
                    .replace("{ports}", &ports(&setup.foreground)),
            ))
        })
        .when_some(start, |rows, start| {
            rows.child(step("settings.remote.web.links.start"))
                .child(start)
        })
        .when(!more.is_empty(), |rows| {
            rows.child(step("settings.remote.web.links.more"))
                .children(more)
        })
        // Checked, with nothing published to check.
        .when(answers.is_some() && setup.start.is_some(), |rows| {
            rows.child(status_line(
                IconName::Info,
                ui::muted(),
                language::text(cx, "settings.remote.web.links.none_published"),
            ))
        })
}

pub(super) struct RemoteUi {
    phone_checks: PhoneChecks,
    phone_task: Option<Task<()>>,
    /// What Serve publishes of links: read once that shows, and again by each
    /// check.
    links_setup: RouteChecks<PhoneError, GatewaySetup>,
    /// Whether the published addresses reach the gateway.
    links_checks: RouteChecks<PhoneError, LinksAnswers>,
    links_task: Option<Task<()>>,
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
    /// The machine whose agents' switch waits for a yes ([`agents`]).
    linking: Option<String>,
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
    /// Phone access's proxy fields, as typed, in [`ProxyField::ALL`]'s order.
    proxy: [Entity<InputState>; ProxyField::ALL.len()],
    /// Why the proxy settings typed were refused (the model's message).
    proxy_refused: Option<String>,
    /// The proxy settings as the server last said them: others fill
    /// `proxy`.
    seen_proxy: Option<WebProxy>,
    _inputs: Vec<Subscription>,
}

/// The fields of "Behind your own proxy", in the order shown.
#[derive(Clone, Copy)]
enum ProxyField {
    Bind,
    Trusted,
    Header,
    Owner,
    Host,
    GatewayHost,
}

impl ProxyField {
    const ALL: [ProxyField; 6] = [
        ProxyField::Bind,
        ProxyField::Trusted,
        ProxyField::Header,
        ProxyField::Owner,
        ProxyField::Host,
        ProxyField::GatewayHost,
    ];

    /// The catalog keys of its label and of its placeholder.
    fn keys(self) -> (&'static str, &'static str) {
        match self {
            ProxyField::Bind => (
                "settings.remote.web.proxy.bind",
                "settings.remote.web.proxy.bind_placeholder",
            ),
            ProxyField::Trusted => (
                "settings.remote.web.proxy.trusted",
                "settings.remote.web.proxy.trusted_placeholder",
            ),
            ProxyField::Header => (
                "settings.remote.web.proxy.header",
                "settings.remote.web.proxy.header_placeholder",
            ),
            ProxyField::Owner => (
                "settings.remote.web.proxy.owner",
                "settings.remote.web.proxy.owner_placeholder",
            ),
            ProxyField::Host => (
                "settings.remote.web.proxy.host",
                "settings.remote.web.proxy.host_placeholder",
            ),
            ProxyField::GatewayHost => (
                "settings.remote.web.proxy.links_host",
                "settings.remote.web.proxy.links_host_placeholder",
            ),
        }
    }

    /// What `proxy` holds for this field, as it is typed.
    fn text(self, proxy: &WebProxy) -> String {
        match self {
            ProxyField::Bind => proxy.bind.map(|bind| bind.to_string()).unwrap_or_default(),
            ProxyField::Trusted => proxy
                .trusted
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", "),
            ProxyField::Header => proxy.identity_header.clone().unwrap_or_default(),
            ProxyField::Owner => proxy.owner.clone().unwrap_or_default(),
            ProxyField::Host => proxy.host.clone().unwrap_or_default(),
            ProxyField::GatewayHost => proxy.gateway_host.clone().unwrap_or_default(),
        }
    }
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
        let said = remote::get(cx).and_then(|state| Some(state.web()?.proxy.clone()));
        let proxy = ProxyField::ALL.map(|field| {
            let text = said
                .as_ref()
                .map(|proxy| field.text(proxy))
                .unwrap_or_default();
            cx.new(|cx| {
                let mut state =
                    InputState::new(window, cx).placeholder(language::text(cx, field.keys().1));
                state.set_value(text, window, cx);
                state
            })
        });
        for input in &proxy {
            subscriptions.push(cx.subscribe(input, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.apply_web_proxy(cx);
                }
            }));
        }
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
                let links = links_to_serve(cx).map(|listeners| links_target(&listeners));
                let read = this.remote.links_setup.invalidate_unless(links.as_deref());
                let checked = this.remote.links_checks.invalidate_unless(links.as_deref());
                if read || checked {
                    this.remote.links_task = None;
                    cx.notify();
                }
                this.show_web_proxy(window, cx);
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
            linking: None,
            name_refused: None,
            seen_adds: remote::get(cx).map_or(0, |state| state.adds()),
            ntfy_url,
            ntfy_token,
            ntfy_refused: None,
            seen_ntfy_url: None,
            phone_checks: PhoneChecks::default(),
            phone_task: None,
            links_setup: RouteChecks::default(),
            links_checks: RouteChecks::default(),
            links_task: None,
            proxy,
            proxy_refused: None,
            seen_proxy: said,
            _inputs: subscriptions,
        }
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

    /// Open on Remote access (the title bar's Listening chip, the sidebar).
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

    /// The server said other proxy settings for phone access: show them.
    fn show_web_proxy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let said = remote::get(cx).and_then(|state| Some(state.web()?.proxy.clone()));
        if said.is_none() || said == self.remote.seen_proxy {
            return;
        }
        self.remote.seen_proxy = said.clone();
        self.remote.proxy_refused = None;
        let said = said.unwrap_or_default();
        for (field, input) in ProxyField::ALL.iter().zip(&self.remote.proxy) {
            input.update(cx, |state, cx| {
                state.set_value(field.text(&said), window, cx)
            });
        }
        cx.notify();
    }

    /// Send the proxy settings as typed. What the model refuses is shown
    /// under the fields and sends nothing.
    fn apply_web_proxy(&mut self, cx: &mut Context<Self>) {
        let [bind, trusted, header, owner, host, links] = ProxyField::ALL.map(|field| {
            self.remote.proxy[field as usize]
                .read(cx)
                .value()
                .to_string()
        });
        match remote::web_proxy_from_text(&bind, &trusted, &header, &owner, &host, &links) {
            Ok(proxy) => {
                self.remote.proxy_refused = None;
                remote::set_web_proxy(proxy, cx);
            }
            Err(why) => self.remote.proxy_refused = Some(why),
        }
        cx.notify();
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
        let links = self.remote_links_row(cx);
        let section = section.children(phone).children(links);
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
        let status = web.as_ref().and_then(|web| web_status(web, cx));
        let switch = cx.listener(|this, index: &usize, _, cx| {
            this.remote.phone_checks.invalidate_unless(None);
            this.remote.phone_task = None;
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
                    .child(language::text(cx, web_switch_hint_key(web.as_ref()))),
            );
        let rows = rows.when(web.is_some(), |rows| {
            rows.child(self.remote_web_proxy_block(cx))
        });
        let Some(target) = phone_target(cx) else {
            return Some(rows);
        };
        if let Some(serving) = web.filter(|web| web.proxy.identity_header.is_some()) {
            let forward = remote::web_forward_url(&serving);
            let mut rows = rows.child(copyable(
                "remote-web-forward",
                language::text(cx, "settings.remote.web.proxy.forward"),
                forward,
                language::text(cx, "settings.remote.web.proxy.copy"),
                cx,
            ));
            if let Some(public) = remote::web_public_url(&serving) {
                rows = rows.child(copyable(
                    "remote-web-public",
                    language::text(cx, "settings.remote.web.proxy.public"),
                    public,
                    language::text(cx, "settings.remote.web.proxy.copy"),
                    cx,
                ));
            }
            return Some(rows);
        }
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
            .child(phone_check_step(check, outcome, cx)),
        )
    }

    /// Sharing links between the owner's devices, under Phone access, which
    /// it needs: the switch, how it stands and, while links are on, how to
    /// publish them. Only on the host, and with a server that has it.
    fn remote_links_row(&self, cx: &mut Context<Self>) -> Option<Div> {
        let state = remote::get(cx).filter(|state| state.host() == Some(THIS_MACHINE))?;
        let web = state.web()?;
        let on = web.gateway.as_ref()?.enabled;
        let status = links_status(web, cx);
        let label = language::text(cx, "settings.remote.web.links.switch");
        let switch = cx.listener(|_, index: &usize, _, cx| {
            remote::set_share_links(*index == 1, cx);
            cx.notify();
        });
        Some(
            v_flex()
                .pb_4()
                .child(control(
                    label.clone(),
                    !web.on,
                    ui::segmented(
                        "remote-share-links",
                        label,
                        &[
                            language::text(cx, "settings.toggle.off"),
                            language::text(cx, "settings.toggle.on"),
                        ],
                        Some(usize::from(on)),
                        switch,
                    ),
                ))
                .children(status)
                .child(
                    div()
                        .pt_2()
                        .text_xs()
                        .text_color(ui::faint())
                        .child(language::text(cx, "settings.remote.web.links.switch_hint")),
                )
                .children(self.remote_links_publishing(cx)),
        )
    }

    /// While links are on, what publishes them: the `tailscale serve`
    /// commands left to run ([`links_addresses`]), once Serve's configuration
    /// was read, and a check that each published address reaches the gateway.
    /// Behind the owner's own proxy, what that one forwards.
    fn remote_links_publishing(&self, cx: &mut Context<Self>) -> Option<Div> {
        let muted = |text: String| div().pt_2().text_xs().text_color(ui::muted()).child(text);
        let (web, listeners) = links_listeners(cx)?;
        if !serve_publishes_gateway(&web.proxy) {
            let key = if web.proxy.gateway_hosts().is_empty() {
                "settings.remote.web.links.proxy_needs_host"
            } else {
                "settings.remote.web.links.proxy"
            };
            let first = listeners[0].to_string();
            return Some(
                muted(language::text(cx, key).replace("{port}", &first))
                    .debug_selector(|| "remote-links-proxy".into()),
            );
        }
        let target = links_target(listeners);
        let setup = self
            .remote
            .links_setup
            .for_target(&target)
            .map(|probe| &probe.result);
        let Some(Some(setup)) = setup else {
            // Read once shown: this draws again when it comes.
            if setup.is_none() {
                let view = cx.weak_entity();
                cx.defer(move |cx| {
                    let _ = view.update(cx, |this, cx| this.read_links(cx));
                });
            }
            return Some(muted(language::text(
                cx,
                "settings.remote.web.links.reading",
            )));
        };
        let check = self.remote.links_checks.for_target(&target);
        let checking = check.is_some_and(|probe| probe.result.is_none());
        let answers = check.and_then(|probe| probe.result.as_ref()?.as_ref().ok());
        let addresses = match setup {
            Ok(setup) => links_addresses(setup, answers, cx),
            Err(error) => error_notice(
                language::text(cx, "settings.remote.web.links.unread")
                    .replace("{why}", &language::text(cx, phone_error_key(error))),
            ),
        };
        let button = Button::new("remote-check-links")
            .debug_selector(|| "remote-check-links".into())
            .primary()
            .small()
            .disabled(checking)
            .label(language::text(
                cx,
                if checking {
                    "settings.remote.web.checking"
                } else {
                    "settings.remote.web.links.check"
                },
            ))
            .on_click(cx.listener(|this, _, _, cx| this.check_links(cx)));
        Some(
            v_flex()
                .pt_2()
                .gap_2()
                .child(addresses)
                // Only where it could be read are there commands to run.
                .when(setup.is_ok(), |rows| {
                    rows.child(muted(language::text(
                        cx,
                        "settings.remote.web.links.check_hint",
                    )))
                })
                .child(h_flex().flex_wrap().child(button)),
        )
    }

    /// Read, in the background, what Serve publishes of links; once while
    /// this screen is open, as each check reads it again.
    fn read_links(&mut self, cx: &mut Context<Self>) {
        let Some(listeners) = links_to_serve(cx) else {
            return;
        };
        let target = links_target(&listeners);
        if self.remote.links_setup.for_target(&target).is_some() {
            return;
        }
        let generation = self.remote.links_setup.start(target.clone());
        self.remote.links_task = Some(cx.spawn(async move |this, cx| {
            let setup = cx
                .background_executor()
                .spawn(async move { read_links_setup(&listeners) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.remote.links_setup.complete(&target, generation, setup) {
                    cx.notify();
                }
            });
        }));
    }

    /// Read again what Serve publishes of links, and ask the gateway for its
    /// health at each published address, in the background.
    fn check_links(&mut self, cx: &mut Context<Self>) {
        let Some(listeners) = links_to_serve(cx) else {
            return;
        };
        let target = links_target(&listeners);
        let checking = self.remote.links_checks.for_target(&target);
        if checking.is_some_and(|probe| probe.result.is_none()) {
            return;
        }
        let generation = self.remote.links_checks.start(target.clone());
        self.remote.links_task = Some(cx.spawn(async move |this, cx| {
            let background = cx.background_executor();
            let setup = background
                .spawn(async move { read_links_setup(&listeners) })
                .await;
            let answers = match &setup {
                Ok(setup) => {
                    // All at once: each may take its whole deadline.
                    let asked: Vec<_> = setup
                        .published
                        .iter()
                        .cloned()
                        .map(|url| {
                            background.spawn(async move {
                                let answer = gateway_answers(&url);
                                (url, answer)
                            })
                        })
                        .collect();
                    let mut answers = Vec::new();
                    for answer in asked {
                        answers.push(answer.await);
                    }
                    Ok(answers)
                }
                Err(error) => Err(error.clone()),
            };
            let _ = this.update(cx, |this, cx| {
                if this
                    .remote
                    .links_checks
                    .complete(&target, generation, answers)
                {
                    // The commands follow what was just read.
                    let read = this.remote.links_setup.start(target.clone());
                    this.remote.links_setup.complete(&target, read, setup);
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    /// "Behind your own proxy": the fields of phone access's proxy
    /// settings, prefilled from what the server says, and Save.
    fn remote_web_proxy_block(&self, cx: &mut Context<Self>) -> Div {
        let fields = ProxyField::ALL
            .iter()
            .zip(&self.remote.proxy)
            .map(|(which, input)| {
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .text_color(ui::muted())
                            .child(language::text(cx, which.keys().0)),
                    )
                    .child(field(Input::new(input).appearance(false).small(), false))
            });
        let refused = self
            .remote
            .proxy_refused
            .clone()
            .map(|why| status_line(IconName::CircleAlert, ui::danger(), why));
        stacked(
            language::text(cx, "settings.remote.web.proxy.title"),
            Some(language::text(cx, "settings.remote.web.proxy.hint").into()),
            v_flex().gap_2().children(fields).children(refused).child(
                h_flex().child(
                    Button::new("remote-web-proxy-save")
                        .primary()
                        .small()
                        .label(language::text(cx, "settings.remote.web.proxy.save"))
                        .on_click(cx.listener(|this, _, _, cx| this.apply_web_proxy(cx))),
                ),
            ),
        )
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
                    machine.idle_timeout.as_ref().map(|timeout| {
                        let which = remote::SweepSetting::IdleTimeout;
                        sweep_setting_row(&machine.saved.fingerprint, which, timeout, cx)
                    }),
                    machine.close_asleep.as_ref().map(|timeout| {
                        let which = remote::SweepSetting::CloseAsleep;
                        sweep_setting_row(&machine.saved.fingerprint, which, timeout, cx)
                    }),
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
                |(
                    ix,
                    (saved, connection, sessions, open_error, host, idle_timeout, close_asleep),
                )| {
                    v_flex()
                        .child(self.machine_row(ix, &saved, &connection, host, cx))
                        .children(self.agents_rows(ix, &saved, cx))
                        .children(idle_timeout)
                        .children(close_asleep)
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
            .children(agents::still_allowed(cx))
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

    /// Where "Host" is said here, it is the machine that keeps the list of
    /// machines and serves the phone ("Make host"); whether this one listens
    /// for paired devices is another thing, with its own switch and words.
    ///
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
        let (label, color, reason) = connection_tag(saved, connection);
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

/// The tag of a machine's row that says how its connection stands: its
/// catalog key, its color and, when it has one, the reason.
fn connection_tag<'a>(
    saved: &remote::SavedMachine,
    connection: &'a remote::MachineState,
) -> (&'static str, gpui_kit::Hsla, Option<&'a String>) {
    match connection {
        remote::MachineState::Connecting => {
            ("settings.remote.machines.connecting", ui::muted(), None)
        }
        // This machine's own server, which nobody has to connect to.
        remote::MachineState::Connected if saved.is_this_machine() => {
            ("settings.remote.machines.running", ui::success(), None)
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
/// one it was asked to start didn't, its part as the host, and when it puts
/// its sessions to sleep and closes the ones asleep.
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
    Option<Div>,
);

const IDLE_TIMEOUT_CHOICES: [u64; 6] = [0, 300, 900, 1800, 3600, 7200];
/// Never, 1, 4, 8 and 24 hours, 3 and 7 days.
const CLOSE_ASLEEP_CHOICES: [u64; 7] = [0, 3600, 14400, 28800, 86400, 259_200, 604_800];

fn idle_timeout_label(seconds: u64, cx: &App) -> String {
    match seconds {
        0 => language::text(cx, "settings.remote.idle_timeout.off"),
        300 | 900 | 1800 | 3600 => language::text(cx, "settings.remote.idle_timeout.minutes")
            .replace("{}", &(seconds / 60).to_string()),
        7200 => language::text(cx, "settings.remote.idle_timeout.two_hours"),
        14400 | 28800 | 86400 => language::text(cx, "settings.remote.idle_timeout.hours")
            .replace("{}", &(seconds / 3600).to_string()),
        259_200 | 604_800 => language::text(cx, "settings.remote.idle_timeout.days")
            .replace("{}", &(seconds / 86400).to_string()),
        1 => language::text(cx, "settings.remote.idle_timeout.one_second"),
        _ => language::text(cx, "settings.remote.idle_timeout.seconds")
            .replace("{}", &seconds.to_string()),
    }
}

fn sweep_setting_row(
    fingerprint: &str,
    which: remote::SweepSetting,
    timeout: &remote::IdleTimeout,
    cx: &App,
) -> Div {
    let (choices, title, hint): (&'static [u64], _, _) = match which {
        remote::SweepSetting::IdleTimeout => (
            &IDLE_TIMEOUT_CHOICES,
            language::text(cx, "settings.remote.idle_timeout.title"),
            language::text(cx, "settings.remote.idle_timeout.hint"),
        ),
        remote::SweepSetting::CloseAsleep => (
            &CLOSE_ASLEEP_CHOICES,
            language::text(cx, "settings.remote.close_asleep.title"),
            language::text(cx, "settings.remote.close_asleep.hint"),
        ),
    };
    let id = format!("{}:{fingerprint}", which.id());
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
                choices.iter().copied().fold(menu, |menu, seconds| {
                    let fingerprint = fingerprint.clone();
                    let label = idle_timeout_label(seconds, cx);
                    menu.item(
                        PopupMenuItem::element(move |_, _| {
                            div()
                                .debug_selector(|| format!("{}-choice:{seconds}", which.id()))
                                .child(label.clone())
                        })
                        .checked(selected == Some(seconds))
                        .on_click(move |_, _, cx| {
                            remote::set_sweep_setting(&fingerprint, which, seconds, cx)
                        }),
                    )
                })
            })
            .into_any_element()
    };
    v_flex()
        .debug_selector(|| id.clone())
        .child(setting(
            title,
            Some(hint.into()),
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

mod agents;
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

/// A line of explanation, the text it is about in a well and the button
/// that copies it.
fn copyable(
    id: &'static str,
    explanation: impl Into<SharedString>,
    text: String,
    button: impl Into<SharedString>,
    cx: &App,
) -> Div {
    let copied = language::text(cx, "session.view.copied");
    let copy = text.clone();
    v_flex()
        .child(
            div()
                .pt_2()
                .text_xs()
                .text_color(ui::muted())
                .child(explanation.into()),
        )
        .child(
            h_flex()
                .pt_2()
                .gap_2()
                .flex_wrap()
                .child(
                    div()
                        .id(id)
                        .p_2()
                        .rounded_md()
                        .bg(ui::well())
                        .text_size(ui::code_rems(12.))
                        .font_family(ui::mono())
                        .text_color(ui::fg())
                        .child(text),
                )
                .child(
                    Button::new((id, 1usize))
                        .ghost()
                        .small()
                        .icon(Icon::new(IconName::Copy))
                        .label(button.into())
                        .on_click(move |_, window, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                            window.push_notification(Notification::success(copied.clone()), cx);
                        }),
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
mod web_status_tests;

#[cfg(test)]
mod previews_tests {
    use gentle_core::phone_serve::ServeError;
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
                    {"Handlers": {"/": {"Proxy": "http://127.0.0.1:47474"}}}
            }
        })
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
        let phone = without_gateway_routes(&status, 47474);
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
            diagnose_current_https_url(&without_gateway_routes(&extra, 47474), PHONE, NODE),
            Err(ServeError::Unsafe)
        );
        assert_eq!(
            diagnose_current_https_url(&without_gateway_routes(&status, 47475), PHONE, NODE),
            Err(ServeError::Unsafe)
        );
    }
}

#[cfg(test)]
mod links_tests {
    use super::{GatewaySetup, LinksAnswers, Unreached, gateway_answers, links_setup};
    use gentle_core::phone_serve::ServeError;
    use gpui_kit::{
        AppContext as _, Context, IntoElement, Modifiers, Render, TestAppContext,
        VisualTestContext, Window, px, size,
    };

    const NODE: &str = r#"{"BackendState":"Running","Self":{"DNSName":"studio.example.ts.net."}}"#;
    const URL: &str = "https://studio.example.ts.net:8444";

    pub(super) fn command(https: u16, port: u16) -> String {
        format!("tailscale serve --bg --https={https} http://127.0.0.1:{port}")
    }

    /// GPUI's test selectors need a static lifetime.
    pub(super) fn shows(cx: &mut VisualTestContext, selector: String) -> bool {
        cx.debug_bounds(selector.leak()).is_some()
    }

    #[test]
    fn links_are_set_up_only_from_a_configuration_that_could_be_read() {
        let ports = [47474, 47475];
        let setup = links_setup("{}", &ports, NODE).unwrap();
        assert_eq!(setup.start, Some(command(8444, 47474)));
        assert_eq!(setup.more, [command(8445, 47475)]);
        assert_eq!(
            links_setup("{}", &ports, r#"{"BackendState":"NeedsLogin"}"#),
            Err(ServeError::Unavailable)
        );
        assert_eq!(links_setup("{}", &ports, "{}"), Err(ServeError::Unsafe));
        assert_eq!(
            links_setup("not json", &ports, NODE),
            Err(ServeError::Unsafe)
        );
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
                let (status, body) = match &head[..read] {
                    head if head.starts_with(b"GET /__gentle/health ") => {
                        ("200 OK", r#"{"ok":true}"#)
                    }
                    head if head.starts_with(b"GET /refused/") => {
                        ("403 Forbidden", r#"{"error":"not the owner"}"#)
                    }
                    head if head.starts_with(b"GET /page/") => ("200 OK", "<p>a page</p>"),
                    _ => ("302 Found\r\nLocation: /__gentle/health", ""),
                };
                let _ = socket.write_all(
                    format!(
                        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                );
            }
        });
        let answered = |said: &str| Err(Unreached::Answered(said.into()));
        assert_eq!(gateway_answers(&url), Ok(()));
        assert_eq!(
            gateway_answers(&format!("{url}/refused")),
            answered("403: not the owner")
        );
        assert_eq!(gateway_answers(&format!("{url}/page")), answered("200"));
        assert_eq!(gateway_answers(&format!("{url}/moved")), answered("302"));
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let gone = format!("http://{}", closed.local_addr().unwrap());
        drop(closed);
        assert!(matches!(
            gateway_answers(&gone),
            Err(Unreached::NoAnswer(_))
        ));
    }

    struct Addresses(GatewaySetup, Option<LinksAnswers>);

    impl Render for Addresses {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            super::links_addresses(&self.0, self.1.as_ref(), cx)
        }
    }

    fn open(
        cx: &mut TestAppContext,
        setup: GatewaySetup,
    ) -> (gpui_kit::Entity<Addresses>, &mut VisualTestContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::shared::language::use_for_test("en", cx);
        });
        // Copy says so in a notification, which the window's root shows.
        let mut card = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|_| Addresses(setup, None));
            card = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        });
        (card.unwrap(), cx)
    }

    fn all_four() -> GatewaySetup {
        GatewaySetup {
            start: Some(command(8444, 47474)),
            more: vec![
                command(8445, 47475),
                command(8446, 47476),
                command(8447, 47477),
            ],
            ..Default::default()
        }
    }

    #[gpui::test]
    fn each_command_copies_its_own_and_fits_at_interface_sizes(cx: &mut TestAppContext) {
        let (_, cx) = open(cx, all_four());
        for (index, https) in (8444..=8447).enumerate() {
            let copy = format!("remote-links-copy-{index}").leak();
            let copy = cx.debug_bounds(copy).unwrap().center();
            cx.simulate_click(copy, Modifiers::none());
            cx.run_until_parked();
            let copied = cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
            assert_eq!(copied, Some(command(https, https + 39030)));
        }
        for width in [320., 960.] {
            for rem in [12.8, 16., 24.] {
                cx.simulate_resize(size(px(width), px(900.)));
                cx.update(|window, _| window.set_rem_size(px(rem)));
                cx.run_until_parked();
                let shown = format!("remote-links-command:{}", command(8444, 47474)).leak();
                for part in [shown, "remote-links-copy-0"] {
                    let part = cx.debug_bounds(part).unwrap();
                    assert!(part.origin.x >= px(0.), "{width} {rem}");
                    assert!(part.right() <= px(width), "{width} {rem}");
                }
            }
        }
    }

    /// Published, an address is told as such, with no command to run again;
    /// checked, that it is reached or what is wrong with it.
    #[gpui::test]
    fn a_published_address_says_how_it_stands_instead_of_its_command(cx: &mut TestAppContext) {
        let (card, cx) = open(
            cx,
            GatewaySetup {
                published: vec![URL.into()],
                more: vec![command(8445, 47475)],
                ..Default::default()
            },
        );
        let said = |cx: &mut VisualTestContext, text: String| {
            shows(cx, format!("remote-error-detail:{text}"))
        };
        assert!(said(cx, format!("Published at {URL}")));
        assert!(shows(
            cx,
            format!("remote-links-command:{}", command(8445, 47475))
        ));
        assert!(!shows(
            cx,
            format!("remote-links-command:{}", command(8444, 47474))
        ));
        for (answer, text) in [
            (
                Ok(()),
                format!("Published at {URL}, and it reaches this computer."),
            ),
            (
                Err(Unreached::Answered("502".into())),
                format!(
                    "{URL} is published, but it wasn’t the links gateway that answered there \
                     (502). Review tailscale serve status, then check again."
                ),
            ),
            (
                Err(Unreached::NoAnswer("timeout".into())),
                format!(
                    "{URL} is published, but nothing answered there (timeout). Check that \
                     Tailscale is connected and that HTTPS certificates are enabled in your \
                     tailnet, then check again: the first time can take a little longer."
                ),
            ),
        ] {
            card.update(cx, |card, cx| {
                card.1 = Some(vec![(URL.into(), answer)]);
                cx.notify();
            });
            cx.run_until_parked();
            assert!(said(cx, text.clone()), "{text}");
        }
    }
}

/// Apart: [`settings_capture_window`](crate::features::workspace) is Unix's.
#[cfg(all(test, unix))]
mod links_screen_tests {
    use super::links_tests::{command, shows};
    use serde_json::json;

    /// Remote access reads Serve's configuration once links are on and show,
    /// in the background and changing nothing, and again with each check, whose
    /// commands follow. What can't be read, and the owner's own proxy, give no
    /// command. `tailscale` is a stand-in.
    #[gpui::test]
    fn the_commands_follow_what_serve_publishes(cx: &mut gpui_kit::TestAppContext) {
        use crate::features::remote;
        use crate::features::workspace::{isolate_test_homes, settings_capture_window};
        use gpui_kit::{VisualTestContext, px, size};
        use std::os::unix::fs::PermissionsExt as _;
        if isolate_test_homes(
            "features::settings::remote::links_screen_tests::the_commands_follow_what_serve_publishes",
        ) {
            return;
        }
        let dir = crate::TestDir::new();
        let file = |name: &str| dir.0.join(name);
        let program = file("tailscale");
        let at = dir.0.display();
        std::fs::write(
            &program,
            format!("#!/bin/sh\necho \"$*\" >> '{at}/asked'\n/bin/cat '{at}'/\"$1\"\n"),
        )
        .unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        // SAFETY: this process runs this test alone, which has started nothing
        // that reads the environment yet.
        unsafe { std::env::set_var("GENTLE_SHELL_TAILSCALE", &program) };
        std::fs::write(
            file("status"),
            r#"{"BackendState":"Running","Self":{"DNSName":"studio.example.ts.net."}}"#,
        )
        .unwrap();
        let serve = |status: serde_json::Value| {
            std::fs::write(file("serve"), status.to_string()).unwrap();
        };
        let asked = || {
            let asked = std::fs::read_to_string(file("asked")).unwrap_or_default();
            asked.lines().map(str::to_string).collect::<Vec<_>>()
        };
        fn draw(cx: &mut VisualTestContext) {
            for _ in 0..3 {
                cx.run_until_parked();
                cx.update(|window, cx| {
                    let _ = window.draw(cx);
                });
            }
        }
        let shown = |cx: &mut VisualTestContext| {
            let mut shown = Vec::new();
            for https in 8444..=8449 {
                for port in 47474..=47477 {
                    if shows(cx, format!("remote-links-command:{}", command(https, port))) {
                        shown.push((https, port));
                    }
                }
            }
            shown
        };
        let hosting = |on: bool, proxy: serde_json::Value| {
            json!({"type": "hosting", "web": {"on": true, "port": 47472, "error": null,
                "prefix": "p", "proxy": proxy, "gateway": {"enabled": on, "port": 47474,
                "on": on, "error": null, "ports": if on { vec![47474, 47475, 47476, 47477] }
                else { vec![] }}}})
        };

        let (settings, mut cx) = settings_capture_window(cx);
        let cx = &mut cx;
        cx.simulate_resize(size(px(1200.), px(900.)));
        cx.update(|_, cx| {
            crate::shared::language::use_for_test("en", cx);
            remote::load(None, None, false, cx);
            remote::host_here(cx);
            assert!(remote::heard_from_this_machine(
                &hosting(false, json!({})),
                cx
            ));
            settings.update(cx, |this, cx| this.show_remote_access(cx));
        });
        draw(cx);
        assert!(asked().is_empty(), "links are off");
        assert!(!shows(cx, "remote-check-links".into()));

        serve(json!({}));
        let hear = |cx: &mut VisualTestContext, message: serde_json::Value| {
            cx.update(|_, cx| remote::heard_from_this_machine(&message, cx));
            draw(cx);
        };
        hear(cx, hosting(true, json!({})));
        let four = [(8444, 47474), (8445, 47475), (8446, 47476), (8447, 47477)];
        assert_eq!(shown(cx), four);
        let once = ["status --json --peers=false", "serve status --json"];
        assert_eq!(asked(), [once[0], once[1], once[0]]);
        hear(cx, hosting(true, json!({})));
        settings.update(cx, |_, cx| cx.notify());
        draw(cx);
        assert_eq!(asked().len(), 3, "read once, however often drawn");

        // 8444 serves something else since.
        serve(
            json!({"TCP": {"8444": {"HTTPS": true}}, "Web": {"studio.example.ts.net:8444":
            {"Handlers": {"/": {"Proxy": "http://127.0.0.1:3000"}}}}}),
        );
        let check = |cx: &mut VisualTestContext| {
            settings.update(cx, |this, cx| this.check_links(cx));
            draw(cx);
        };
        check(cx);
        let next = [(8445, 47474), (8446, 47475), (8447, 47476), (8448, 47477)];
        assert_eq!(shown(cx), next);
        assert!(shows(
            cx,
            "remote-error-detail:No address is published yet. Run the first command, then check \
             again."
                .into()
        ));

        std::fs::remove_file(file("serve")).unwrap();
        check(cx);
        assert_eq!(shown(cx), []);
        assert!(shows(
            cx,
            "remote-error-detail:Could not check Tailscale Serve. Check that Tailscale is \
             available, then try again. The commands that publish links show here once Serve’s \
             configuration can be read, since they could replace what a port already serves."
                .into()
        ));
        assert!(shows(cx, "remote-check-links".into()), "to try again");

        // Switched off and on: read again, with the first one published.
        serve(
            json!({"TCP": {"8444": {"HTTPS": true}}, "Web": {"studio.example.ts.net:8444":
            {"Handlers": {"/": {"Proxy": "http://127.0.0.1:47474"}}}}}),
        );
        hear(cx, hosting(false, json!({})));
        hear(cx, hosting(true, json!({})));
        assert_eq!(shown(cx), four[1..].to_vec());
        assert!(shows(
            cx,
            "remote-error-detail:Published at https://studio.example.ts.net:8444".into()
        ));

        let reads = asked();
        assert!(reads.iter().all(|args| once.contains(&args.as_str())));
        hear(
            cx,
            hosting(true, json!({"gatewayHost": "links.example.com"})),
        );
        assert_eq!(shown(cx), []);
        assert!(shows(cx, "remote-links-proxy".into()));
        assert!(!shows(cx, "remote-check-links".into()));
        check(cx);
        assert_eq!(asked(), reads, "nothing of Serve's is read behind a proxy");
    }
}
