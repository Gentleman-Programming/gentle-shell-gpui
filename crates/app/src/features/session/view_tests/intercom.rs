//! The intercom pairing dialog on a real tab: its capability and local-tab
//! gate, the show-code screen with its large code, copy button, words, and
//! Enter never confirming them.

use std::cell::Cell;
use std::rc::Rc;

use gentle_core::intercom::{Action, Outcome, OutcomeKind, PairState, Screen};
use gpui_kit::component::WindowExt as _;
use gpui_kit::{
    AppContext as _, Bounds, Entity, IntoElement as _, Modifiers, Pixels, Render, TestAppContext,
    VisualTestContext, Window, px, size,
};
use pi_rpc::Incoming;
use pi_rpc::desktop_rpc::{DesktopMethod, PROMPT_COMMAND, SCHEMA, WIDGET_KEY};
use serde_json::{Value, json};

use super::{response, rooted_tab};
use crate::features::intercom::{IntercomEvent, IntercomView};
use crate::features::session::SessionView;

const METHODS: [&str; 6] = [
    "intercom_status",
    "intercom_pair_start",
    "intercom_pair_status",
    "intercom_pair_decide",
    "intercom_link_start",
    "intercom_link_decide",
];

fn capabilities(methods: &[&str]) -> Value {
    json!({
        "schema": SCHEMA,
        "command": PROMPT_COMMAND,
        "widget": WIDGET_KEY,
        "methods": methods,
        "events": [],
    })
}

fn make_ready(view: &Entity<SessionView>, cx: &mut VisualTestContext, methods: &[&str]) {
    view.update(cx, |view, _| {
        let desktop = &mut view.desktop;
        let probe = desktop.ready(true).sends.remove(0);
        let applied = desktop.ui(&response(probe.request.request_id(), capabilities(methods)));
        let snapshot = applied.sends.into_iter().next().expect("get_snapshot");
        desktop.ui(&response(
            snapshot.request.request_id(),
            json!({"schema": SCHEMA, "sequence": 1, "state": {}}),
        ));
    });
}

struct Dialog {
    view: Entity<IntercomView>,
}

impl Render for Dialog {
    fn render(
        &mut self,
        _: &mut Window,
        _: &mut gpui_kit::Context<Self>,
    ) -> impl gpui_kit::IntoElement {
        self.view.clone().into_any_element()
    }
}

fn dialog(
    cx: &mut TestAppContext,
) -> (
    Entity<SessionView>,
    Entity<IntercomView>,
    &mut VisualTestContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    let mut session_slot = None;
    let mut view_slot = None;
    let (_root, cx) = cx.add_window_view(|window, cx| {
        let session = cx.new(|cx| {
            let mut view = SessionView::new(std::env::temp_dir(), None, window, cx, false);
            view.backend.started = true;
            view
        });
        let view = cx.new(|cx| IntercomView::new(session.clone(), window, cx));
        session_slot = Some(session.clone());
        view_slot = Some(view.clone());
        let dialog = cx.new(|_| Dialog { view: view.clone() });
        gpui_kit::base::Root::new(dialog, window, cx)
    });
    (session_slot.unwrap(), view_slot.unwrap(), cx)
}

fn occupy(session: &Entity<SessionView>, cx: &mut VisualTestContext) {
    session.update(cx, |session, _| {
        session
            .desktop
            .session()
            .issue(DesktopMethod::GetSnapshot)
            .unwrap();
    });
}

fn pump(session: &Entity<SessionView>, cx: &mut VisualTestContext) -> (String, DesktopMethod) {
    session.update(cx, |session, _| {
        session.desktop.session().abandon();
        let applied = session.desktop.intercom_pump();
        let send = applied.sends.into_iter().next().expect("one request");
        (send.request.request_id().to_string(), send.request.method())
    })
}

fn pump_link_payload(session: &Entity<SessionView>, cx: &mut VisualTestContext) -> (String, u64) {
    session.update(cx, |session, _| {
        session.desktop.session().abandon();
        let send = session
            .desktop
            .intercom_pump()
            .sends
            .into_iter()
            .next()
            .expect("link start request");
        assert_eq!(send.request.method(), DesktopMethod::IntercomLinkStart);
        (send.request.payload().to_string(), send.generation)
    })
}

fn pump_long(session: &Entity<SessionView>, cx: &mut VisualTestContext) -> (String, DesktopMethod) {
    session.update(cx, |session, _| {
        let applied = session.desktop.intercom_pump();
        let send = applied.sends.into_iter().next().expect("one long request");
        (send.request.request_id().to_string(), send.request.method())
    })
}

