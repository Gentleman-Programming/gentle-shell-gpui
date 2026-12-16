//! Mouse and keyboard input from `gentle-screen` to any app it didn't
//! launch needs the app-wide grant. Only the user grants control, with a
//! click, and only in the running app's memory. The first such input brings
//! the window forward and asks ([`request`]); a detected risk can require
//! confirmation too. Failure to ask or answer is a refusal. See
//! `gentle_core::screen_desktop`.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gentle_core::screen_desktop::{self as rules, Answer, Clock, End, Request, Session};
use gentle_core::screen_risk::Risk;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::{
    AnyWindowHandle, App, BorrowAppContext as _, ClickEvent, FocusHandle, Global,
    InteractiveElement as _, ParentElement as _, SharedString, Styled as _, Window, div,
};
use serde_json::Value;

use crate::shared::language;

mod indicator;
mod notice;
mod panic;

pub use notice::title_button;
pub(crate) use panic::keymap_changed;

/// The stop shortcut pressed inside the app (the keymap's action): the
/// same panic stop the watcher gives from other apps.
pub(crate) fn stop_pressed(cx: &mut App) {
    if active(cx) {
        end(End::Panic, cx);
    }
}

struct DesktopControl {
    session: Session,
    /// Grant times are its session time: the monotonic time since `started`
    /// or the wall clock, whichever ran more, so neither sleep nor a clock
    /// change can stretch a grant.
    clock: Clock,
    started: Instant,
    /// The main window, where the notice shows while a grant is on.
    window: Option<AnyWindowHandle>,
    /// Whether the once-a-second expiry check runs.
    ticking: bool,
    /// Notices shown so far, so each hides after its own ten seconds.
    notices: u64,
    /// The risk question asked under the current grant, in its window, and
    /// how to take it down unanswered: the grant's end settles it.
    question: Option<(AnyWindowHandle, Settle)>,
}

/// Takes a question down unanswered, if it is still open.
type Settle = Rc<dyn Fn(&mut Window, &mut App)>;

/// Who waits for one request's answer: where it goes, until when, and a
/// channel that closes when the requester disconnects.
pub struct Requester {
    pub reply: Sender<Value>,
    /// The requester's own deadline, never rebuilt from a wait.
    pub deadline: Instant,
    pub gone: async_channel::Receiver<()>,
}

impl Requester {
    /// Nobody waits for the answer any more.
    fn left(&self, now: Instant) -> bool {
        now >= self.deadline || self.gone.is_closed()
    }
}

impl Global for DesktopControl {}

pub fn init(cx: &mut App) {
    cx.set_global(DesktopControl {
        session: Session::default(),
        clock: Clock::new(0, wall_ms()),
        started: Instant::now(),
        window: None,
        ticking: false,
        notices: 0,
        question: None,
    });
    #[cfg(not(target_os = "linux"))]
    cx.observe_displays(|event, cx| {
        use gpui_kit::{DisplayChanges, DisplayEvent};
        if matches!(event, DisplayEvent::Changed { changes, .. } if !changes.contains(DisplayChanges::BOUNDS)) {
            return;
        }
        if active(cx) {
            indicator::show(cx);
        }
    })
    .detach();
    // The notice lives in one window: closing it ends the grant, so control
    // never runs unseen.
    cx.on_window_closed(|cx, closed| {
        let host = cx.global::<DesktopControl>().window;
        if host.is_some_and(|h| h.window_id() == closed) {
            cx.update_global::<DesktopControl, _>(|control, _| {
                control.session.end(End::Stopped);
                control.window = None;
            });
            dismiss_question(cx);
            panic::disarm(cx);
            indicator::close(cx);
        }
    })
    .detach();
}

/// Whether desktop control is on: the title bar shows its button then.
pub fn active(cx: &App) -> bool {
    // Absent where nothing set it up (a window built in a test): no control.
    cx.try_global::<DesktopControl>()
        .is_some_and(|control| control.session.is_active(control.now_ms()))
}

