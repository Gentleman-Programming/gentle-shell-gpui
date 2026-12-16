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
    AnyWindowHandle, App, BorrowAppContext as _, ClickEvent, Global, InteractiveElement as _,
    ParentElement as _, SharedString, Styled as _, Window, div,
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

/// End the grant at once (Stop, panic) and take the notice down.
fn end(why: End, cx: &mut App) {
    cx.update_global::<DesktopControl, _>(|control, _| {
        control.session.end(why);
    });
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
/// when it needs a grant or a confirmation. Its requester waits `wait` more
/// at most: a question still open then closes unanswered.
pub fn request(
    request: Value,
    reply: Sender<Value>,
    wait: Duration,
    window: &mut Window,
    cx: &mut App,
) {
    match serde_json::from_value::<Request>(request) {
        Ok(request) => {
            let deadline = cx.background_executor().now() + wait;
            decide(request, reply, deadline, window, cx)
        }
        Err(e) => {
            let _ = reply.send(gentle_core::screen::error("bad_request", e.to_string()));
        }
    }
}

fn decide(
    request: Request,
    reply: Sender<Value>,
    deadline: Instant,
    window: &mut Window,
    cx: &mut App,
) {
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
            ask_grant(
                window,
                cx,
                deadline,
                move |choice, window, cx| match choice {
                    Choice::Allow => {
                        grant(window, cx);
                        // Granted: the same input may still need its
                        // confirmation, asked once this dialog is gone.
                        let (request, reply) = (request.clone(), reply.clone());
                        window.defer(cx, move |window, cx| {
                            decide(request, reply, deadline, window, cx)
                        });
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
            confirm_risk(window, cx, &risk, &app, deadline, move |choice, _, cx| {
                let control = cx.global::<DesktopControl>();
                // The grant may have ended while the user read the question.
                let answer = match choice {
                    Choice::Decline => declined(),
                    Choice::Expired => unanswered(),
                    Choice::Allow if control.session.holds(epoch, control.now_ms()) => {
                        rules::reply(&Answer::Allow { epoch })
                    }
                    Choice::Allow => rules::reply(&rules::answer(
                        &control.session,
                        control.now_ms(),
                        std::process::id(),
                        &Request::Holds { epoch },
                    )),
                };
                let _ = reply.send(answer);
            });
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
    /// Nobody waits for the answer any more.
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
/// the other button or Escape, and [`Choice::Expired`] at `deadline`, when
/// it closes by itself.
fn ask(
    window: &mut Window,
    cx: &mut App,
    text: [SharedString; 4],
    danger: bool,
    deadline: Instant,
    answered: impl Fn(Choice, &mut Window, &mut App) + 'static,
) {
    let executor = cx.background_executor().clone();
    let opened = executor.now();
    let pending = Rc::new(Cell::new(true));
    let answer = {
        let (pending, answered) = (pending.clone(), Rc::new(answered));
        Rc::new(move |choice: Choice, window: &mut Window, cx: &mut App| {
            if pending.replace(false) {
                answered(choice, window, cx);
            }
        })
    };
    let build = {
        let (answer, executor) = (answer.clone(), executor.clone());
        move |alert: gpui_kit::component::dialog::AlertDialog, _: &mut Window, _: &mut App| {
            let [title, description, ok, cancel] = text.clone();
            let armed = executor.now() >= opened + ARMS_AFTER;
            let (on_allow, on_deny, on_escape) = (answer.clone(), answer.clone(), answer.clone());
            let clock = executor.clone();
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
                                        let choice = if now < deadline {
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
    // Draw the buttons on once they arm.
    let arming = executor.timer(ARMS_AFTER);
    window
        .spawn(cx, async move |cx| {
            arming.await;
            let _ = cx.update(|window, _| window.refresh());
        })
        .detach();
    // Close the question unanswered when its requester stops waiting.
    let expiry = executor.timer(deadline.saturating_duration_since(opened));
    window
        .spawn(cx, async move |cx| {
            expiry.await;
            let _ = cx.update(|window, cx| {
                if pending.get() {
                    window.close_dialog(cx);
                    answer(Choice::Expired, window, cx);
                }
            });
        })
        .detach();
}

fn ask_grant(
    window: &mut Window,
    cx: &mut App,
    deadline: Instant,
    answered: impl Fn(Choice, &mut Window, &mut App) + 'static,
) {
    // The text names the stop shortcut only when it will work from other
    // apps once granted; otherwise it says there is none.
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
    ask(window, cx, text, false, deadline, answered);
}

fn confirm_risk(
    window: &mut Window,
    cx: &mut App,
    risk: &Risk,
    app: &str,
    deadline: Instant,
    answered: impl Fn(Choice, &mut Window, &mut App) + 'static,
) {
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
    ask(window, cx, text, true, deadline, answered);
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{Receiver, channel};
    use std::time::Duration;

    use gpui_kit::component::WindowExt as _;
    use gpui_kit::{
        AppContext as _, Context, IntoElement, Modifiers, Render, TestAppContext,
        VisualTestContext, Window, div,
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

    /// An agent asks to use Firefox; the requester waits `wait`.
    fn asks(wait: Duration, cx: &mut VisualTestContext) -> Receiver<Value> {
        let (reply, answer) = channel();
        let request =
            json!({"op": "authorize", "app": {"pid": 7, "id": "firefox", "name": "Firefox"}});
        cx.update(|window, cx| super::request(request, reply, wait, window, cx));
        draw(cx);
        answer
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
}