fn feed(session: &Entity<SessionView>, cx: &mut VisualTestContext, id: &str, data: Value) {
    session.update(cx, |session, cx| {
        let applied = session.desktop.intercom_apply(&response(id, data));
        session.apply_intercom(applied, cx);
    });
    cx.run_until_parked();
}

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    cx.run_until_parked();
}

fn bounds(selector: &'static str, cx: &mut VisualTestContext) -> Bounds<Pixels> {
    cx.debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is not drawn"))
}

fn inside(inner: Bounds<Pixels>, outer: Bounds<Pixels>) -> bool {
    inner.left() >= outer.left()
        && inner.right() <= outer.right()
        && inner.top() >= outer.top()
        && inner.bottom() <= outer.bottom()
}

#[gpui::test]
fn intercom_is_offered_only_on_a_local_tab_with_all_six_methods(cx: &mut TestAppContext) {
    let (all, cx) = rooted_tab(cx);
    make_ready(&all, cx, &METHODS);
    assert!(all.read_with(cx, |view, _| view.intercom_supported()));

    let (five, cx) = rooted_tab(cx);
    make_ready(&five, cx, &METHODS[..5]);
    assert!(!five.read_with(cx, |view, _| view.intercom_supported()));

    // Another machine's session never offers pairing this machine.
    let (remote, cx) = cx.add_window_view(|window, cx| {
        let at = crate::features::remote::SessionRef {
            machine: "ssh://me@studio".into(),
            machine_name: "studio".into(),
            session: "7".into(),
            title: "agent".into(),
        };
        let mut view = SessionView::new_remote(std::env::temp_dir(), at, window, cx);
        view.backend.started = true;
        view
    });
    make_ready(&remote, cx, &METHODS);
    assert!(
        remote.read_with(cx, |view, _| view.desktop.intercom_supported()),
        "the remote Shell did advertise the methods"
    );
    assert!(
        !remote.read_with(cx, |view, _| view.intercom_supported()),
        "a remote tab stays out of it"
    );
}