fn grant(window: &mut Window, cx: &mut App) {
    cx.update_global::<DesktopControl, _>(|control, _| {
        let now = control.now_ms();
        control.session.grant(now);
        control.window = Some(window.window_handle());
    });
    notice::show(window, cx);
    panic::arm(cx);
    indicator::show(
        cx,
        #[cfg(target_os = "linux")]
        window.scale_factor(),
    );
    // The title bar's button appears.
    cx.refresh_windows();
    tick(cx);
}

/// A grant for another feature's test: control on, nothing armed or shown.
#[cfg(test)]
pub(crate) fn grant_for_test(cx: &mut App) {
    if cx.try_global::<DesktopControl>().is_none() {
        init(cx);
    }
    cx.update_global::<DesktopControl, _>(|control, _| {
        let now = control.now_ms();
        control.session.grant(now);
    });
}

/// End the grant at once (Stop, panic) and take the notice down.
fn end(why: End, cx: &mut App) {
    cx.update_global::<DesktopControl, _>(|control, _| {
        control.session.end(why);
    });
    dismiss_question(cx);
    panic::disarm(cx);
    indicator::close(cx);
    notice::ended(cx);
}

fn set_yolo(on: bool, cx: &mut App) {
    cx.update_global::<DesktopControl, _>(|control, _| {
        let now = control.now_ms();
        control.session.set_yolo(on, now);
    });
    tick(cx);
}

/// Check once a second whether the grant or yolo mode ran out, closing the
/// notice when the grant did; it stops when neither is on.
fn tick(cx: &mut App) {
    if std::mem::replace(&mut cx.global_mut::<DesktopControl>().ticking, true) {
        return;
    }
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(1))
                .await;
            let go_on = cx.update(|cx| {
                let (active, yolo) = cx.update_global::<DesktopControl, _>(|control, _| {
                    let now = control.now_ms();
                    control.session.expire(now);
                    (control.session.is_active(now), control.session.yolo(now))
                });
                if !active {
                    dismiss_question(cx);
                    panic::disarm(cx);
                    indicator::close(cx);
                    notice::ended(cx);
                }
                let go_on = active || yolo;
                cx.global_mut::<DesktopControl>().ticking = go_on;
                go_on
            });
            if !go_on {
                break;
            }
        }
    })
    .detach();
}

/// The grant ended: take its risk question down (only that dialog), which
/// settles it as stopped, so the next request can ask.
fn dismiss_question(cx: &mut App) {
    if let Some((window, settle)) = cx.global_mut::<DesktopControl>().question.take() {
        // Deferred: the window may be the one handling this Stop.
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, cx| settle(window, cx));
        });
    }
}

impl DesktopControl {
    fn now_ms(&self) -> u64 {
        self.clock
            .now(self.started.elapsed().as_millis() as u64, wall_ms())
    }
}

fn wall_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

fn answer(request: &Request, cx: &App) -> Answer {
    let control = cx.global::<DesktopControl>();
    rules::answer(
        &control.session,
        control.now_ms(),
        std::process::id(),
        request,
    )
}

/// Answer one `gentle-screen` request in the main `window`, asking the user
/// when it needs a grant or a confirmation. A question still open when its
/// requester stops waiting (deadline or disconnect) closes unanswered.
pub fn request(request: Value, requester: Requester, window: &mut Window, cx: &mut App) {
    match serde_json::from_value::<Request>(request) {
        Ok(request) => decide(request, Rc::new(requester), window, cx),
        Err(e) => {
            let _ = requester
                .reply
                .send(gentle_core::screen::error("bad_request", e.to_string()));
        }
    }
}

