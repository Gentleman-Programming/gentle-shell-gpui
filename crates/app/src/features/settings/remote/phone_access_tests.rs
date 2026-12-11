use super::{PhoneChecks, phone_check_step, phone_outcome};
use gpui_kit::component::button::Button;
use gpui_kit::{
    ClipboardItem, Context, IntoElement, Modifiers, Render, TestAppContext, VisualTestContext,
    Window,
};

#[test]
fn remote_machine_display_name_preserves_custom_names() {
    use super::{remote, remote_machine_display_name};
    let mut local = remote::SavedMachine::this_machine();
    assert_eq!(
        remote_machine_display_name(&local, || "This machine".into()),
        "This machine"
    );
    assert_eq!(
        remote_machine_display_name(&local, || "Esta máquina".into()),
        "Esta máquina"
    );
    local.name = "Custom local".into();
    assert_eq!(
        remote_machine_display_name(&local, || "Esta máquina".into()),
        "Custom local"
    );
    local.fingerprint = "remote".into();
    assert_eq!(
        remote_machine_display_name(&local, || "Esta máquina".into()),
        "Custom local"
    );
}

const FIRST: &str = "http://127.0.0.1:47472/fixture-first";
const SECOND: &str = "http://127.0.0.1:47472/fixture-second";
const URL: &str = "https://fixture.example.ts.net/";

struct Card {
    target: &'static str,
    checks: PhoneChecks,
}

impl Render for Card {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let copy = cx.listener(|this, token: &u64, _, cx| {
            if let Some(url) = this.checks.copy_url(this.target, *token) {
                cx.write_to_clipboard(ClipboardItem::new_string(url.to_owned()));
            }
        });
        phone_check_step(
            Button::new("test-check-serve"),
            phone_outcome(&self.checks, self.target, copy, cx),
            cx,
        )
    }
}

fn open(cx: &mut TestAppContext) -> (gpui_kit::Entity<Card>, &mut VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    cx.add_window_view(|_, _| Card {
        target: FIRST,
        checks: PhoneChecks::default(),
    })
}

#[gpui::test]
fn phone_access_success_renders_qr_and_copies_the_verified_url(cx: &mut TestAppContext) {
    let (card, cx) = open(cx);
    card.update(cx, |this, cx| {
        let token = this.checks.start(FIRST.to_owned());
        this.checks.complete(FIRST, token, Some(URL.to_owned()));
        cx.notify();
    });
    cx.run_until_parked();
    let check = cx.debug_bounds("remote-phone-check-action").unwrap();
    let qr = cx.debug_bounds("remote-phone-qr").unwrap();
    let link = cx.debug_bounds("remote-copy-phone-link").unwrap();
    assert!(qr.origin.y >= check.origin.y + check.size.height);
    assert!(link.origin.y >= check.origin.y + check.size.height);
    let copy = cx.debug_bounds("remote-copy-phone-link").unwrap().center();
    cx.simulate_click(copy, Modifiers::none());
    cx.run_until_parked();
    cx.update(|_, app| {
        assert_eq!(
            app.read_from_clipboard().and_then(|item| item.text()),
            Some(URL.to_owned())
        );
    });
}

#[gpui::test]
fn phone_access_failed_recheck_removes_qr_and_copy(cx: &mut TestAppContext) {
    let (card, cx) = open(cx);
    let first = card.update(cx, |this, cx| {
        let token = this.checks.start(FIRST.to_owned());
        this.checks.complete(FIRST, token, Some(URL.to_owned()));
        cx.notify();
        token
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("remote-phone-qr").is_some());
    assert!(cx.debug_bounds("remote-copy-phone-link").is_some());
    let next = card.update(cx, |this, cx| {
        let token = this.checks.start(FIRST.to_owned());
        assert_eq!(this.checks.copy_url(FIRST, first), None);
        cx.notify();
        token
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("remote-phone-qr").is_none());
    assert!(cx.debug_bounds("remote-copy-phone-link").is_none());
    card.update(cx, |this, cx| {
        this.checks.complete(FIRST, next, None);
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("remote-phone-unverified").is_some());
    assert!(cx.debug_bounds("remote-phone-qr").is_none());
    assert!(cx.debug_bounds("remote-copy-phone-link").is_none());
}

#[gpui::test]
fn phone_access_stale_completion_does_not_restore_a_qr_or_copy(cx: &mut TestAppContext) {
    let (card, cx) = open(cx);
    card.update(cx, |this, cx| {
        let old = this.checks.start(FIRST.to_owned());
        this.target = SECOND;
        this.checks.invalidate_unless(Some(SECOND));
        this.target = FIRST;
        this.checks.start(FIRST.to_owned());
        this.checks.complete(FIRST, old, Some(URL.to_owned()));
        assert_eq!(this.checks.copy_url(FIRST, old), None);
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("remote-phone-qr").is_none());
    assert!(cx.debug_bounds("remote-copy-phone-link").is_none());
    assert!(cx.debug_bounds("remote-phone-unverified").is_none());
}
