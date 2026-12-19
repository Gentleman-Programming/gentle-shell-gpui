//! The status under the Phone access switch: its error is told on or off,
//! so a save the server couldn't write stays visible while Phone access
//! is off.

use super::web_status;
use gpui_kit::{
    Context, IntoElement, ParentElement as _, Render, TestAppContext, VisualTestContext, Window,
    div,
};
use pi_rpc::remote::relay::WebStatus;

/// The server's report of a phone access change it couldn't save, worded
/// as the server words it.
const SAVE_FAILED: &str = "could not save the phone access settings: the folder is read-only";
/// What the row shows for that report, per language.
const REFUSED_EN: &str =
    "Phone access is off: could not save the phone access settings: the folder is read-only";
const REFUSED_ES: &str = "El acceso desde el teléfono está apagado: could not save the phone access settings: the folder is read-only";
const SERVING_EN: &str = "Local Phone access server is ready. To connect your phone, configure Tailscale Serve and check the link.";

fn status(on: bool, error: Option<&str>) -> WebStatus {
    WebStatus {
        on,
        port: 47472,
        error: error.map(str::to_owned),
        prefix: "fixture-prefix".into(),
        proxy: Default::default(),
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

/// The on state keeps its error: the same notice it always showed.
#[gpui::test]
fn phone_access_on_keeps_showing_its_error(cx: &mut TestAppContext) {
    let (_, cx) = open(cx, status(true, Some(SAVE_FAILED)));
    assert!(cx.debug_bounds("remote-error-notice").is_some());
    let refused = detail(REFUSED_EN);
    assert!(cx.debug_bounds(refused).is_some());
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