fn decide(request: Request, requester: Rc<Requester>, window: &mut Window, cx: &mut App) {
    let reply = requester.reply.clone();
    // Nobody waits any more: refused before anything comes forward.
    if requester.left(cx.background_executor().now()) {
        let _ = reply.send(unanswered());
        return;
    }
    let answer = answer(&request, cx);
    let ask = matches!(answer, Answer::AskGrant | Answer::Confirm { .. });
    // One question at a time: an agent asking while the user answers
    // another is refused, never stacked.
    if ask && window.has_active_dialog(cx) {
        let _ = reply.send(gentle_core::screen::error(
            "declined",
            "the user is answering another question in the Gentle Shell app",
        ));
        return;
    }
    match answer {
        Answer::AskGrant => {
            bring_forward(window, cx);
            let waiting = requester.clone();
            ask_grant(
                window,
                cx,
                &requester,
                move |choice, window, cx| match choice {
                    Choice::Allow => {
                        grant(window, cx);
                        // Granted: the same input may still need its
                        // confirmation, asked once this dialog is gone.
                        let (request, requester) = (request.clone(), waiting.clone());
                        window.defer(cx, move |window, cx| decide(request, requester, window, cx));
                    }
                    Choice::Decline => {
                        // No more questions from agents for a while.
                        cx.update_global::<DesktopControl, _>(|control, _| {
                            let now = control.now_ms();
                            control.session.decline(now);
                        });
                        let _ = reply.send(declined());
                    }
                    Choice::Expired => {
                        let _ = reply.send(unanswered());
                    }
                },
            );
        }
        Answer::Confirm { epoch, risk } => {
            let app = match &request {
                Request::Authorize { app, .. } => app.name.clone(),
                Request::Holds { .. } => String::new(),
            };
            bring_forward(window, cx);
            let settle = confirm_risk(window, cx, &risk, &app, &requester, move |choice, _, cx| {
                let control = cx.global::<DesktopControl>();
                let holds = control.session.holds(epoch, control.now_ms());
                // The grant may have ended while the user read the question.
                let answer = match choice {
                    Choice::Decline => declined(),
                    Choice::Expired if holds => unanswered(),
                    Choice::Allow if holds => rules::reply(&Answer::Allow { epoch }),
                    Choice::Allow | Choice::Expired => rules::reply(&rules::answer(
                        &control.session,
                        control.now_ms(),
                        std::process::id(),
                        &Request::Holds { epoch },
                    )),
                };
                let _ = reply.send(answer);
            });
            cx.global_mut::<DesktopControl>().question = Some((window.window_handle(), settle));
        }
        answer => {
            let _ = reply.send(rules::reply(&answer));
        }
    }
}

fn declined() -> Value {
    gentle_core::screen::error("declined", "the user said no")
}

fn unanswered() -> Value {
    gentle_core::screen::error("declined", "the user didn't answer in time")
}

fn bring_forward(window: &mut Window, cx: &mut App) {
    window.activate_window();
    cx.activate(true);
}

/// How the user answered a question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Choice {
    /// A click on the allow button.
    Allow,
    /// A click on the other button, or Escape.
    Decline,
    /// Nobody waits for the answer any more, or its grant ended.
    Expired,
}

/// How long a question's buttons stay off after it opens: the window comes
/// forward on its own, so a click or a key meant for what was there must
/// not answer it.
const ARMS_AFTER: Duration = Duration::from_millis(700);

/// A press that counts as an answer: the pointer's, never a key's. Enter or
/// Space on a focused button is typing that landed here by accident.
fn clicked(event: &ClickEvent) -> bool {
    !matches!(event, ClickEvent::Keyboard(_))
}