#[gpui::test]
fn show_code_renders_the_code_copy_address_words_and_enter_does_not_confirm(
    cx: &mut TestAppContext,
) {
    let (session, view, cx) = dialog(cx);
    make_ready(&session, cx, &METHODS);
    session.update(cx, |session, cx| session.open_intercom(cx));
    cx.run_until_parked();

    occupy(&session, cx);
    session.update(cx, |session, cx| {
        session.intercom_action(Action::StartPair, cx)
    });
    let (id, method) = pump(&session, cx);
    assert_eq!(method, DesktopMethod::IntercomPairStart);
    feed(
        &session,
        cx,
        &id,
        json!({
            "pairingId": "pair-1",
            "code": "K7Q2-SECRET",
            "expiresAt": 4_102_444_800_000u64,
            "serving": {"host": "192.168.1.20", "port": 8443},
            "linkHint": "studio.local:8443",
        }),
    );
    view.update(cx, |_, cx| cx.notify());
    draw(cx);
    assert!(cx.debug_bounds("intercom-code").is_some());
    assert!(cx.debug_bounds("intercom-dial-address").is_some());
    assert!(cx.debug_bounds("intercom-time-left").is_some());
    assert!(
        cx.debug_bounds("intercom-cancel-pairing").is_some(),
        "while waiting for the code, Cancel pairing is offered"
    );

    let copy = bounds("intercom-copy-code", cx).center();
    cx.simulate_click(copy, Modifiers::none());
    cx.run_until_parked();
    let copied = cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(copied.as_deref(), Some("K7Q2-SECRET"));

    // The waiting spinner row wraps in the panel at narrow widths and every
    // interface size too.
    for (rem, width) in [(12.8, 360.), (16., 380.), (24., 520.)] {
        cx.simulate_resize(size(px(width), px(820.)));
        cx.update(|_, cx| gpui_kit::component::Theme::global_mut(cx).font_size = px(rem));
        view.update(cx, |_, cx| cx.notify());
        draw(cx);
        let panel = bounds("intercom-panel", cx);
        let waiting = bounds("intercom-show-waiting", cx);
        assert!(
            inside(waiting, panel),
            "show-code waiting row clipped at {rem} px rem, {width} px window: {waiting:?} in {panel:?}"
        );
    }
    cx.simulate_resize(size(px(1000.), px(820.)));
    cx.update(|_, cx| gpui_kit::component::Theme::global_mut(cx).font_size = px(16.));
    view.update(cx, |_, cx| cx.notify());
    draw(cx);

    // Poll brings the three words and the requester.
    occupy(&session, cx);
    session.update(cx, |session, cx| session.intercom_poll(cx));
    let (id, method) = pump(&session, cx);
    assert_eq!(method, DesktopMethod::IntercomPairStatus);
    feed(
        &session,
        cx,
        &id,
        json!({
            "pairingId": "pair-1",
            "state": "confirming",
            "expiresAt": 4_102_444_800_000u64,
            "requester": "Ana's laptop",
            "words": ["amber", "river", "stone"],
        }),
    );
    view.update(cx, |_, cx| cx.notify());
    draw(cx);

    assert!(
        cx.debug_bounds("intercom-code").is_none(),
        "the redeemed code is no longer shown"
    );
    assert!(
        cx.debug_bounds("intercom-copy-code").is_none(),
        "the Copy button goes with the redeemed code"
    );
    assert!(
        cx.debug_bounds("intercom-dial-address").is_none(),
        "the address goes with the redeemed code"
    );
    assert!(
        cx.debug_bounds("intercom-words-question").is_some(),
        "the code side asks the same words question"
    );
    assert!(
        cx.debug_bounds("intercom-cancel-pairing").is_none(),
        "while Yes and No are shown, the extra Cancel pairing button is hidden"
    );
    let first = bounds("intercom-word-0", cx);
    let second = bounds("intercom-word-1", cx);
    let third = bounds("intercom-word-2", cx);
    assert!(first.left() < second.left() && second.left() < third.left());
    let yes = bounds("intercom-yes", cx);
    let no = bounds("intercom-no", cx);
    assert_eq!(yes.size.height, no.size.height, "No is as easy to reach");
    assert_eq!(yes.size.width, no.size.width, "No is as easy to reach");

    // Enter does not send a confirm by accident.
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    session.read_with(cx, |session, _| {
        assert!(matches!(
            session.intercom_screen(),
            Screen::ShowCode(data)
                if data.state == PairState::Confirming
                    && data.deciding.is_none()
                    && !data.confirmed
        ));
    });
    session.update(cx, |session, _| {
        assert!(session.desktop.session().pending().is_none());
    });

    // Narrow windows and all three interface sizes keep Yes, No and Close
    // inside the window.
    for (rem, width) in [(12.8, 420.), (16., 440.), (24., 560.)] {
        cx.simulate_resize(size(px(width), px(820.)));
        cx.update(|_, cx| gpui_kit::component::Theme::global_mut(cx).font_size = px(rem));
        view.update(cx, |_, cx| cx.notify());
        draw(cx);
        let window_bounds = Bounds::new(gpui_kit::point(px(0.), px(0.)), size(px(width), px(820.)));
        for selector in ["intercom-yes", "intercom-no", "intercom-close"] {
            let at = bounds(selector, cx);
            assert!(
                inside(at, window_bounds),
                "{selector} clipped at {rem} px rem, {width} px window: {at:?}"
            );
        }
    }

    // Closing the tab ends the dialog with a short explanation.
    session.update(cx, |session, cx| session.intercom_tab_closed(cx));
    view.update(cx, |_, cx| cx.notify());
    draw(cx);
    assert!(cx.debug_bounds("intercom-ended").is_some());
}

