//! The status under the Phone access switch: a save the server couldn't
//! write stays visible while Phone access is off; while the previous
//! listener still serves, the notice says what remains accessible instead
//! of claiming Phone access is off.

use super::{links_status, web_status};
use gpui_kit::{
    Context, IntoElement, ParentElement as _, Render, TestAppContext, VisualTestContext, Window,
    div,
};
use pi_rpc::remote::proxy::WebProxy;
use pi_rpc::remote::relay::{GatewayStatus, WebStatus};

/// The server's report of a phone access change it couldn't save, worded
/// as the server words it.
const SAVE_FAILED: &str = "could not save the phone access settings: the folder is read-only";
/// What the row shows for that report, per language.
const REFUSED_EN: &str =
    "Phone access is off: could not save the phone access settings: the folder is read-only";
const REFUSED_ES: &str = "El acceso desde el teléfono está apagado: could not save the phone access settings: the folder is read-only";
/// What the row shows for that report while the previous listener still
/// serves, per language: the new settings didn't take, but the old ones do.
const STILL_EN: &str = "Could not save the new settings. Phone access is still running with the previous configuration: could not save the phone access settings: the folder is read-only";
const STILL_ES: &str = "No se pudieron guardar los nuevos ajustes. El acceso desde el teléfono sigue funcionando con la configuración anterior: could not save the phone access settings: the folder is read-only";
const SERVING_EN: &str = "Local Phone access server is ready. To connect your phone, configure Tailscale Serve and check the link.";
/// What the serving status says while the server serves behind the
/// owner's own proxy, per language: no tailscale serve wording, since
/// the owner's proxy is what reaches the phone.
const SERVING_PROXY_EN: &str = "Phone access server is ready behind your own proxy. To connect your phone, point your proxy at the address below.";
const SERVING_PROXY_ES: &str = "El servidor de acceso desde el teléfono está listo detrás de tu propio proxy. Para conectar el teléfono, apunta tu proxy a la dirección de abajo.";

fn status(on: bool, error: Option<&str>) -> WebStatus {
    WebStatus {
        on,
        port: 47472,
        error: error.map(str::to_owned),
        prefix: "fixture-prefix".into(),
        proxy: Default::default(),
        gateway: None,
    }
}

struct PhoneAccessRow(WebStatus);

impl Render for PhoneAccessRow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().children(web_status(&self.0, cx))
    }
}

fn open(
    cx: &mut TestAppContext,
    web: WebStatus,
) -> (gpui_kit::Entity<PhoneAccessRow>, &mut VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::shared::language::use_for_test("en", cx);
    });
    cx.add_window_view(|_, _| PhoneAccessRow(web))
}

/// The row's status again, redrawn in `language` without saving it.
fn shown_in(row: &gpui_kit::Entity<PhoneAccessRow>, language: &str, cx: &mut VisualTestContext) {
    cx.update(|_, cx| crate::shared::language::use_for_test(language, cx));
    row.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
}

/// The notice's detail selector; GPUI's test selectors need a static
/// lifetime, as the other notice tests leak theirs.
fn detail(text: &str) -> &'static str {
    format!("remote-error-detail:{text}").leak()
}

/// The regression: a save that failed is told even while Phone access is
/// off, in both languages.
#[gpui::test]
fn a_failed_save_is_told_while_phone_access_is_off(cx: &mut TestAppContext) {
    let (row, cx) = open(cx, status(false, Some(SAVE_FAILED)));
    assert!(
        cx.debug_bounds("remote-error-notice").is_some(),
        "a failed save must show its error while Phone access is off"
    );
    let refused = detail(REFUSED_EN);
    assert!(
        cx.debug_bounds(refused).is_some(),
        "the error must be the refused save's, in English"
    );
    shown_in(&row, "es", cx);
    let refused = detail(REFUSED_ES);
    assert!(
        cx.debug_bounds(refused).is_some(),
        "the error must stay the refused save's, in Spanish"
    );
}

/// Off without an error stays quiet: the switch alone says it.
#[gpui::test]
fn phone_access_off_without_an_error_shows_no_status(cx: &mut TestAppContext) {
    let (_, cx) = open(cx, status(false, None));
    assert!(cx.debug_bounds("remote-error-notice").is_none());
    assert!(cx.debug_bounds("remote-notice-text").is_none());
}

/// The regression: a save that failed while the previous listener still
/// serves says what remains accessible, in both languages — not that
/// Phone access is off, since it still runs with the previous
/// configuration.
#[gpui::test]
fn a_failed_save_while_serving_says_phone_access_still_runs(cx: &mut TestAppContext) {
    let (row, cx) = open(cx, status(true, Some(SAVE_FAILED)));
    assert!(
        cx.debug_bounds("remote-error-notice").is_some(),
        "a failed save while serving must show a notice"
    );
    let still = detail(STILL_EN);
    assert!(
        cx.debug_bounds(still).is_some(),
        "the notice must say the new settings could not be saved and Phone \
         access still runs with the previous configuration, in English"
    );
    shown_in(&row, "es", cx);
    let still = detail(STILL_ES);
    assert!(
        cx.debug_bounds(still).is_some(),
        "the notice must stay that way, in Spanish"
    );
}

