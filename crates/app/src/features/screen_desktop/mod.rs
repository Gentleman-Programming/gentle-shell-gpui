//! Desktop control: the one app-wide grant that lets an agent's
//! `gentle-screen` input reach the user's apps, not only the ones it
//! launched. The grant lives only here, in the running app's memory, and
//! only the user gives it: the first input to one of their apps brings the
//! window forward and asks ([`request`]); a risky input asks again. Any
//! failure to ask, or to answer, is a refusal. The rules are
//! `gentle_core::screen_desktop`.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::mpsc::Sender;
use std::time::Instant;

use gentle_core::screen_desktop::{self as rules, Answer, End, Request, Session};
use gentle_core::screen_risk::Risk;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::ButtonVariant;
use gpui_kit::{AnyWindowHandle, App, BorrowAppContext as _, Global, SharedString, Window};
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
    /// Times are milliseconds since this, so a clock change can't stretch
    /// a grant.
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
                panic::disarm();
            });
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
    panic::disarm();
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
                    panic::disarm();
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
        self.started.elapsed().as_millis() as u64
    }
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
/// when it needs a grant or a confirmation.
pub fn request(request: Value, reply: Sender<Value>, window: &mut Window, cx: &mut App) {
    match serde_json::from_value::<Request>(request) {
        Ok(request) => decide(request, reply, window, cx),
        Err(e) => {
            let _ = reply.send(gentle_core::screen::error("bad_request", e.to_string()));
        }
    }
}

fn decide(request: Request, reply: Sender<Value>, window: &mut Window, cx: &mut App) {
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
            ask_grant(window, cx, move |granted, window, cx| {
                if !granted {
                    let _ = reply.send(declined());
                    return;
                }
                grant(window, cx);
                // Granted: the same input may still need its confirmation,
                // asked once this dialog is gone.
                let (request, reply) = (request.clone(), reply.clone());
                window.defer(cx, move |window, cx| decide(request, reply, window, cx));
            });
        }
        Answer::Confirm { epoch, risk } => {
            let app = match &request {
                Request::Authorize { app, .. } => app.name.clone(),
                Request::Holds { .. } => String::new(),
            };
            bring_forward(window, cx);
            confirm_risk(window, cx, &risk, &app, move |allowed, _, cx| {
                let control = cx.global::<DesktopControl>();
                // The grant may have ended while the user read the question.
                let answer = if !allowed {
                    declined()
                } else if control.session.holds(epoch, control.now_ms()) {
                    rules::reply(&Answer::Allow { epoch })
                } else {
                    rules::reply(&rules::answer(
                        &control.session,
                        control.now_ms(),
                        std::process::id(),
                        &Request::Holds { epoch },
                    ))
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

fn bring_forward(window: &mut Window, cx: &mut App) {
    window.activate_window();
    cx.activate(true);
}

/// Open an alert and call `answered` once with whether the user chose OK;
/// Cancel, Esc and a click outside are no.
fn ask(
    window: &mut Window,
    cx: &mut App,
    text: [SharedString; 4],
    danger: bool,
    answered: impl Fn(bool, &mut Window, &mut App) + 'static,
) {
    let answered = Rc::new(answered);
    let yes = Rc::new(Cell::new(false));
    window.open_alert_dialog(cx, move |alert, _, _| {
        let (on_ok, on_close, answered) = (yes.clone(), yes.clone(), answered.clone());
        let [title, description, ok, cancel] = text.clone();
        alert
            .title(title)
            .description(description)
            .ok_text(ok)
            .cancel_text(cancel)
            .ok_variant(if danger {
                ButtonVariant::Danger
            } else {
                ButtonVariant::Primary
            })
            .show_cancel(true)
            .on_ok(move |_, _, _| {
                on_ok.set(true);
                true
            })
            .on_close(move |_, window, cx| answered(on_close.get(), window, cx))
    });
}

fn ask_grant(
    window: &mut Window,
    cx: &mut App,
    answered: impl Fn(bool, &mut Window, &mut App) + 'static,
) {
    // The text names the stop shortcut as the keymap has it now; with none
    // that works from other apps it says so instead of promising one.
    let description = if panic::is_set(cx) {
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
    ask(window, cx, text, false, answered);
}

fn confirm_risk(
    window: &mut Window,
    cx: &mut App,
    risk: &Risk,
    app: &str,
    answered: impl Fn(bool, &mut Window, &mut App) + 'static,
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
        Risk::Unreadable => (language::text(cx, "screen_desktop.risk.unreadable"), ""),
    };
    let description = sentence.replace("{app}", app).replace("{label}", label);
    let text = [
        language::text(cx, "screen_desktop.risk.title").into(),
        description.into(),
        language::text(cx, "screen_desktop.risk.allow").into(),
        language::text(cx, "screen_desktop.risk.deny").into(),
    ];
    ask(window, cx, text, true, answered);
}