#[gpui::test]
fn link_waiting_offers_close_and_the_word_that_the_link_is_still_saved(cx: &mut TestAppContext) {
    let (session, view, cx) = dialog(cx);
    make_ready(&session, cx, &METHODS);
    session.update(cx, |session, cx| session.open_intercom(cx));
    occupy(&session, cx);
    session.update(cx, |session, cx| {
        session.intercom_action(Action::TypeCode, cx)
    });
    let (status_id, method) = pump(&session, cx);
    assert_eq!(method, DesktopMethod::IntercomStatus);
    feed(
        &session,
        cx,
        &status_id,
        json!({"on": true, "peers": [], "tailnet": [{"name": "Studio", "address": "100.64.0.2"}]}),
    );
    // Committing host:port fills the host and moves the port into Port.
    session.update(cx, |session, cx| {
        session.intercom_action(Action::SetLinkAddress("127.0.0.1:18555".into()), cx);
        session.intercom_action(Action::CommitLinkAddress, cx);
    });
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert_eq!(view.link_address_input_for_test(cx), "127.0.0.1");
        assert_eq!(view.port_input_for_test(cx), "18555");
    });
    session.update(cx, |session, cx| {
        session.intercom_action(Action::SelectTailnetDevice(0), cx);
        session.intercom_action(Action::SetLinkCode("K7Q2".into()), cx);
    });
    view.update_in(cx, |view, window, cx| {
        view.set_code_input_for_test("K7Q2", window, cx)
    });
    occupy(&session, cx);
    session.update(cx, |session, cx| {
        session.intercom_action(Action::StartLink, cx)
    });
    let (id, method) = pump(&session, cx);
    assert_eq!(method, DesktopMethod::IntercomLinkStart);
    feed(
        &session,
        cx,
        &id,
        json!({
            "linkId": "link-1",
            "words": ["amber", "river", "stone"],
            "peerName": "Studio",
        }),
    );
    view.update(cx, |_, cx| cx.notify());
    draw(cx);
    assert!(
        cx.debug_bounds("intercom-words-question").is_some(),
        "the typing side asks the same words question"
    );
    assert_eq!(
        view.read_with(cx, |view, cx| view.code_input_for_test(cx)),
        "",
        "the code leaves the field once accepted"
    );
    // Enter on the words screen does not send Yes either.
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    session.read_with(cx, |session, _| {
        assert!(matches!(
            session.intercom_screen(),
            Screen::LinkWords(data) if data.deciding.is_none()
        ));
    });
    let yes = bounds("intercom-yes", cx);
    assert!(yes.size.width > px(0.));
    // Yes is a shared-pipe button; its confirm uses the long slot. Drive it
    // directly so this headless tab has no transport to send the prompt on.
    session.update(cx, |session, _| {
        assert!(session.desktop.intercom_action(Action::LinkYes));
    });
    session.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    let (id, method) = pump_long(&session, cx);
    assert_eq!(method, DesktopMethod::IntercomLinkDecide);
    view.update(cx, |_, cx| cx.notify());
    draw(cx);
    assert!(cx.debug_bounds("intercom-link-close").is_some());
    assert!(cx.debug_bounds("intercom-link-waiting").is_some());
    assert!(cx.debug_bounds("intercom-yes").is_none());
    assert!(cx.debug_bounds("intercom-no").is_none());

    // The waiting text wraps inside the panel at narrow widths and every
    // interface size.
    for (rem, width) in [(12.8, 360.), (16., 380.), (24., 520.)] {
        cx.simulate_resize(size(px(width), px(820.)));
        cx.update(|_, cx| gpui_kit::component::Theme::global_mut(cx).font_size = px(rem));
        view.update(cx, |_, cx| cx.notify());
        draw(cx);
        let panel = bounds("intercom-panel", cx);
        let waiting = bounds("intercom-link-waiting", cx);
        let window_bounds = Bounds::new(gpui_kit::point(px(0.), px(0.)), size(px(width), px(820.)));
        assert!(
            inside(waiting, panel) && inside(panel, window_bounds),
            "waiting text clipped at {rem} px rem, {width} px window: {waiting:?} in {panel:?}"
        );
    }

    // Closing now keeps the confirm running; its result arrives as a notice.
    let before = cx.update(|window, cx| window.notifications(cx).len());
    view.update(cx, |view, cx| view.shutdown(cx));
    let answer = response(
        &id,
        json!({
            "state": "linked",
            "peerName": "Studio",
            "replaced": true,
            "message": "Linked, replacing the earlier link.",
        }),
    );
    session.update_in(cx, |session, window, cx| {
        session.handle_batch([Incoming::Ui(answer)], window, cx);
    });
    cx.run_until_parked();
    assert_eq!(
        cx.update(|window, cx| window.notifications(cx).len()),
        before + 1
    );
    session.read_with(cx, |session, _| {
        assert!(matches!(session.intercom_screen(), Screen::Closed));
    });
}