/// On with an error but no listener left (its port taken, say): nothing
/// serves, so the row keeps saying Phone access is off.
#[gpui::test]
fn a_failed_save_with_no_listener_says_phone_access_is_off(cx: &mut TestAppContext) {
    let (_, cx) = open(
        cx,
        WebStatus {
            prefix: String::new(),
            ..status(true, Some(SAVE_FAILED))
        },
    );
    assert!(cx.debug_bounds("remote-error-notice").is_some());
    let refused = detail(REFUSED_EN);
    assert!(
        cx.debug_bounds(refused).is_some(),
        "with no listener left, the old notice must stay"
    );
}

/// And the on state without an error keeps saying it serves.
#[gpui::test]
fn phone_access_on_without_an_error_shows_serving(cx: &mut TestAppContext) {
    let (_, cx) = open(cx, status(true, None));
    assert!(cx.debug_bounds("remote-error-notice").is_none());
    let serving = detail(SERVING_EN);
    assert!(
        cx.debug_bounds(serving).is_some(),
        "the serving status must stay"
    );
}

/// The switch's hint names the active mode: the owner's own proxy while
/// the server serves with an identity header, the tailscale serve
/// wording otherwise — and while the server has said nothing yet.
#[test]
fn the_switch_hint_names_the_active_mode() {
    let proxied = WebStatus {
        proxy: WebProxy {
            identity_header: Some("Cf-Access-Authenticated-User-Email".into()),
            ..Default::default()
        },
        ..status(true, None)
    };
    assert_eq!(
        super::web_switch_hint_key(Some(&proxied)),
        "settings.remote.web.switch_hint_proxy"
    );
    assert_eq!(
        super::web_switch_hint_key(Some(&status(true, None))),
        "settings.remote.web.switch_hint"
    );
    assert_eq!(
        super::web_switch_hint_key(None),
        "settings.remote.web.switch_hint"
    );
}

/// While the server serves behind the owner's own proxy (an identity
/// header set), the serving status names that mode instead of the
/// tailscale serve wording, in both languages.
#[gpui::test]
fn serving_behind_the_own_proxy_does_not_say_tailscale(cx: &mut TestAppContext) {
    let (row, cx) = open(
        cx,
        WebStatus {
            proxy: WebProxy {
                identity_header: Some("Cf-Access-Authenticated-User-Email".into()),
                ..Default::default()
            },
            ..status(true, None)
        },
    );
    assert!(cx.debug_bounds("remote-error-notice").is_none());
    let serving = detail(SERVING_PROXY_EN);
    assert!(
        cx.debug_bounds(serving).is_some(),
        "behind the owner's own proxy the status must not say tailscale serve, in English"
    );
    shown_in(&row, "es", cx);
    let serving = detail(SERVING_PROXY_ES);
    assert!(
        cx.debug_bounds(serving).is_some(),
        "behind the owner's own proxy the status must not say tailscale serve, in Spanish"
    );
}

struct LinksRow(WebStatus);

impl Render for LinksRow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().children(links_status(&self.0, cx))
    }
}

/// Sharing links says what it needs while Phone access is off, why they
/// don't open while it is on, and that they do; off, or from a server without
/// it, nothing.
#[gpui::test]
fn sharing_links_says_it_needs_phone_access_and_how_it_stands(cx: &mut TestAppContext) {
    let links = |phone: bool, enabled: bool, on: bool, error: Option<&str>| WebStatus {
        gateway: Some(GatewayStatus {
            enabled,
            port: 47474,
            on,
            error: error.map(str::to_owned),
            ports: Vec::new(),
            left_out: Vec::new(),
        }),
        ..status(phone, None)
    };
    const NEEDS_EN: &str = "It needs Phone access: switch it on first.";
    const NEEDS_ES: &str = "Necesita el acceso desde el teléfono: actívalo primero.";
    const READY: &str =
        "Links are on. They open on your other devices once you publish them, as explained below.";
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::shared::language::use_for_test("en", cx);
    });
    let (row, cx) = cx.add_window_view(|_, _| LinksRow(links(false, false, false, None)));
    let mut said = |web: WebStatus, language: &str| {
        cx.update(|_, cx| crate::shared::language::use_for_test(language, cx));
        row.update(cx, |row, cx| {
            row.0 = web;
            cx.notify();
        });
        cx.run_until_parked();
        [NEEDS_EN, NEEDS_ES, READY, "Links don't open: port taken"]
            .into_iter()
            .filter(|text| cx.debug_bounds(detail(text)).is_some())
            .collect::<Vec<_>>()
    };
    let needs = "sharing links needs phone access, which is off: switch it on too";
    assert_eq!(said(links(false, false, false, None), "en"), [NEEDS_EN]);
    // In the page's language, not as the server words it.
    let waiting = links(false, true, false, Some(needs));
    assert_eq!(said(waiting, "es"), [NEEDS_ES]);
    assert_eq!(said(links(true, true, true, None), "en"), [READY]);
    assert_eq!(
        said(links(true, true, false, Some("port taken")), "en"),
        ["Links don't open: port taken"]
    );
    assert!(said(links(true, false, false, None), "en").is_empty());
    assert!(said(status(true, None), "en").is_empty());
}