/// Open an alert and call `answered` once: allow only with a click on its
/// button once [`ARMS_AFTER`] has passed (Enter does nothing), decline with
/// the other button or Escape, and [`Choice::Expired`] when its requester
/// stops waiting, when it closes by itself. Returns how to settle it that
/// way from outside (the grant's end).
fn ask(
    window: &mut Window,
    cx: &mut App,
    text: [SharedString; 4],
    danger: bool,
    requester: &Rc<Requester>,
    answered: impl Fn(Choice, &mut Window, &mut App) + 'static,
) -> Settle {
    let executor = cx.background_executor().clone();
    let opened = executor.now();
    let pending = Rc::new(Cell::new(true));
    // Settled while another dialog was over it: it closes once on top.
    let stale = Rc::new(Cell::new(false));
    // Its dialog's focus, set when it opens: a dialog opened over it takes
    // the focus, and closing that one gives it back.
    let ours: Rc<Cell<Option<FocusHandle>>> = Rc::default();
    let on_top = {
        let ours = ours.clone();
        move |window: &Window, cx: &App| {
            let handle = ours.take();
            let top = handle
                .as_ref()
                .is_none_or(|handle| handle.contains_focused(window, cx));
            ours.set(handle);
            top
        }
    };
    let answer = {
        let (pending, answered) = (pending.clone(), Rc::new(answered));
        Rc::new(move |choice: Choice, window: &mut Window, cx: &mut App| {
            if pending.replace(false) {
                answered(choice, window, cx);
            }
        })
    };
    let build = {
        let (answer, executor, waiting) = (answer.clone(), executor.clone(), requester.clone());
        let (stale, on_top) = (stale.clone(), on_top.clone());
        move |alert: gpui_kit::component::dialog::AlertDialog, window: &mut Window, cx: &mut App| {
            if stale.get() && on_top(window, cx) {
                stale.set(false);
                window.defer(cx, |window, cx| window.close_dialog(cx));
            }
            let [title, description, ok, cancel] = text.clone();
            let armed = executor.now() >= opened + ARMS_AFTER;
            let (on_allow, on_deny, on_escape) = (answer.clone(), answer.clone(), answer.clone());
            let clock = executor.clone();
            let waiting = waiting.clone();
            alert
                .title(title)
                .description(description)
                // Enter is the dialog's Confirm: it answers nothing.
                .on_ok(|_, _, _| false)
                .on_close(move |_, window, cx| on_escape(Choice::Decline, window, cx))
                .footer(
                    DialogFooter::new()
                        .justify_center()
                        .child(
                            div().debug_selector(|| "desktop-deny".into()).child(
                                Button::new("desktop-deny")
                                    .label(cancel)
                                    .disabled(!armed)
                                    .on_click(move |event, window, cx| {
                                        if clicked(event) {
                                            window.close_dialog(cx);
                                            on_deny(Choice::Decline, window, cx);
                                        }
                                    }),
                            ),
                        )
                        .child(
                            div().debug_selector(|| "desktop-allow".into()).child(
                                Button::new("desktop-allow")
                                    .with_variant(if danger {
                                        ButtonVariant::Danger
                                    } else {
                                        ButtonVariant::Primary
                                    })
                                    .label(ok)
                                    .disabled(!armed)
                                    .on_click(move |event, window, cx| {
                                        let now = clock.now();
                                        if !clicked(event) || now < opened + ARMS_AFTER {
                                            return;
                                        }
                                        window.close_dialog(cx);
                                        // Its requester gone, a yes grants nothing.
                                        let choice = if !waiting.left(now) {
                                            Choice::Allow
                                        } else {
                                            Choice::Expired
                                        };
                                        on_allow(choice, window, cx);
                                    }),
                            ),
                        ),
                )
        }
    };
    window.open_alert_dialog(cx, build);
    ours.set(window.focused(cx));
    // Draw the buttons on once they arm.
    let arming = executor.timer(ARMS_AFTER);
    window
        .spawn(cx, async move |cx| {
            arming.await;
            let _ = cx.update(|window, _| window.refresh());
        })
        .detach();
    // Unanswered: close only this question, now if it is on top.
    let settle: Settle = Rc::new(move |window: &mut Window, cx: &mut App| {
        if !pending.get() {
            return;
        }
        if on_top(window, cx) {
            window.close_dialog(cx);
        } else {
            stale.set(true);
        }
        answer(Choice::Expired, window, cx);
    });
    // Settle it when its requester stops waiting: at its deadline, or as
    // soon as it disconnects.
    let expiry = executor.timer(requester.deadline.saturating_duration_since(opened));
    let gone = requester.gone.clone();
    for wait in [
        Box::pin(expiry) as std::pin::Pin<Box<dyn std::future::Future<Output = ()>>>,
        Box::pin(async move {
            let _ = gone.recv().await;
        }),
    ] {
        let settle = settle.clone();
        window
            .spawn(cx, async move |cx| {
                wait.await;
                let _ = cx.update(|window, cx| settle(window, cx));
            })
            .detach();
    }
    settle
}