#[gpui::test]
fn confirmed_code_side_warns_and_offers_cancel_pairing(cx: &mut TestAppContext) {
    let (session, view, cx) = dialog(cx);
    make_ready(&session, cx, &METHODS);
    session.update(cx, |session, cx| session.open_intercom(cx));
    occupy(&session, cx);
    session.update(cx, |session, cx| {
        session.intercom_action(Action::StartPair, cx)
    });
    let (id, _) = pump(&session, cx);
    feed(
        &session,
        cx,
        &id,
        json!({
            "pairingId": "pair-1",
            "code": "K7Q2-SECRET",
            "expiresAt": 4_102_444_800_000u64,
            "serving": {"host": "192.168.1.20", "port": 8443},
            "linkHint": "studio.local:8443",
        }),
    );
    occupy(&session, cx);
    session.update(cx, |session, cx| session.intercom_poll(cx));
    let (id, _) = pump(&session, cx);
    feed(
        &session,
        cx,
        &id,
        json!({
            "pairingId": "pair-1",
            "state": "confirming",
            "expiresAt": 4_102_444_800_000u64,
            "requester": "Ana's laptop",
            "words": ["amber", "river", "stone"],
        }),
    );
    occupy(&session, cx);
    session.update(cx, |session, cx| {
        session.intercom_action(Action::PairYes, cx)
    });
    let (id, method) = pump(&session, cx);
    assert_eq!(method, DesktopMethod::IntercomPairDecide);
    feed(
        &session,
        cx,
        &id,
        json!({
            "pairingId": "pair-1",
            "state": "confirming",
            "expiresAt": 4_102_444_800_000u64,
            "requester": "Ana's laptop",
            "words": ["amber", "river", "stone"],
        }),
    );
    view.update(cx, |_, cx| cx.notify());
    draw(cx);
    assert!(cx.debug_bounds("intercom-cancel-warning").is_some());
    assert!(cx.debug_bounds("intercom-cancel-pairing").is_some());
    assert!(
        cx.debug_bounds("intercom-yes").is_none(),
        "the confirmed code side waits instead of offering Yes again"
    );
}

#[gpui::test]
fn outcome_notice_uses_the_server_message_alone_when_it_states_the_outcome(
    cx: &mut TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::shared::language::use_for_test("en", cx);
        let linked = Outcome {
            kind: OutcomeKind::Linked,
            message: Some("Linked to jeremy-pc.".into()),
            replaced: false,
            peer_name: Some("jeremy-pc".into()),
            back: None,
        };
        assert_eq!(
            crate::features::intercom::outcome_notice(cx, &linked),
            "Linked to jeremy-pc."
        );
        let replaced = Outcome {
            kind: OutcomeKind::Linked,
            message: Some(
                "Linked to jeremy-pc (it replaced the earlier link of that name).".into(),
            ),
            replaced: true,
            peer_name: Some("jeremy-pc".into()),
            back: None,
        };
        assert_eq!(
            crate::features::intercom::outcome_notice(cx, &replaced),
            "Linked to jeremy-pc (it replaced the earlier link of that name)."
        );
        let rejected = Outcome {
            kind: OutcomeKind::Rejected,
            message: Some("The other owner said no.".into()),
            replaced: false,
            peer_name: None,
            back: None,
        };
        assert_eq!(
            crate::features::intercom::outcome_notice(cx, &rejected),
            "Rejected: The other owner said no."
        );
    });
}

#[gpui::test]
fn the_port_field_fits_five_digits_at_every_interface_size(cx: &mut TestAppContext) {
    let (session, view, cx) = dialog(cx);
    make_ready(&session, cx, &METHODS);
    session.update(cx, |session, cx| session.open_intercom(cx));
    occupy(&session, cx);
    session.update(cx, |session, cx| {
        session.intercom_action(Action::TypeCode, cx)
    });
    let (id, _) = pump(&session, cx);
    feed(
        &session,
        cx,
        &id,
        json!({"on": true, "peers": [], "tailnet": []}),
    );
    view.update(cx, |_, cx| cx.notify());
    for (rem, width) in [(12.8, 420.), (16., 440.), (24., 560.)] {
        cx.simulate_resize(size(px(width), px(820.)));
        cx.update(|_, cx| gpui_kit::component::Theme::global_mut(cx).font_size = px(rem));
        view.update(cx, |_, cx| cx.notify());
        draw(cx);
        let field = bounds("intercom-port-field", cx);
        let text_width = cx.update(|window, _| {
            let size = window.rem_size();
            let run = window.text_style().to_run(5);
            window
                .text_system()
                .shape_line("18555".into(), size, &[run], None)
                .width
        });
        let padding = px(56. * rem / 16.);
        assert!(
            field.size.width >= text_width + padding,
            "port field too narrow at {rem} px rem: {:?} < {text_width:?} + {padding:?}",
            field.size.width
        );
    }
}

