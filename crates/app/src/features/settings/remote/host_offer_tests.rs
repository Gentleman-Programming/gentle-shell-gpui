use super::{HostOffer, HostPart, language};
use gpui_kit::{Context, IntoElement, Render, TestAppContext, Window, div};

const EXISTING: &str = "settings.remote.machines.windows_host_exists";
const UNVERIFIED: &str = "settings.remote.machines.windows_host_unverified";
const GENERIC: &str = "settings.remote.machines.host_windows";
const ACTIVE: &str = "settings.remote.machines.windows_host_active";

struct HostRow(HostPart);

impl Render for HostRow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (action, guidance) = self.0.row_elements(0, "fixture", true, cx);
        use gpui_kit::ParentElement as _;
        div().children(action).children(guidance)
    }
}

fn assert_host_row(
    cx: &mut TestAppContext,
    offer: HostOffer,
    blocked_reason: Option<&'static str>,
    is_host: bool,
    expected_guidance: Option<&str>,
    expected_action: bool,
) {
    cx.update(gpui_kit::init);
    let (_, cx) = cx.add_window_view(|_, _| {
        HostRow(HostPart {
            offer,
            blocked_reason,
            is_host,
        })
    });
    cx.run_until_parked();
    for key in [EXISTING, UNVERIFIED, GENERIC, ACTIVE] {
        let label = cx.update(|_, cx| language::text(cx, key));
        // GPUI's test selector API requires a static lifetime.
        let selector = format!("remote-host-guidance:{label}").leak();
        assert_eq!(
            cx.debug_bounds(selector).is_some(),
            expected_guidance == Some(key),
            "rendered guidance for {key}",
        );
    }
    assert_eq!(
        cx.debug_bounds("remote-make-host").is_some(),
        expected_action
    );
}

#[gpui::test]
fn host_offer_shows_existing_server_reason(cx: &mut TestAppContext) {
    assert_host_row(
        cx,
        HostOffer::Windows,
        Some(EXISTING),
        false,
        Some(EXISTING),
        false,
    );
}

#[gpui::test]
fn host_offer_shows_unverified_reason(cx: &mut TestAppContext) {
    assert_host_row(
        cx,
        HostOffer::Windows,
        Some(UNVERIFIED),
        false,
        Some(UNVERIFIED),
        false,
    );
}

#[gpui::test]
fn host_offer_keeps_active_windows_guidance(cx: &mut TestAppContext) {
    assert_host_row(
        cx,
        HostOffer::Windows,
        Some(EXISTING),
        true,
        Some(ACTIVE),
        false,
    );
}

#[gpui::test]
fn host_offer_keeps_generic_windows_guidance(cx: &mut TestAppContext) {
    assert_host_row(cx, HostOffer::Windows, None, false, Some(GENERIC), false);
}

#[gpui::test]
fn host_offer_renders_the_make_host_action_when_offered(cx: &mut TestAppContext) {
    assert_host_row(cx, HostOffer::Offered, None, false, None, true);
}