fn ask_grant(
    window: &mut Window,
    cx: &mut App,
    requester: &Rc<Requester>,
    answered: impl Fn(Choice, &mut Window, &mut App) + 'static,
) {
    // The text names the bound stop shortcut, conditionally (it is only
    // registered once granted), where it can work from other apps;
    // otherwise it says there is none.
    let description = if panic::will_work(cx) {
        language::text(cx, "screen_desktop.grant.description").replace("{keys}", &panic::label(cx))
    } else {
        language::text(cx, "screen_desktop.grant.description_no_shortcut")
    };
    let text = [
        language::text(cx, "screen_desktop.grant.title").into(),
        description.into(),
        language::text(cx, "screen_desktop.grant.allow").into(),
        language::text(cx, "screen_desktop.grant.deny").into(),
    ];
    ask(window, cx, text, false, requester, answered);
}

fn confirm_risk(
    window: &mut Window,
    cx: &mut App,
    risk: &Risk,
    app: &str,
    requester: &Rc<Requester>,
    answered: impl Fn(Choice, &mut Window, &mut App) + 'static,
) -> Settle {
    let (sentence, label) = match risk {
        Risk::Press { label, .. } => (
            language::text(cx, "screen_desktop.risk.press"),
            label.as_str(),
        ),
        Risk::DefaultButton { label } => (
            language::text(cx, "screen_desktop.risk.default_button"),
            label.as_str(),
        ),
        Risk::SendField { label } => (
            language::text(cx, "screen_desktop.risk.send_field"),
            label.as_str(),
        ),
        Risk::DeleteKey { keys } => (
            language::text(cx, "screen_desktop.risk.delete_key"),
            keys.as_str(),
        ),
        Risk::Unreadable => (language::text(cx, "screen_desktop.risk.unreadable"), ""),
    };
    let description = gentle_core::locale::fill(&sentence, &[("{app}", app), ("{label}", label)]);
    let text = [
        language::text(cx, "screen_desktop.risk.title").into(),
        description.into(),
        language::text(cx, "screen_desktop.risk.allow").into(),
        language::text(cx, "screen_desktop.risk.deny").into(),
    ];
    ask(window, cx, text, true, requester, answered)
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{Receiver, channel};
    use std::time::Duration;

    use gpui_kit::component::WindowExt as _;
    use gpui_kit::{
        AppContext as _, Context, InteractiveElement as _, IntoElement, Modifiers, Render,
        Styled as _, TestAppContext, VisualTestContext, Window, div,
    };
    use serde_json::{Value, json};

    struct Blank;

    impl Render for Blank {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    /// A main window with no grant, whose stop shortcut is unbound so a
    /// grant arms nothing in the OS.
    fn window(cx: &mut TestAppContext) -> &mut VisualTestContext {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            super::init(cx);
            crate::app::bind_keys_from(
                gentle_core::keymap::parse(
                    r#"{"bindings":[{"keys":"ctrl-alt-escape","action":null}]}"#,
                ),
                cx,
            );
        });
        let (_, cx) = cx.add_window_view(|window, cx| {
            let blank = cx.new(|_| Blank);
            gpui_kit::base::Root::new(blank, window, cx)
        });
        cx
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
    }

    /// A requester that waits `wait` and stays connected while `Waiting`
    /// lives; dropping it is the requester disconnecting.
    struct Waiting {
        answer: Receiver<Value>,
        _connected: async_channel::Sender<()>,
    }

    impl std::ops::Deref for Waiting {
        type Target = Receiver<Value>;
        fn deref(&self) -> &Receiver<Value> {
            &self.answer
        }
    }

    fn sends(request: Value, wait: Duration, cx: &mut VisualTestContext) -> Waiting {
        let (reply, answer) = channel();
        let (connected, gone) = async_channel::bounded(1);
        cx.update(|window, cx| {
            let deadline = cx.background_executor().now() + wait;
            let requester = super::Requester {
                reply,
                deadline,
                gone,
            };
            super::request(request, requester, window, cx)
        });
        Waiting {
            answer,
            _connected: connected,
        }
    }

    /// An agent asks to use Firefox; the requester waits `wait`.
    fn asks(wait: Duration, cx: &mut VisualTestContext) -> Waiting {
        let request =
            json!({"op": "authorize", "app": {"pid": 7, "id": "firefox", "name": "Firefox"}});
        let waiting = sends(request, wait, cx);
        draw(cx);
        waiting
    }

    fn click(selector: &'static str, cx: &mut VisualTestContext) {
        let at = cx.debug_bounds(selector).expect(selector).center();
        cx.simulate_click(at, Modifiers::none());
        draw(cx);
    }

    fn open(cx: &mut VisualTestContext) -> bool {
        cx.update(|window, cx| window.has_active_dialog(cx))
    }

    fn granted(cx: &mut VisualTestContext) -> bool {
        cx.update(|_, cx| super::active(cx))
    }

    /// The grant comes forward on its own while the user may be typing:
    /// Enter answers nothing, and the buttons take no click for their
    /// first 700 ms. Only a click after that grants.
    #[gpui::test]
    fn only_a_click_after_the_buttons_arm_grants_control(cx: &mut TestAppContext) {
        let cx = window(cx);
        let answer = asks(Duration::from_secs(120), cx);
        assert!(open(cx));
        cx.simulate_keystrokes("enter");
        draw(cx);
        assert!(open(cx), "Enter closed the question");
        assert!(!granted(cx));
        click("desktop-allow", cx);
        assert!(open(cx), "a click before the buttons armed answered");
        assert!(!granted(cx));
        assert!(answer.try_recv().is_err());
        cx.executor().advance_clock(super::ARMS_AFTER);
        draw(cx);
        click("desktop-allow", cx);
        assert!(!open(cx));
        assert!(granted(cx));
        let reply = answer.try_recv().unwrap();
        assert!(reply["ok"]["epoch"].is_u64(), "{reply}");
    }

    /// After "Don't allow" the next requests are refused at once, with no
    /// question pulling the window forward, for a minute.
    #[gpui::test]
    fn after_a_no_requests_are_refused_without_asking(cx: &mut TestAppContext) {
        let cx = window(cx);
        let answer = asks(Duration::from_secs(120), cx);
        cx.executor().advance_clock(super::ARMS_AFTER);
        draw(cx);
        click("desktop-deny", cx);
        assert!(!open(cx));
        assert_eq!(answer.try_recv().unwrap()["error"]["kind"], "declined");
        let again = asks(Duration::from_secs(120), cx);
        assert!(!open(cx), "asked again right after a no");
        let reply = again.try_recv().unwrap();
        assert_eq!(reply["error"]["kind"], "declined");
        assert_eq!(
            reply["error"]["message"],
            gentle_core::screen_desktop::DECLINED_RECENTLY
        );
    }

    /// Escape still says no.
    #[gpui::test]
    fn escape_declines(cx: &mut TestAppContext) {
        let cx = window(cx);
        let answer = asks(Duration::from_secs(120), cx);
        cx.simulate_keystrokes("escape");
        draw(cx);
        assert!(!open(cx));
        assert!(!granted(cx));
        assert_eq!(answer.try_recv().unwrap()["error"]["kind"], "declined");
    }

    /// A question nobody waits for any more closes by itself, so a later
    /// click can't grant control for a request already given up on.
    #[gpui::test]
    fn an_unanswered_question_closes_when_its_requester_gives_up(cx: &mut TestAppContext) {
        let cx = window(cx);
        let answer = asks(Duration::from_secs(5), cx);
        assert!(open(cx));
        cx.executor().advance_clock(Duration::from_secs(5));
        draw(cx);
        assert!(!open(cx), "the question outlived its request");
        assert!(!granted(cx));
        assert_eq!(answer.try_recv().unwrap()["error"]["kind"], "declined");
        // Unanswered is not a no: the next request asks again.
        let _again = asks(Duration::from_secs(5), cx);
        assert!(open(cx));
    }

    /// A requester that disconnects (its tool call was cancelled) takes its
    /// question down: a later click can't grant control for it.
    #[gpui::test]
    fn a_question_closes_when_its_requester_disconnects(cx: &mut TestAppContext) {
        let cx = window(cx);
        let Waiting { answer, _connected } = asks(Duration::from_secs(120), cx);
        cx.executor().advance_clock(super::ARMS_AFTER);
        draw(cx);
        assert!(open(cx));
        drop(_connected);
        draw(cx);
        assert!(!open(cx), "the question outlived its requester");
        assert!(!granted(cx));
        assert_eq!(answer.try_recv().unwrap()["error"]["kind"], "declined");
    }

    /// A request the app reaches only after its requester stopped waiting
    /// is refused at once: nothing comes forward and nothing asks.
    #[gpui::test]
    fn a_request_already_given_up_on_is_refused_without_asking(cx: &mut TestAppContext) {
        let cx = window(cx);
        let request =
            json!({"op": "authorize", "app": {"pid": 7, "id": "firefox", "name": "Firefox"}});
        // Checked before anything runs that could close a question again.
        let answer = sends(request, Duration::ZERO, cx);
        assert!(!open(cx), "asked for a request nobody waits for");
        assert!(!granted(cx));
        assert_eq!(answer.try_recv().unwrap()["error"]["kind"], "declined");
    }

    /// Granted, then a risky input asks; Stop ends the grant and takes that
    /// question down, settling it as stopped, so the next request can ask.
    #[gpui::test]
    fn stopping_control_dismisses_its_pending_risk_question(cx: &mut TestAppContext) {
        let cx = window(cx);
        let _grant = asks(Duration::from_secs(120), cx);
        cx.executor().advance_clock(super::ARMS_AFTER);
        draw(cx);
        click("desktop-allow", cx);
        assert!(granted(cx));
        let risky = json!({
            "op": "authorize",
            "app": {"pid": 7, "id": "firefox", "name": "Firefox"},
            "risk": {"kind": "unreadable"},
        });
        let answer = sends(risky, Duration::from_secs(120), cx);
        draw(cx);
        assert!(open(cx));
        cx.update(|_, cx| super::end(gentle_core::screen_desktop::End::Stopped, cx));
        draw(cx);
        assert!(!open(cx), "the risk question outlived its grant");
        assert_eq!(answer.try_recv().unwrap()["error"]["kind"], "stopped");
    }

    /// A dialog opened over a pending question (Quit) stays when the
    /// question expires; the expired question closes once it is on top.
    #[gpui::test]
    fn expiry_closes_its_own_question_not_one_opened_over_it(cx: &mut TestAppContext) {
        let cx = window(cx);
        let answer = asks(Duration::from_secs(5), cx);
        cx.update(|window, cx| {
            window.open_alert_dialog(cx, |alert, _, _| {
                alert.footer(div().debug_selector(|| "over".into()).size_4())
            })
        });
        draw(cx);
        assert!(cx.debug_bounds("over").is_some());
        cx.executor().advance_clock(Duration::from_secs(5));
        draw(cx);
        assert!(
            cx.debug_bounds("over").is_some(),
            "expiry closed the dialog over it"
        );
        assert_eq!(answer.try_recv().unwrap()["error"]["kind"], "declined");
        cx.update(|window, cx| window.close_dialog(cx));
        draw(cx);
        draw(cx);
        assert!(!open(cx), "the expired question stayed once on top");
        assert!(!granted(cx));
    }
}