#[gpui::test]
fn typing_host_and_port_rewrites_only_on_blur_or_link(cx: &mut TestAppContext) {
    let (session, view, cx) = dialog(cx);
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    make_ready(&session, cx, &METHODS);
    session.update(cx, |session, cx| session.open_intercom(cx));
    occupy(&session, cx);
    session.update(cx, |session, cx| {
        session.intercom_action(Action::TypeCode, cx)
    });
    let (id, _) = pump(&session, cx);
    feed(
        &session,
        cx,
        &id,
        json!({"on": true, "peers": [], "tailnet": []}),
    );
    view.update(cx, |_, cx| cx.notify());
    draw(cx);

    let type_address = |text: &str, cx: &mut VisualTestContext| {
        let field = bounds("intercom-link-address-field", cx).center();
        cx.simulate_click(field, Modifiers::none());
        cx.run_until_parked();
        for ch in text.chars() {
            cx.simulate_input(&ch.to_string());
            cx.run_until_parked();
        }
    };

    // Typed one character at a time; nothing rewrites until blur.
    type_address("127.0.0.1:18555", cx);
    draw(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.link_address_input_for_test(cx), "127.0.0.1:18555");
        assert_eq!(view.port_input_for_test(cx), "8443");
    });
    cx.update(|window, cx| window.blur(cx));
    cx.run_until_parked();
    draw(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.link_address_input_for_test(cx), "127.0.0.1");
        assert_eq!(view.port_input_for_test(cx), "18555");
    });
    session.update(cx, |session, cx| {
        session.intercom_action(Action::SetLinkCode("K7Q2".into()), cx);
    });
    occupy(&session, cx);
    let link = bounds("intercom-link-start", cx).center();
    cx.simulate_click(link, Modifiers::none());
    cx.run_until_parked();
    let (payload, generation) = pump_link_payload(&session, cx);
    assert!(
        payload.contains("\"address\":\"127.0.0.1:18555\""),
        "address after blur: {payload}"
    );

    // A fresh form: typed one character at a time, then Link.
    session.update(cx, |session, _| {
        let _ = session
            .desktop
            .intercom_expire(generation, gentle_core::intercom::Failure::timeout("test"));
    });
    view.update(cx, |view, cx| view.shutdown(cx));
    session.update(cx, |session, cx| session.open_intercom(cx));
    occupy(&session, cx);
    session.update(cx, |session, cx| {
        session.intercom_action(Action::TypeCode, cx)
    });
    let (id, _) = pump(&session, cx);
    feed(
        &session,
        cx,
        &id,
        json!({"on": true, "peers": [], "tailnet": []}),
    );
    view.update(cx, |_, cx| cx.notify());
    draw(cx);
    session.update(cx, |session, cx| {
        session.intercom_action(Action::SetLinkPort("9999".into()), cx);
    });
    type_address("127.0.0.1:18555", cx);
    session.update(cx, |session, cx| {
        session.intercom_action(Action::SetLinkCode("K7Q2".into()), cx);
    });
    occupy(&session, cx);
    let link = bounds("intercom-link-start", cx).center();
    cx.simulate_click(link, Modifiers::none());
    cx.run_until_parked();
    let (payload, _) = pump_link_payload(&session, cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.link_address_input_for_test(cx), "127.0.0.1");
        assert_eq!(view.port_input_for_test(cx), "18555");
    });
    // The request carries the host:port with the address's port winning.
    assert!(
        payload.contains("\"address\":\"127.0.0.1:18555\""),
        "address before Link: {payload}"
    );
}

#[gpui::test]
fn closing_the_dialog_emits_close_for_the_window(cx: &mut TestAppContext) {
    let (session, view, cx) = dialog(cx);
    make_ready(&session, cx, &METHODS);
    session.update(cx, |session, cx| session.open_intercom(cx));
    cx.run_until_parked();
    draw(cx);
    let close = bounds("intercom-close", cx).center();
    let closed = Rc::new(Cell::new(0));
    let count = closed.clone();
    let subscription = cx.cx.update(|cx| {
        cx.subscribe(&view, move |_, event: &IntercomEvent, _| {
            if matches!(event, IntercomEvent::Close) {
                count.set(count.get() + 1);
            }
        })
    });
    cx.simulate_click(close, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(closed.get(), 1);

    // A click outside the panel asks to close too; a click inside does not.
    let outside = gpui_kit::point(px(4.), px(4.));
    cx.simulate_click(outside, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(closed.get(), 2);
    let panel = bounds("intercom-panel", cx);
    let inside_panel = gpui_kit::point(panel.left() + px(8.), panel.top() + px(8.));
    cx.simulate_click(inside_panel, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(closed.get(), 2);
    drop(subscription);
}
