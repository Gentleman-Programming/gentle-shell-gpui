//! Running one `gentle-screen` op: the launched-apps list, finding windows,
//! scaling captures, the input rule, and the JSON answer.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use gentle_core::screen::{
    Button, Launch, Mode, Op, Window, error, is_launched, matches, ok, parse_args, parse_keys,
    pick, reaches, verified_launches,
};
use gentle_core::screen_blocklist::AppIdentity;
use gentle_core::screen_desktop::type_pieces;
use gentle_core::screen_risk::{Risk, op_risk};
use serde_json::{Value, json};

use super::native;

/// `gentle-shell-gpui --screen <args>`: the exit code (1 for an error, 2
/// for bad arguments, 124 for a timeout).
pub fn run(args: Vec<String>) -> i32 {
    let op = match parse_args(&args) {
        Ok(op) => op,
        Err(usage) => {
            eprintln!("{usage}");
            return 2;
        }
    };
    let answer = answer(op).unwrap_or_else(|e| e);
    println!("{answer}");
    match answer["error"]["kind"].as_str() {
        None => 0,
        Some("timeout") => 124,
        Some(_) => 1,
    }
}

fn answer(op: Op) -> Result<Value, Value> {
    match op {
        Op::Windows { app, pid } => {
            let launched = Launched::load();
            let list: Vec<Value> = windows()?
                .into_iter()
                .filter(|w| matches(w, app.as_deref(), pid))
                .map(|w| describe(&w, &launched))
                .collect();
            Ok(ok(json!({ "windows": list })))
        }
        Op::Launch {
            command,
            cwd,
            app,
            wait,
        } => launch(command, cwd, app.as_deref(), wait.unwrap_or(20.)),
        Op::Screenshot { window, app, pid } => {
            if window.is_none() && app.is_none() && pid.is_none() {
                let png = native::capture_screen().map_err(|e| error("failed", e))?;
                // In the units `--screen` points use (points on macOS).
                return save(&png, native::screen_window().ok().as_ref());
            }
            let list = windows()?;
            let found = match window {
                Some(id) => list.iter().find(|w| w.id == id),
                None => pick(&list, app.as_deref(), pid),
            }
            .ok_or_else(|| error("not_found", "no such window (see `gentle-screen windows`)"))?;
            let png = native::capture_window(found).map_err(|e| error("failed", e))?;
            save(&png, Some(found))
        }
        Op::Quit { pid } => {
            if !Launched::load().launches.iter().any(|l| l.pid == pid) {
                return Err(error(
                    "not_allowed",
                    "gentle-screen only quits apps it launched",
                ));
            }
            if !kill(pid, false) {
                // Still tracked, so `quit` can try again.
                return Err(error("failed", format!("couldn't stop {pid}")));
            }
            let mut answer = json!({ "quit": pid });
            // Stopped all the same; its entry counts for nothing once it is gone.
            if let Err(e) = Launched::update(|list| list.retain(|l| l.pid != pid)) {
                answer["warning"] =
                    format!("{pid} stopped, but the launched-apps list wasn't updated: {e}").into();
            }
            Ok(ok(answer))
        }
        input => drive(input),
    }
}

fn windows() -> Result<Vec<Window>, Value> {
    native::windows().map_err(|e| error("failed", e))
}

fn describe(w: &Window, launched: &Launched) -> Value {
    json!({
        "window": w.id,
        "pid": w.pid,
        "app": w.app,
        "title": w.title,
        "x": w.x, "y": w.y, "width": w.width, "height": w.height,
        "launched": launched.contains(w.pid),
    })
}

/// Click, type, key or scroll. Input to an app `launch` started (or one of
/// its children) goes as it always has, in the background when the OS can
/// (`drive_launched`); any other app needs the user's desktop-control grant
/// and always goes through the front. The answer's `mode` says which.
fn drive(op: Op) -> Result<Value, Value> {
    let Some(id) = op.input_window() else {
        return drive_screen(op);
    };
    let list = windows()?;
    let w = list
        .iter()
        .find(|w| w.id == id)
        .ok_or_else(|| error("not_found", "no such window (see `gentle-screen windows`)"))?;
    let op = at_point(op, w);
    if Launched::load().contains(w.pid) {
        // Launched or not, input never reaches a blocked app.
        if let Some(refused) = blocked(&identity(w)) {
            return Err(refused);
        }
        return drive_launched(w, op);
    }
    if let Op::Scroll { dy, .. } = op {
        scroll_distance(dy)?;
    }
    let epoch = authorize(w, None)?;
    if !holds(epoch) {
        return Err(stopped());
    }
    native::input_ready().map_err(|e| error("permission", e))?;
    native::focus(w).map_err(|e| error("failed", e))?;
    // Input goes where the window is now, the same place just checked.
    let w = in_front(w, &op, epoch)?;
    // Risks the user confirmed during this op: the same one again (the
    // same button under a second click) doesn't ask twice.
    let mut approved = Vec::new();
    match op.clone() {
        Op::Click {
            x,
            y,
            button,
            count,
            ..
        } => {
            inside(&w, x, y)?;
            let w = cleared(&w, &op, epoch, &mut approved)?;
            let now = go_on(&w, Some((x, y)), epoch)?;
            // Moved since its risk was read: what is at the point now must
            // be cleared too, and the grant still hold after that read (a
            // Stop during it sends nothing). Sent where it was checked.
            if (now.x, now.y) != (w.x, w.y) {
                still_cleared(&now, &op, &approved)?;
                if !holds(epoch) {
                    return Err(stopped());
                }
            }
            // Each press goes only where the one before it went (the first
            // where it was just checked), and only to a control that is
            // still cleared: the pointer's arrival can reveal another, and
            // a press can open a dialog there.
            click_on(&now, x, y, button, count, |before| {
                before_press(
                    || {
                        let now = go_on(before, Some((x, y)), epoch)?;
                        if (now.x, now.y) == (before.x, before.y) {
                            Ok(now)
                        } else {
                            Err(changed())
                        }
                    },
                    |now| still_cleared(now, &op, &approved),
                    || holds(epoch),
                )
            })?;
        }
        // Text goes in short pieces, the grant checked before each; each
        // Return or Space in them is assessed against the focus the text
        // before it left (the last character can move it to a Send
        // button); paced typing (Windows) checks before each character.
        Op::Type {
            window,
            text,
            foreground,
        } => {
            for piece in type_pieces(&text) {
                for part in activations(piece, cfg!(target_os = "linux")) {
                    let part_op = Op::Type {
                        window,
                        text: part.to_string(),
                        foreground,
                    };
                    let w = cleared(&w, &part_op, epoch, &mut approved)?;
                    for one in sends(part, cfg!(windows)) {
                        go_on(&w, None, epoch)?;
                        native::type_text(&w, one).map_err(input_error)?;
                    }
                }
            }
        }
        // Each chord is assessed against the focus the chords before it
        // left (a Tab can move it to a Send button).
        Op::Key {
            window,
            keys,
            foreground,
        } => {
            let chords = parse_keys(&keys).map_err(input_error)?;
            for (chord, written) in chords.iter().zip(keys.split_whitespace()) {
                let chord_op = Op::Key {
                    window,
                    keys: written.to_string(),
                    foreground,
                };
                let w = cleared(&w, &chord_op, epoch, &mut approved)?;
                go_on(&w, None, epoch)?;
                native::key(&w, chord).map_err(input_error)?;
            }
        }
        // One notch at a time, so a Stop cuts a long scroll.
        Op::Scroll {
            x: Some(x),
            y: Some(y),
            dy,
            ..
        } => {
            inside(&w, x, y)?;
            let mut w = w;
            for step in scroll_steps(dy, cfg!(target_os = "linux")) {
                w = scroll_on(&w, x, y, step, |before| go_on(before, Some((x, y)), epoch))?;
            }
        }
        _ => {}
    }
    // Let the app react before the agent looks again.
    std::thread::sleep(Duration::from_millis(200));
    Ok(ok(json!({ "done": true, "mode": Mode::Foreground })))
}

/// Whether input at `at` (a point of `w`, as listed now) reaches `w`'s
/// app: the window the system finds at that point of the screen
/// (`window_at`) is its process's. A window the list leaves out (an
/// untitled one) covering the point would take the input instead, so
/// anything else, or a point nothing can be told at, is refused. Keys and
/// text (no point) need no lookup. A lookup that fails gives its reason,
/// so the caller reports it instead of a window that may not be there.
fn receives(
    w: &Window,
    at: Option<(f64, f64)>,
    window_at: impl Fn(f64, f64) -> Result<Window, String>,
) -> Result<bool, String> {
    match at {
        None => Ok(true),
        Some((x, y)) => window_at(w.x + x, w.y + y).map(|r| r.pid == w.pid),
    }
}

/// Right before each piece of input: the grant still holds and `w`'s app
/// is still in front (at the point, for a click or scroll), so a Stop or a
/// window that came forward meanwhile, such as Gentle Shell asking the user,
/// gets nothing. Gives `w` as listed now: input goes where it was checked.
fn go_on(w: &Window, at: Option<(f64, f64)>, epoch: u64) -> Result<Window, Value> {
    if !holds(epoch) {
        return Err(input_error(STOPPED.into()));
    }
    let now = windows()
        .ok()
        .filter(|now| reaches(now, w, at, at.is_none() && native::focused(w)))
        .and_then(|now| now.into_iter().find(|n| n.id == w.id))
        .ok_or_else(|| input_error(COVERED.into()))?;
    if at.is_none() {
        return Ok(now);
    }
    // The window that takes input at the point is the granted app's (the
    // list leaves untitled windows out). The lookup can wait on the app
    // there (macOS asks it), so the grant is checked again after it.
    if !receives(&now, at, native::window_at).map_err(|e| error("failed", e))? {
        return Err(input_error(COVERED.into()));
    }
    if !holds(epoch) {
        return Err(input_error(STOPPED.into()));
    }
    Ok(now)
}

/// Input to a window of an app `launch` started (its blocklist already
/// checked by the caller): no grant or risk check, exactly as before desktop
/// control existed. In the background when the OS can (macOS), else through
/// the front.
fn drive_launched(w: &Window, op: Op) -> Result<Value, Value> {
    native::input_ready().map_err(|e| error("permission", e))?;
    // `at_point` gave a scroll its point.
    if let Op::Click { x, y, .. }
    | Op::Scroll {
        x: Some(x),
        y: Some(y),
        ..
    } = op
    {
        inside(w, x, y)?;
    }
    let mode = if !op.foreground_only() && background(w, &op).map_err(|e| error("failed", e))? {
        Mode::Background
    } else {
        native::focus(w).map_err(|e| error("failed", e))?;
        foreground(w, op).map_err(|e| error("failed", e))?;
        Mode::Foreground
    };
    // Let the app react before the agent looks again.
    std::thread::sleep(Duration::from_millis(200));
    Ok(ok(json!({ "done": true, "mode": mode })))
}

/// The op without bringing the app forward: whether it was done.
#[cfg(target_os = "macos")]
fn background(w: &Window, op: &Op) -> Result<bool, String> {
    native::background(w, op)
}

/// Windows and Linux have no background path.
#[cfg(not(target_os = "macos"))]
fn background(_: &Window, _: &Op) -> Result<bool, String> {
    Ok(false)
}

/// The op through the front (its app brought forward first): events at the
/// window's place, the pointer moving to it.
fn foreground(w: &Window, op: Op) -> Result<(), String> {
    match op {
        Op::Click {
            x,
            y,
            button,
            count,
            ..
        } => native::click(w, x, y, button, count),
        Op::Type { text, .. } => native::type_text(w, &text),
        Op::Key { keys, .. } => {
            parse_keys(&keys).and_then(|chords| chords.iter().try_for_each(|c| native::key(w, c)))
        }
        Op::Scroll {
            x: Some(x),
            y: Some(y),
            dy,
            ..
        } => native::scroll(w, x, y, dy),
        _ => Ok(()),
    }
}

/// With `w` in front, read the risk of `op` (the readers ask the system for
/// the focused element or the one under a screen point, so the target must
/// be in front first): none, or one the user already confirmed during this
/// op, goes on; a new one asks the user. Asking brings Gentle Shell forward,
/// so the target is focused and checked again, and the control there must
/// still be the one confirmed. Gives the window as listed now.
fn cleared(w: &Window, op: &Op, epoch: u64, approved: &mut Vec<Risk>) -> Result<Window, Value> {
    // Nothing it could press with any focus (a click always may): no read.
    if op_risk(op, None, None).is_none() {
        return Ok(w.clone());
    }
    let Some(risk) = risk_at(w, op) else {
        return Ok(w.clone());
    };
    if approved.contains(&risk) {
        return Ok(w.clone());
    }
    if authorize(w, Some(risk.clone()))? != epoch {
        return Err(stopped());
    }
    approved.push(risk);
    native::focus(w).map_err(|e| error("failed", e))?;
    let now = in_front(w, op, epoch)?;
    still_cleared(&now, op, approved)?;
    Ok(now)
}

/// The control `op` would press on `w` (as listed now) is none the user
/// would be asked about, or one they confirmed.
fn still_cleared(w: &Window, op: &Op, approved: &[Risk]) -> Result<(), Value> {
    match risk_at(w, op) {
        Some(risk) if !approved.contains(&risk) => Err(changed()),
        _ => Ok(()),
    }
}

/// The risk of `op` on `w` as the reader sees it now. Judged on the whole
/// labels; only the reason's start travels.
fn risk_at(w: &Window, op: &Op) -> Option<Risk> {
    let (under, focus) = read_target(w, op);
    op_risk(op, under.as_deref(), focus.as_ref()).map(capped)
}

fn changed() -> Value {
    error(
        "changed",
        "what the input would press changed after it was checked or confirmed, so the rest wasn't sent; take a screenshot and try again",
    )
}

/// Send nothing unless the input would reach `w`'s app: after focusing
/// it, the window in front (at the click point, or of all for keys) must
/// be its app's, never another app or Gentle Shell asking the user
/// something. Window managers raise windows a moment later, so it looks
/// again for up to half a second. Gives the window as listed now.
fn in_front(w: &Window, op: &Op, epoch: u64) -> Result<Window, Value> {
    let at = match *op {
        Op::Click { x, y, .. } => Some((x, y)),
        Op::Scroll { x, y, .. } => Some((x.unwrap_or(w.width / 2.), y.unwrap_or(w.height / 2.))),
        _ => None,
    };
    for attempt in 0..5 {
        if !holds(epoch) {
            return Err(stopped());
        }
        let list = windows()?;
        // At a point, the window there must be the app's too (`receives`).
        if reaches(&list, w, at, at.is_none() && native::focused(w))
            && let Some(now) = list.into_iter().find(|n| n.id == w.id)
            && receives(&now, at, native::window_at).map_err(|e| error("failed", e))?
        {
            return Ok(now);
        }
        if attempt < 4 {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    Err(error(
        "covered",
        format!(
            "another window is in front of {} there, so nothing was sent; take a screenshot and try again",
            w.app
        ),
    ))
}

/// Click or scroll at a point of the whole screen (`--screen`): the taskbar,
/// the desktop, an icon, any window. Authorize the app under the point.
fn drive_screen(op: Op) -> Result<Value, Value> {
    let screen = native::screen_window().map_err(|e| error("failed", e))?;
    let op = at_point(op, &screen);
    let (x, y) = match op {
        Op::Click { x, y, .. }
        | Op::Scroll {
            x: Some(x),
            y: Some(y),
            ..
        } => (x, y),
        _ => {
            return Err(error(
                "bad_op",
                "only click and scroll take a point of the screen",
            ));
        }
    };
    inside(&screen, x, y)?;
    if let Op::Scroll { dy, .. } = op {
        scroll_distance(dy)?;
    }
    let owner = native::window_at(x, y).map_err(|e| error("failed", e))?;
    let epoch = authorize(&owner, None)?;
    native::input_ready().map_err(|e| error("permission", e))?;
    point_in_front(&owner, x, y, epoch)?;
    // The risk is read with the owner in front; confirming it brings
    // Gentle Shell forward. Either way, check the grant and the point again
    // after the read, and after a confirmation that the control there is
    // still the one confirmed.
    let risk_now = || op_risk(&op, read_target(&owner, &op).0.as_deref(), None).map(capped);
    let risk = risk_now();
    if let Some(risk) = &risk
        && authorize(&owner, Some(risk.clone()))? != epoch
    {
        return Err(stopped());
    }
    point_in_front(&owner, x, y, epoch)?;
    if let Some(risk) = &risk
        && risk_now().is_some_and(|now| now != *risk)
    {
        return Err(changed());
    }
    let approved: Vec<Risk> = risk.into_iter().collect();
    // Right before each send (each press, each scroll notch): the grant
    // holds and the owner is still the app at the point. The lookup can
    // wait on the app there (macOS asks it), so the grant is checked again
    // after it: a Stop meanwhile sends nothing.
    let go_on = || {
        if !holds(epoch) {
            Err(input_error(STOPPED.into()))
        } else if !native::window_at(x, y).is_ok_and(|now| now.pid == owner.pid) {
            Err(input_error(COVERED.into()))
        } else if !holds(epoch) {
            Err(input_error(STOPPED.into()))
        } else {
            Ok(())
        }
    };
    match op {
        Op::Click { button, count, .. } => {
            go_on()?;
            click_on(&screen, x, y, button, count, |screen| {
                before_press(
                    || go_on().map(|()| screen.clone()),
                    |_| still_cleared(&owner, &op, &approved),
                    || holds(epoch),
                )
            })?;
        }
        Op::Scroll { dy, .. } => {
            for step in scroll_steps(dy, cfg!(target_os = "linux")) {
                scroll_on(&screen, x, y, step, |screen| {
                    go_on().map(|()| screen.clone())
                })?;
            }
        }
        _ => {}
    }
    // Let the app react before the agent looks again.
    std::thread::sleep(Duration::from_millis(200));
    Ok(ok(json!({ "done": true, "mode": Mode::Foreground })))
}

/// A click of `count` presses on `w`. macOS moves the pointer there and
/// waits before the first press, and spaces the presses out, as a person's
/// double click, so before each press (the first included, after the
/// pointer arrived) `next` checks the grant and the target again and gives
/// the window to press on; a press always goes with its release. Elsewhere
/// the presses go in one send.
#[cfg(target_os = "macos")]
fn click_on(
    w: &Window,
    x: f64,
    y: f64,
    button: Button,
    count: u8,
    mut next: impl FnMut(&Window) -> Result<Window, Value>,
) -> Result<(), Value> {
    native::move_to(w, x, y, button).map_err(input_error)?;
    let mut at = w.clone();
    // A press cut short: the error says how many already went.
    for n in 1..=count.max(1) {
        at = next(&at).map_err(|e| partly_sent(e, n - 1))?;
        native::press(&at, x, y, button, n).map_err(|e| partly_sent(input_error(e), n - 1))?;
    }
    Ok(())
}

/// Right before each press of a click: `target` checks the grant and the
/// target and gives the window to press on. Then `reread` reads the
/// control there again: the pointer's arrival can reveal another control
/// before the first press, and a press can open a dialog before the next
/// (an uncleared risk is `changed`, never asked mid-click). The grant is
/// checked once more after that read: a Stop during it sends nothing.
fn before_press(
    target: impl FnOnce() -> Result<Window, Value>,
    reread: impl FnOnce(&Window) -> Result<(), Value>,
    holds: impl FnOnce() -> bool,
) -> Result<Window, Value> {
    let w = target()?;
    reread(&w)?;
    if !holds() {
        return Err(stopped());
    }
    Ok(w)
}

/// `e`, for an error after `sent` presses of a click already went: the
/// message and `sent` say so, so a retry doesn't add presses.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn partly_sent(mut e: Value, sent: u8) -> Value {
    if sent == 0 {
        return e;
    }
    let presses = if sent == 1 {
        "1 press of this click was".to_string()
    } else {
        format!("{sent} presses of this click were")
    };
    let message = format!(
        "{} ({presses} already sent)",
        e["error"]["message"].as_str().unwrap_or_default()
    );
    e["error"]["message"] = message.into();
    e["error"]["sent"] = sent.into();
    e
}

#[cfg(not(target_os = "macos"))]
fn click_on(
    w: &Window,
    x: f64,
    y: f64,
    button: Button,
    count: u8,
    _next: impl FnMut(&Window) -> Result<Window, Value>,
) -> Result<(), Value> {
    native::click(w, x, y, button, count).map_err(input_error)
}

/// One scroll notch of `dy` at `x`, `y` of `w`, after `next` checked the
/// grant and the target and gave the window as listed now. macOS moves the
/// pointer there first and posts the wheel event after a wait, so `next`
/// checks again between the two, and the window must not have moved (the
/// wheel goes where the pointer is). Gives the window it went to.
#[cfg(target_os = "macos")]
fn scroll_on(
    w: &Window,
    x: f64,
    y: f64,
    dy: f64,
    mut next: impl FnMut(&Window) -> Result<Window, Value>,
) -> Result<Window, Value> {
    let w = next(w)?;
    native::point_to(&w, x, y).map_err(input_error)?;
    let now = next(&w)?;
    if (now.x, now.y) != (w.x, w.y) {
        return Err(changed());
    }
    native::wheel(dy).map_err(input_error)?;
    Ok(now)
}

#[cfg(not(target_os = "macos"))]
fn scroll_on(
    w: &Window,
    x: f64,
    y: f64,
    dy: f64,
    mut next: impl FnMut(&Window) -> Result<Window, Value>,
) -> Result<Window, Value> {
    let w = next(w)?;
    native::scroll(&w, x, y, dy).map_err(input_error)?;
    Ok(w)
}

/// `op` with the point input goes to: a scroll without one at `w`'s
/// middle, and on X11 one whole pixel (`input_point`).
fn at_point(op: Op, w: &Window) -> Op {
    let whole = cfg!(target_os = "linux");
    match op {
        Op::Click {
            window,
            screen,
            x,
            y,
            button,
            count,
            foreground,
        } => {
            let (x, y) = input_point(x, y, whole);
            Op::Click {
                window,
                screen,
                x,
                y,
                button,
                count,
                foreground,
            }
        }
        Op::Scroll {
            window,
            screen,
            x,
            y,
            dy,
            foreground,
        } => {
            let (x, y) = input_point(x.unwrap_or(w.width / 2.), y.unwrap_or(w.height / 2.), whole);
            Op::Scroll {
                window,
                screen,
                x: Some(x),
                y: Some(y),
                dy,
                foreground,
            }
        }
        other => other,
    }
}

/// The point input lands on, converted once before any check: on X11 the
/// whole pixel XTEST moves the pointer to, so the bounds, the owner, the
/// risk and the delivery all see the same pixel. Elsewhere as given.
fn input_point(x: f64, y: f64, whole_pixels: bool) -> (f64, f64) {
    if whole_pixels {
        (x.round(), y.round())
    } else {
        (x, y)
    }
}

/// A scroll of `dy` as one wheel notch (100 px) per send, so the grant is
/// checked between them. Linux scrolls whole notches (at least one, as one
/// send did); elsewhere the remainder goes last, keeping the distance.
fn scroll_steps(dy: f64, whole_notches: bool) -> impl Iterator<Item = f64> {
    const NOTCH: f64 = 100.;
    let sign = if dy < 0. { -1. } else { 1. };
    let (notches, rest) = if whole_notches {
        ((dy.abs() / NOTCH).round().max(1.), 0.)
    } else {
        let notches = (dy.abs() / NOTCH).floor();
        (notches, dy.abs() - notches * NOTCH)
    };
    // A scroll of 0 still goes, once, as it did.
    (0..notches as u64)
        .map(move |_| sign * NOTCH)
        .chain((rest > 0. || notches == 0.).then_some(sign * rest))
}

/// The longest scroll one command sends, either way (100 notches): one that
/// couldn't finish within a grant is refused before any input goes.
const MAX_SCROLL: f64 = 10_000.;

/// A scroll distance the granted paths can send whole, or why not.
fn scroll_distance(dy: f64) -> Result<(), Value> {
    if dy.is_finite() && dy.abs() <= MAX_SCROLL {
        Ok(())
    } else {
        Err(error(
            "bad_op",
            format!(
                "a scroll of {dy} can't be sent: scroll at most {MAX_SCROLL} pixels either way per command"
            ),
        ))
    }
}

/// A piece of text as the parts each typing step assesses on its own:
/// each Return (and a carriage return where Linux sends it as Return) and
/// each Space is a part of its own, read against the focus the text
/// before it left; the ordinary text between them presses nothing, so it
/// goes without a read.
fn activations(piece: &str, cr_is_return: bool) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    for (at, c) in piece.char_indices() {
        if c == '\n' || c == ' ' || (cr_is_return && c == '\r') {
            if start < at {
                parts.push(&piece[start..at]);
            }
            start = at + c.len_utf8();
            parts.push(&piece[at..start]);
        }
    }
    if start < piece.len() {
        parts.push(&piece[start..]);
    }
    parts
}

/// What one native typing call sends of a piece: paced typing (Windows,
/// one character at a time with a pause) goes a character per call, so the
/// grant and focus are checked before each; elsewhere the whole piece.
fn sends(piece: &str, per_char: bool) -> Vec<&str> {
    if per_char {
        piece
            .char_indices()
            .map(|(at, c)| &piece[at..at + c.len_utf8()])
            .collect()
    } else {
        vec![piece]
    }
}

/// Focus `owner` and wait (up to half a second) until the window at the
/// screen point `x`, `y` is its app's: a window that came over the point
/// gets nothing.
fn point_in_front(owner: &Window, x: f64, y: f64, epoch: u64) -> Result<(), Value> {
    if !holds(epoch) {
        return Err(stopped());
    }
    let _ = native::focus(owner);
    for attempt in 0..5 {
        if !holds(epoch) {
            return Err(stopped());
        }
        if native::window_at(x, y).is_ok_and(|now| now.pid == owner.pid) {
            return Ok(());
        }
        if attempt < 4 {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    Err(input_error(COVERED.into()))
}

const STOPPED: &str = "desktop control ended";
const COVERED: &str = "another window came in front";

/// How long a grant check between pieces of input may wait for the app.
const HOLDS_WAIT: Duration = Duration::from_secs(2);

/// Require a positive answer for this exact grant, not just any JSON success.
fn holds(epoch: u64) -> bool {
    ask_app(&json!({ "op": "holds", "epoch": epoch }), HOLDS_WAIT)
        .is_ok_and(|answer| answer["ok"]["epoch"].as_u64() == Some(epoch))
}

fn stopped() -> Value {
    error(
        "stopped",
        "desktop control ended (Stop, panic or timeout) before this input finished; ask the user to grant it again",
    )
}

/// An input that failed: cut by the end of the grant, or by the OS.
fn input_error(e: String) -> Value {
    match e.as_str() {
        STOPPED => stopped(),
        COVERED => error(
            "covered",
            "another window came in front while sending, so the rest wasn't sent; take a screenshot and try again",
        ),
        _ => error("failed", e),
    }
}

/// Use the same target identity for the local blocklist and the grant request.
fn identity(w: &Window) -> AppIdentity {
    AppIdentity {
        pid: w.pid,
        id: native::app_id(w),
        name: w.app.clone(),
    }
}

/// Why input may never reach `app`: the blocklist, with the running Gentle
/// Shell known by its instance record's pid.
fn blocked(app: &AppIdentity) -> Option<Value> {
    let own = crate::platform::instance::screen_app_pid().unwrap_or(u32::MAX);
    gentle_core::screen_blocklist::blocked_reason(app, own)
        .map(|reason| error("blocked", format!("gentle-screen never drives {reason}")))
}

/// Check the blocklist, then ask the running app for the grant's epoch,
/// with the user's confirmation of `risk` when there is one.
fn authorize(w: &Window, risk: Option<gentle_core::screen_risk::Risk>) -> Result<u64, Value> {
    let app = identity(w);
    if let Some(refused) = blocked(&app) {
        return Err(refused);
    }
    let request = json!({ "op": "authorize", "app": app, "risk": risk });
    let wait = crate::platform::instance::SCREEN_WAIT + Duration::from_secs(5);
    granted(ask_app(&request, wait), &w.app)
}

/// What the accessibility reader sees where `op` lands on `w`: the element
/// under a click (a point of the screen: window-relative plus the window's
/// place, or a `--screen` point as is), the focused element for keys and text.
fn read_target(
    w: &Window,
    op: &Op,
) -> (
    Option<Vec<gentle_core::screen_risk::Element>>,
    Option<gentle_core::screen_risk::Focus>,
) {
    match *op {
        Op::Click {
            window: Some(_),
            x,
            y,
            ..
        } => (native::element_at(w, w.x + x, w.y + y), None),
        Op::Click {
            window: None, x, y, ..
        } => (native::element_at(w, x, y), None),
        Op::Type { .. } | Op::Key { .. } => (None, native::focused_in(w)),
        _ => (None, None),
    }
}

/// How much of a label reaches the app and its dialog: a field's value can
/// be a whole document.
const LABEL_CHARS: usize = 256;

fn capped(risk: gentle_core::screen_risk::Risk) -> gentle_core::screen_risk::Risk {
    use gentle_core::screen_risk::Risk;
    let cut = |mut label: String| {
        if let Some((at, _)) = label.char_indices().nth(LABEL_CHARS) {
            label.truncate(at);
        }
        label
    };
    match risk {
        Risk::Press { role, label } => Risk::Press {
            role,
            label: cut(label),
        },
        Risk::DefaultButton { label } => Risk::DefaultButton { label: cut(label) },
        Risk::SendField { label } => Risk::SendField { label: cut(label) },
        Risk::DeleteKey { keys } => Risk::DeleteKey { keys: cut(keys) },
        Risk::Unreadable => Risk::Unreadable,
    }
}

/// Missing app or permission is always a refusal. Preserve specific errors.
fn granted(answer: Result<Value, Value>, app: &str) -> Result<u64, Value> {
    match answer {
        Err(answer) if answer["error"]["kind"] != "not_granted" => Err(answer),
        Err(_) => Err(error(
            "not_allowed",
            format!("{app} requires an active desktop-control grant in Gentle Shell"),
        )),
        Ok(answer) => answer["ok"]["epoch"]
            .as_u64()
            .ok_or_else(|| error("failed", "the Gentle Shell app gave no grant")),
    }
}

/// One desktop-control request to the running app; an app that can't be
/// reached refuses like one with no grant.
fn ask_app(request: &Value, wait: Duration) -> Result<Value, Value> {
    match crate::platform::instance::screen(request, wait) {
        Ok(answer) if answer.get("ok").is_some() => Ok(answer),
        Ok(answer) => Err(answer),
        Err(e) => Err(error("not_granted", e)),
    }
}

fn inside(w: &Window, x: f64, y: f64) -> Result<(), Value> {
    if (0. ..w.width).contains(&x) && (0. ..w.height).contains(&y) {
        Ok(())
    } else {
        Err(error(
            "bad_op",
            format!(
                "{x},{y} is outside the window ({}×{}): use its screenshot's pixels",
                w.width, w.height
            ),
        ))
    }
}

/// Write `png` (a window's scaled to its size) to the temporary folder.
fn save(png: &[u8], window: Option<&Window>) -> Result<Value, Value> {
    let mut image = image::load_from_memory(png).map_err(|e| error("failed", e.to_string()))?;
    if let Some(w) = window {
        let (width, height) = (
            w.width.round().max(1.) as u32,
            w.height.round().max(1.) as u32,
        );
        if (image.width(), image.height()) != (width, height) {
            image = image.resize_exact(width, height, image::imageops::FilterType::Triangle);
        }
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let path =
        std::env::temp_dir().join(format!("gentle-screen-{}-{stamp}.png", std::process::id()));
    image
        .save_with_format(&path, image::ImageFormat::Png)
        .map_err(|e| error("failed", e.to_string()))?;
    Ok(ok(json!({
        "path": path,
        "width": image.width(),
        "height": image.height(),
        // The whole screen (id 0) is no window.
        "window": window.map(|w| w.id).filter(|id| *id != 0),
    })))
}

fn launch(
    command: Vec<String>,
    cwd: Option<String>,
    app: Option<&str>,
    wait: f64,
) -> Result<Value, Value> {
    let before: Vec<u64> = windows().unwrap_or_default().iter().map(|w| w.id).collect();
    // The launches recorded before this one began (see `launch_trees`).
    let snapshot = Launched::load().launches;
    let mut process = std::process::Command::new(&command[0]);
    process
        .args(&command[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(cwd) = cwd {
        process.current_dir(cwd);
    }
    detach(&mut process);
    let mut child = process
        .spawn()
        .map_err(|e| error("failed", format!("couldn't start {}: {e}", command[0])))?;
    let pid = child.id();
    let outcome = Launched::add(pid);
    // Gone before it could be dated: a command that handed off (`open -a`);
    // its window is still looked for, and its app recorded when found.
    let handed_off =
        matches!(outcome, Ok(false)) && child.try_wait().is_ok_and(|exit| exit.is_some());
    if let Err(e) = recorded(outcome)
        && !handed_off
    {
        // Untracked, it would take desktop control and `quit` couldn't stop
        // it: stop it as a refused launch does.
        let stuck = stop(&mut child, vec![(pid, true)]);
        let (left, groups) = cleanup_targets(&stuck, native::alive, group_members);
        return Err(error(
            "failed",
            unrecorded_message(&command[0], pid, &e, &left, &groups),
        ));
    }
    let until = Instant::now() + Duration::from_secs_f64(wait.clamp(1., 120.));
    while Instant::now() < until {
        std::thread::sleep(Duration::from_millis(250));
        let Ok(list) = native::windows() else {
            continue;
        };
        let (earlier, later) = launch_trees(&snapshot, &Launched::load().launches, pid);
        let found = list
            .into_iter()
            .find(|w| new_window(w, &before, pid, &earlier, &later, app, native::parent));
        if let Some(w) = found {
            // Never keep an app input may not reach, started or adopted.
            if let Some(mut refused) = blocked(&identity(&w)) {
                // Stop what it started too: its process group and the
                // window's process when it descends from it, never another
                // launch's app or one matched by name only. Only what is
                // seen gone leaves the list; the rest stays tracked, so
                // `quit` can try again, and only what `quit` accepts is
                // named for it.
                let stuck = stop(&mut child, to_stop(pid, w.pid, native::parent));
                let (left, groups) = cleanup_targets(&stuck, native::alive, group_members);
                let tracking = Launched::update(|list| after_refusal(list, pid, &left, started));
                let message = refusal_message(
                    refused["error"]["message"].as_str().unwrap_or_default(),
                    &left,
                    &groups,
                    &Launched::load().launches,
                    &tracking,
                );
                refused["error"]["message"] = message.into();
                return Err(refused);
            }
            // Matched by name only (the command handed off).
            if !Launched::load().contains(w.pid)
                && let Err(e) = recorded(Launched::add(w.pid))
            {
                return Err(error(
                    "failed",
                    format!(
                        "{}'s window {} opened, but its app couldn't be recorded as launched ({e}): input to it needs desktop control",
                        w.app, w.id
                    ),
                ));
            }
            let window = describe(&w, &Launched::load());
            return Ok(ok(json!({ "pid": pid, "window": window })));
        }
    }
    Err(error(
        "timeout",
        format!(
            "{} started (pid {pid}) but showed no window in {wait} s; `gentle-screen windows` lists them",
            command[0]
        ),
    ))
}

#[cfg(unix)]
fn detach(process: &mut std::process::Command) {
    use std::os::unix::process::CommandExt as _;
    // Its own process group: the agent's shell ending doesn't stop it.
    process.process_group(0);
}

#[cfg(windows)]
fn detach(process: &mut std::process::Command) {
    use std::os::windows::process::CommandExt as _;
    use windows::Win32::Foundation::{HANDLE_FLAG_INHERIT, HANDLE_FLAGS, SetHandleInformation};
    use windows::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    process.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    // Windows hands every inheritable handle to the new process, even with
    // its stdio set to null: without this, the app would keep a copy of the
    // pipes the agent's tool reads this answer from, and the tool (and its
    // Stop) would wait until that app exits. Unix closes them on exec.
    for std in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: plain Win32 calls on this process's own standard handles.
        unsafe {
            if let Ok(handle) = GetStdHandle(std) {
                let _ = SetHandleInformation(handle, HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0));
            }
        }
    }
}

/// Whether `w` is the launch's first new window: not listed `before`, and
/// from the process started (`launcher`) or a launch tracked before it
/// began (`earlier`: a single-instance app hands the request to its running
/// instance), or a child of one, or (when the command hands off, `open -a`)
/// from `app`. A window of a launch recorded after it began (`later`:
/// another command's, running at once) is that launch's, never this one's.
fn new_window(
    w: &Window,
    before: &[u64],
    launcher: u32,
    earlier: &[u32],
    later: &[u32],
    app: Option<&str>,
    parent: impl Fn(u32) -> Option<u32>,
) -> bool {
    !before.contains(&w.id)
        && (is_launched(w.pid, &[launcher], &parent)
            || (!is_launched(w.pid, later, &parent)
                && (is_launched(w.pid, earlier, &parent)
                    || app.is_some_and(|app| matches(w, Some(app), None)))))
}

/// The pids of the tracked launches `now`, other than this one
/// (`launcher`), split as `new_window` takes them: those already in
/// `snapshot` (recorded before this launch began, same pid and start
/// time) and those recorded since.
fn launch_trees(snapshot: &[Launch], now: &[Launch], launcher: u32) -> (Vec<u32>, Vec<u32>) {
    let (earlier, later): (Vec<&Launch>, Vec<&Launch>) = now
        .iter()
        .filter(|l| l.pid != launcher)
        .partition(|l| snapshot.contains(l));
    let pids = |list: Vec<&Launch>| list.iter().map(|l| l.pid).collect();
    (pids(earlier), pids(later))
}

/// The pids `quit` can stop of what a refused launch left running
/// (`stuck`: a pid, with `true` for the process group it leads): the pid
/// while it runs, and for a group its other live members, each by its own
/// pid (`quit` stops one pid, not the group; a gone leader can't be
/// tracked, and a bare group id is no target). Second, the groups still
/// running whose members couldn't be listed (`members` gave `None`): some
/// of it may run untracked, never a clean stop.
fn cleanup_targets(
    stuck: &[(u32, bool)],
    alive: impl Fn(u32) -> bool,
    members: impl Fn(u32) -> Option<Vec<u32>>,
) -> (Vec<u32>, Vec<u32>) {
    let mut left = Vec::new();
    let mut groups = Vec::new();
    for &(target, group) in stuck {
        let pids = if group {
            let leader = alive(target).then_some(target);
            match members(target) {
                // The leader first, then the rest of its group.
                Some(pids) => leader
                    .into_iter()
                    .chain(pids.into_iter().filter(|&p| p != target))
                    .collect(),
                None => {
                    groups.push(target);
                    leader.into_iter().collect()
                }
            }
        } else {
            vec![target]
        };
        for pid in pids {
            if !left.contains(&pid) {
                left.push(pid);
            }
        }
    }
    (left, groups)
}

/// The processes in the process group `leader` led (`launch` starts each
/// command in its own, see `detach`); `None` when they couldn't be listed.
#[cfg(unix)]
fn group_members(leader: u32) -> Option<Vec<u32>> {
    let out = std::process::Command::new("pgrep")
        .args(["-g", &leader.to_string()])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    match out.status.code() {
        Some(0) => Some(
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .filter_map(|line| line.trim().parse().ok())
                .collect(),
        ),
        // No process matched: the group is gone.
        Some(1) => Some(Vec::new()),
        _ => None,
    }
}

/// Windows stops the whole tree with its root (`kill`), and `running`
/// follows the root alone: no group outlives it here.
#[cfg(windows)]
fn group_members(_leader: u32) -> Option<Vec<u32>> {
    Some(Vec::new())
}

/// A refused launch's message (`refused`) with what it left running:
/// the pids of `left` in the launched list as it is now (`tracked`) are
/// named for `quit`; the rest of `left`, and each process group in
/// `groups` (running, its members unlisted), runs untracked.
fn refusal_message(
    refused: &str,
    left: &[u32],
    groups: &[u32],
    tracked: &[Launch],
    tracking: &Result<(), String>,
) -> String {
    let quits: Vec<String> = left
        .iter()
        .filter(|&&p| tracked.iter().any(|l| l.pid == p))
        .map(u32::to_string)
        .collect();
    let mut message = refused.to_string();
    if !quits.is_empty() {
        message += &format!(
            "; still running: {} (`gentle-screen quit <pid>` stops it)",
            quits.join(", ")
        );
    }
    if quits.len() < left.len() {
        message +=
            "; something it started still runs untracked, so `gentle-screen quit` can't stop it";
    }
    for group in groups {
        message += &format!(
            "; process group {group} still runs untracked (its processes couldn't be listed), so `gentle-screen quit` can't stop it"
        );
    }
    if let Err(e) = tracking {
        message += &format!(" (the launched-apps list wasn't updated: {e})");
    }
    message
}

/// Why a launch that couldn't record its process (`pid`, failing with
/// `e`) failed, after it tried to stop it: what still runs of it (`left`,
/// and the process groups in `groups`, their members unlisted) is
/// untracked.
fn unrecorded_message(command: &str, pid: u32, e: &str, left: &[u32], groups: &[u32]) -> String {
    let mut message =
        format!("{command} started (pid {pid}) but couldn't be recorded as launched ({e})");
    if left.is_empty() && groups.is_empty() {
        return message + ", so it was stopped";
    }
    let mut running: Vec<String> = left.iter().map(u32::to_string).collect();
    running.extend(groups.iter().map(|g| format!("process group {g}")));
    message += &format!(
        " and couldn't be stopped: {} still runs untracked, so input to it needs desktop control and `gentle-screen quit` can't stop it; retrying starts another instance",
        running.join(", ")
    );
    message
}

/// What a launch refused for its window stops: the process group it
/// started (`group`), and the window's process when it descends from that
/// launch (`parent` walks the tree). A window of another launch, or one
/// matched by name only, belongs to another app: never stopped.
fn to_stop(launcher: u32, owner: u32, parent: impl Fn(u32) -> Option<u32>) -> Vec<(u32, bool)> {
    let mut stop = vec![(launcher, true)];
    if owner != launcher && is_launched(owner, &[launcher], parent) {
        stop.push((owner, false));
    }
    stop
}

/// The launched list after a refused launch tried to stop what it started:
/// the launcher leaves it unless it is in `left` (still running), and what
/// else is left becomes tracked, so `quit` can stop it. Launches recorded
/// by others stay.
fn after_refusal(
    list: &mut Vec<Launch>,
    launcher: u32,
    left: &[u32],
    started: impl Fn(u32) -> Option<u64>,
) {
    list.retain(|l| l.pid != launcher || left.contains(&launcher));
    for &pid in left {
        // One it can't date stays untracked; the message says so.
        let _ = track(list, pid, &started);
    }
}

/// Records `pid` with its start time, once; a process the system can't
/// date (gone) is not kept. Whether `pid` is in the list now.
fn track(list: &mut Vec<Launch>, pid: u32, started: impl Fn(u32) -> Option<u64>) -> bool {
    if list.iter().any(|l| l.pid == pid) {
        return true;
    }
    let Some(started) = started(pid) else {
        return false;
    };
    list.push(Launch { pid, started });
    true
}

/// What a launch needs of `Launched::add`'s outcome: recorded, or why not
/// (a process the system can't date isn't).
fn recorded(outcome: Result<bool, String>) -> Result<(), String> {
    match outcome {
        Ok(true) => Ok(()),
        Ok(false) => Err("the system couldn't tell when it started".into()),
        Err(e) => Err(e),
    }
}

/// Whether `target` (with `group`, its process group) is gone within a
/// second of being told to stop: a process may ignore the request.
fn exited(child: &mut std::process::Child, target: u32, group: bool) -> bool {
    let until = Instant::now() + Duration::from_secs(1);
    loop {
        // The command's own process stays listed until this one reaps it.
        let _ = child.try_wait();
        if !running(target, group) {
            return true;
        }
        if Instant::now() >= until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Whether `pid` still runs, or with `group` any process of the group it
/// leads (Unix; Windows stops the whole tree with it).
fn running(pid: u32, group: bool) -> bool {
    #[cfg(unix)]
    if group {
        // Signal 0 sends nothing: it only tells whether the group exists.
        return std::process::Command::new("kill")
            .args(["-0", "--", &format!("-{pid}")])
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
    }
    #[cfg(windows)]
    let _ = group;
    native::alive(pid)
}

/// Tell each target (a pid, with `true` for the process group it leads) to
/// stop; the ones still running a second later.
fn stop(child: &mut std::process::Child, targets: Vec<(u32, bool)>) -> Vec<(u32, bool)> {
    targets
        .into_iter()
        .filter(|&(target, group)| {
            kill(target, group);
            !exited(child, target, group)
        })
        .collect()
}

/// Stop `pid` (with `group`, the process group it leads: `launch` starts
/// each command in its own, see `detach`). Whether it worked.
fn kill(pid: u32, group: bool) -> bool {
    #[cfg(unix)]
    let status = {
        let target = if group {
            format!("-{pid}")
        } else {
            pid.to_string()
        };
        std::process::Command::new("kill")
            .args(["--", &target])
            .status()
    };
    // `/T` takes the whole tree already.
    #[cfg(windows)]
    let status = {
        let _ = group;
        pi_rpc::command("taskkill")
            .args(["/PID", &pid.to_string(), "/T"])
            // Its `SUCCESS:` line would come before the JSON answer.
            .stdout(Stdio::null())
            .status()
    };
    status.is_ok_and(|s| s.success())
}

/// The apps `launch` started: input reaches them (and their children)
/// without a grant, and `quit` stops only them.
struct Launched {
    launches: Vec<Launch>,
}

impl Launched {
    fn path() -> Option<PathBuf> {
        Some(
            crate::shared::data_dir::app()?
                .join("screen")
                .join("launched.json"),
        )
    }

    /// The list, keeping only processes that still run and started when
    /// recorded.
    fn load() -> Self {
        Self {
            launches: Self::path()
                .map(|p| load_at(&p, started))
                .unwrap_or_default(),
        }
    }

    /// Change the list as it is now (see `update_at`); why it couldn't.
    fn update(change: impl FnOnce(&mut Vec<Launch>)) -> Result<(), String> {
        let path = Self::path().ok_or("no data folder for the launched-apps list")?;
        update_at(&path, started, change)
    }

    /// Records `pid` with its start time: whether it is recorded (a process
    /// the system can't date, gone or not, is not).
    fn add(pid: u32) -> Result<bool, String> {
        let mut recorded = false;
        Self::update(|list| recorded = track(list, pid, started))?;
        Ok(recorded)
    }

    fn contains(&self, pid: u32) -> bool {
        let pids: Vec<u32> = self.launches.iter().map(|l| l.pid).collect();
        is_launched(pid, &pids, native::parent)
    }
}

/// The launched list at `path`, verified with `started` (see `Launched::load`).
fn load_at(path: &Path, started: impl Fn(u32) -> Option<u64>) -> Vec<Launch> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    verified_launches(&text, started)
}

/// Apply `change` to the list at `path` as it is now and write it back,
/// one change at a time: `gentle-screen` commands run at once (a launch
/// waiting for its window, another launch, a `quit`), and each keeps what
/// the others wrote. The lock is a file of its own, so readers never wait
/// (Windows locks a locked file's contents). Without the lock nothing is
/// read or written: the error says why.
fn update_at(
    path: &Path,
    started: impl Fn(u32) -> Option<u64>,
    change: impl FnOnce(&mut Vec<Launch>),
) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let lock_path = path.with_extension("lock");
    let no_lock = |e: std::io::Error| format!("couldn't lock {}: {e}", lock_path.display());
    // Held until it is dropped, after the write.
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
        .map_err(no_lock)?;
    lock.lock().map_err(no_lock)?;
    // Only a missing list is an empty one: one that can't be read is never
    // replaced (the apps it holds would lose their place).
    let mut list = match std::fs::read_to_string(path) {
        Ok(text) => verified_launches(&text, started),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(format!("couldn't read {}: {e}", path.display())),
    };
    change(&mut list);
    // Written beside it and renamed over it, so a reader (`load`, without
    // the lock) sees the old list or the new one, never a partial one.
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    let text = serde_json::to_string(&list).unwrap_or_default();
    if let Err(e) = std::fs::write(&tmp, text).and_then(|()| std::fs::rename(&tmp, path)) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("couldn't write {}: {e}", path.display()));
    }
    Ok(())
}

/// When the running process `pid` started, in seconds since the epoch;
/// `None` also when the system won't say (sysinfo gives 0 then).
fn started(pid: u32) -> Option<u64> {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

    let pid = Pid::from_u32(pid);
    let mut system = System::new();
    system.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), ProcessRefreshKind::new());
    system
        .process(pid)
        .map(|p| p.start_time())
        .filter(|t| *t != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_grant_or_no_app_refuses_input_to_the_users_apps() {
        for answer in [
            error("not_granted", "desktop control is off"),
            error("not_granted", "the Gentle Shell app isn't running"),
        ] {
            let refused = granted(Err(answer), "Firefox").unwrap_err();
            assert_eq!(
                refused,
                error(
                    "not_allowed",
                    "Firefox requires an active desktop-control grant in Gentle Shell"
                )
            );
        }
    }

    #[test]
    fn other_refusals_pass_through_as_the_app_gave_them() {
        for kind in ["blocked", "declined", "stopped", "closed", "bad_request"] {
            let answer = error(kind, "why");
            assert_eq!(granted(Err(answer.clone()), "Firefox"), Err(answer));
        }
    }

    #[test]
    fn a_grant_gives_its_epoch_and_a_malformed_one_fails() {
        assert_eq!(granted(Ok(ok(json!({ "epoch": 3 }))), "Firefox"), Ok(3));
        let refused = granted(Ok(ok(json!({}))), "Firefox").unwrap_err();
        assert_eq!(refused["error"]["kind"], "failed");
    }

    #[test]
    fn the_whole_label_is_judged_but_only_its_start_travels() {
        use gentle_core::screen_risk::{Act, Element, Risk, Role, assess};
        // A risky word past the cut is still seen...
        let label = format!("{} Send", "ñ".repeat(10_000));
        let chain = [Element {
            role: Role::Button,
            label,
        }];
        let risk = assess(Act::Click(Some(&chain))).expect("risky");
        // ...and only the label's start reaches the app and its dialog.
        let Risk::Press { label, .. } = capped(risk) else {
            panic!("a press");
        };
        assert_eq!(label.chars().count(), LABEL_CHARS);
        assert_eq!(capped(Risk::Unreadable), Risk::Unreadable);
    }

    #[test]
    fn a_scroll_goes_one_notch_at_a_time_and_keeps_its_distance() {
        let steps = |dy, whole| scroll_steps(dy, whole).collect::<Vec<f64>>();
        // Linux sends whole notches (at least one), as one call did.
        assert_eq!(steps(300., true), [100., 100., 100.]);
        assert_eq!(steps(-120., true), [-100.]);
        assert_eq!(steps(160., true), [100., 100.]);
        assert_eq!(steps(30., true), [100.]);
        // Elsewhere the remainder goes last, so the total is what was asked.
        assert_eq!(steps(250., false), [100., 100., 50.]);
        assert_eq!(steps(-30., false), [-30.]);
        assert_eq!(steps(200., false), [100., 100.]);
        assert_eq!(steps(0., false), [0.]);
    }

    #[test]
    fn paced_typing_goes_one_character_per_send() {
        assert_eq!(sends("añ\nb", true), ["a", "ñ", "\n", "b"]);
        assert_eq!(sends("añ\nb", false), ["añ\nb"]);
    }

    #[test]
    fn an_x11_point_is_one_pixel_before_any_check() {
        // 99.75 is pixel 100 for ownership, risk and delivery alike, so a
        // window 100 wide doesn't take it.
        assert_eq!(input_point(99.75, 10.2, true), (100., 10.));
        assert_eq!(input_point(99., 10., true), (99., 10.));
        assert_eq!(input_point(99.75, 10.2, false), (99.75, 10.2));
    }

    #[test]
    fn a_refused_launch_stops_its_group_and_only_its_own_descendant_window() {
        // 41 descends from this launch (40); 77 from an earlier one (70).
        let parent = |pid| match pid {
            41 => Some(40),
            77 => Some(70),
            _ => Some(1),
        };
        // The window's process descends from the launch: both go.
        assert_eq!(to_stop(40, 41, parent), [(40, true), (41, false)]);
        // The launcher's own window: once.
        assert_eq!(to_stop(40, 40, parent), [(40, true)]);
        // Another launch's window, or one matched by name only: never.
        assert_eq!(to_stop(40, 77, parent), [(40, true)]);
        assert_eq!(to_stop(40, 90, parent), [(40, true)]);
    }

    #[test]
    fn a_refusal_drops_only_what_stopped_and_keeps_other_launches() {
        let started = |pid: u32| Some(u64::from(pid) * 10);
        let launch = |pid: u32| Launch {
            pid,
            started: u64::from(pid) * 10,
        };
        // Another launch (50) recorded meanwhile stays; the stopped one goes.
        let mut list = vec![launch(40), launch(50)];
        after_refusal(&mut list, 40, &[], started);
        assert_eq!(list, [launch(50)]);
        // What still runs stays tracked (the launcher), or becomes so (its
        // window's process), once.
        let mut list = vec![launch(40), launch(50)];
        after_refusal(&mut list, 40, &[40, 41, 50], started);
        assert_eq!(list, [launch(40), launch(50), launch(41)]);
        // A process the system can't date is not kept.
        let mut list = vec![launch(40)];
        after_refusal(&mut list, 40, &[41], |_| None);
        assert_eq!(list, []);
    }

    #[cfg(unix)]
    #[test]
    fn a_launch_that_ignores_the_stop_is_not_taken_for_gone() {
        use std::os::unix::process::CommandExt as _;
        let spawn = |script: &str| {
            std::process::Command::new("sh")
                .args(["-c", script])
                .process_group(0)
                .spawn()
                .unwrap()
        };
        let mut stubborn = spawn("trap '' TERM; sleep 5");
        let mut plain = spawn("sleep 5");
        // Let the shell set its trap.
        std::thread::sleep(Duration::from_millis(300));
        let (s, p) = (stubborn.id(), plain.id());
        assert!(kill(s, true) && kill(p, true));
        let stubborn_gone = exited(&mut stubborn, s, true);
        let plain_gone = exited(&mut plain, p, true);
        let _ = std::process::Command::new("kill")
            .args(["-KILL", "--", &format!("-{s}")])
            .status();
        let _ = stubborn.wait();
        assert!(!stubborn_gone, "a group that ignored the stop read as gone");
        assert!(plain_gone, "a stopped group read as running");
    }

    #[test]
    fn concurrent_changes_to_the_launched_list_all_survive() {
        let dir = std::env::temp_dir().join(format!("gs-screen-launched-{}", std::process::id()));
        let path = dir.join("launched.json");
        let started = |pid: u32| Some(u64::from(pid));
        // Each change re-reads the list under the lock: none is lost.
        let changes: Vec<_> = (1..=16u32)
            .map(|pid| {
                let path = path.clone();
                std::thread::spawn(move || {
                    update_at(&path, started, |list| {
                        list.push(Launch {
                            pid,
                            started: u64::from(pid),
                        });
                        // Widen the window a lost update needs.
                        std::thread::sleep(Duration::from_millis(5));
                    })
                    .unwrap();
                })
            })
            .collect();
        for change in changes {
            change.join().unwrap();
        }
        let mut pids: Vec<u32> = load_at(&path, started).iter().map(|l| l.pid).collect();
        pids.sort_unstable();
        // A removal keeps what others added meanwhile.
        update_at(&path, started, |list| list.retain(|l| l.pid != 3)).unwrap();
        let left = load_at(&path, started).len();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(pids, (1..=16).collect::<Vec<_>>());
        assert_eq!(left, 15);
    }

    #[test]
    fn a_click_cut_after_a_press_says_how_many_went() {
        let cut = partly_sent(changed(), 1);
        assert_eq!(cut["error"]["kind"], "changed");
        assert_eq!(cut["error"]["sent"], 1);
        let message = cut["error"]["message"].as_str().unwrap();
        assert!(
            message.starts_with(changed()["error"]["message"].as_str().unwrap())
                && message.ends_with("(1 press of this click was already sent)"),
            "{message}"
        );
        let cut = partly_sent(stopped(), 2);
        assert_eq!(cut["error"]["kind"], "stopped");
        assert_eq!(cut["error"]["sent"], 2);
        assert!(
            cut["error"]["message"]
                .as_str()
                .unwrap()
                .ends_with("(2 presses of this click were already sent)")
        );
        // Nothing sent yet: the error as it was.
        assert_eq!(partly_sent(stopped(), 0), stopped());
    }

    #[test]
    fn a_launch_finds_its_window_in_any_tracked_tree_but_stops_only_its_own() {
        // 40 is this launch; 70 an earlier one that 77 descends from (a
        // single-instance app that took the request).
        // 80 is a launch recorded after this one began (another command
        // running at once), 81 its child.
        let parent = |pid| match pid {
            41 => Some(40),
            77 => Some(70),
            81 => Some(80),
            _ => Some(1),
        };
        let window = |id, pid: u32| Window {
            id,
            pid,
            app: format!("App{pid}"),
            title: String::new(),
            x: 0.,
            y: 0.,
            width: 10.,
            height: 10.,
        };
        let (earlier, later) = ([70], [80]);
        let new = |w: &Window, app| new_window(w, &[5], 40, &earlier, &later, app, parent);
        assert!(new(&window(6, 41), None));
        assert!(new(&window(6, 77), None));
        // Its own pid counts even if the list couldn't record it.
        assert!(new_window(&window(6, 40), &[], 40, &[], &[], None, parent));
        // Listed before, or another app: not this launch's window.
        assert!(!new(&window(5, 41), None));
        assert!(!new(&window(6, 90), None));
        assert!(new(&window(6, 90), Some("App90")));
        // A launch recorded after this one began: its windows are its own,
        // named or not.
        assert!(!new(&window(6, 80), None));
        assert!(!new(&window(6, 81), None));
        assert!(!new(&window(6, 81), Some("App81")));
        // A refusal of the earlier launch's window stops only this launch.
        assert_eq!(to_stop(40, 77, parent), [(40, true)]);
    }

    #[test]
    fn launches_recorded_after_this_one_began_are_told_apart() {
        let launch = |pid: u32, started| Launch { pid, started };
        // Recorded before this launch (40) began: 70 and 60.
        let snapshot = [launch(70, 7), launch(60, 6)];
        // Now: 60 ended, 80 came, and 70's pid went to a new process.
        let now = [launch(70, 9), launch(40, 4), launch(80, 8)];
        assert_eq!(launch_trees(&snapshot, &now, 40), (vec![], vec![70, 80]));
        let now = [launch(70, 7), launch(40, 4), launch(80, 8)];
        assert_eq!(launch_trees(&snapshot, &now, 40), (vec![70], vec![80]));
    }

    #[test]
    fn every_press_reads_the_control_again_then_the_grant() {
        let w = Window {
            id: 6,
            pid: 40,
            app: "App".into(),
            title: String::new(),
            x: 0.,
            y: 0.,
            width: 10.,
            height: 10.,
        };
        let reads = std::cell::Cell::new(0);
        let read = |result: Result<(), Value>| {
            let reads = &reads;
            move |_: &Window| {
                reads.set(reads.get() + 1);
                result
            }
        };
        // The first press included (the pointer's arrival can reveal
        // another control): a risk nobody cleared is changed.
        let press = before_press(|| Ok(w.clone()), read(Err(changed())), || true);
        assert_eq!(press, Err(changed()));
        // Cleared, but the grant ended during the read: stopped.
        let press = before_press(|| Ok(w.clone()), read(Ok(())), || false);
        assert_eq!(press, Err(stopped()));
        // An unchanged neutral control, still granted: pressed where checked.
        let press = before_press(|| Ok(w.clone()), read(Ok(())), || true);
        assert_eq!(press, Ok(w.clone()));
        assert_eq!(reads.get(), 3);
        // A target that fails its check: nothing read.
        let press = before_press(|| Err(stopped()), read(Ok(())), || true);
        assert_eq!(press, Err(stopped()));
        assert_eq!(reads.get(), 3);
    }

    #[test]
    fn a_group_that_outlived_its_leader_is_left_by_its_live_members() {
        let alive = |pid| pid != 40;
        let members = |group| match group {
            40 => Some(vec![41, 42]),
            50 => Some(vec![50, 51]),
            _ => None,
        };
        // A live leader: its pid and the rest of its group, each of which
        // `quit` can check and stop.
        assert_eq!(
            cleanup_targets(&[(50, true)], alive, members),
            (vec![50, 51], vec![])
        );
        // A live leader whose group couldn't be listed: its pid, and the
        // group said to be untracked.
        assert_eq!(
            cleanup_targets(&[(60, true)], alive, members),
            (vec![60], vec![60])
        );
        // A group whose leader is gone: what still runs in it, once.
        assert_eq!(
            cleanup_targets(&[(40, true), (41, false)], alive, members),
            (vec![41, 42], vec![])
        );
        assert_eq!(
            cleanup_targets(&[(41, false)], alive, members),
            (vec![41], vec![])
        );
    }

    #[test]
    fn a_running_group_whose_members_cant_be_listed_is_never_a_clean_stop() {
        // The leader (40) is gone; its group still runs (it didn't stop),
        // but listing its members failed.
        let (left, groups) = cleanup_targets(&[(40, true)], |_| false, |_| None);
        assert_eq!((left.as_slice(), groups.as_slice()), (&[][..], &[40][..]));
        let message = refusal_message("Refused", &left, &groups, &[], &Ok(()));
        assert_eq!(
            message,
            "Refused; process group 40 still runs untracked (its processes couldn't be listed), so `gentle-screen quit` can't stop it"
        );
        // A group listed as empty ended meanwhile: nothing left.
        let gone = cleanup_targets(&[(40, true)], |_| false, |_| Some(vec![]));
        assert_eq!(gone, (vec![], vec![]));
    }

    #[test]
    fn a_refusal_names_for_quit_what_the_list_holds_even_if_its_update_failed() {
        let launch = |pid: u32| Launch { pid, started: 1 };
        // The update failed, but the launcher (40) was recorded at start and
        // still runs: `quit` accepts it, so it is named.
        let failed = Err("couldn't lock it".to_string());
        assert_eq!(
            refusal_message("Refused", &[40, 41], &[], &[launch(40)], &failed),
            "Refused; still running: 40 (`gentle-screen quit <pid>` stops it); something it started still runs untracked, so `gentle-screen quit` can't stop it (the launched-apps list wasn't updated: couldn't lock it)"
        );
        // All tracked: named, nothing untracked.
        assert_eq!(
            refusal_message("Refused", &[40], &[], &[launch(40)], &Ok(())),
            "Refused; still running: 40 (`gentle-screen quit <pid>` stops it)"
        );
        // Everything stopped: the refusal alone.
        assert_eq!(
            refusal_message("Refused", &[], &[], &[launch(50)], &Ok(())),
            "Refused"
        );
    }

    #[test]
    fn a_launch_it_couldnt_record_is_stopped_or_says_what_still_runs() {
        assert_eq!(
            unrecorded_message("app", 40, "disk full", &[], &[]),
            "app started (pid 40) but couldn't be recorded as launched (disk full), so it was stopped"
        );
        assert_eq!(
            unrecorded_message("app", 40, "disk full", &[41], &[40]),
            "app started (pid 40) but couldn't be recorded as launched (disk full) and couldn't be stopped: 41, process group 40 still runs untracked, so input to it needs desktop control and `gentle-screen quit` can't stop it; retrying starts another instance"
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_members_of_a_group_whose_leader_was_reaped_are_found() {
        use std::os::unix::process::CommandExt as _;
        // The leader waits on a child that ignores the stop.
        let mut leader = std::process::Command::new("sh")
            .args(["-c", "(trap '' TERM; exec sleep 5) & wait"])
            .process_group(0)
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let group = leader.id();
        assert!(kill(group, true));
        let _ = leader.wait();
        let still = running(group, true);
        let (left, groups) = cleanup_targets(&[(group, true)], native::alive, group_members);
        let _ = std::process::Command::new("kill")
            .args(["-KILL", "--", &format!("-{group}")])
            .status();
        assert!(still, "the stubborn member left the group");
        assert!(
            !left.is_empty() && !left.contains(&group) && groups.is_empty(),
            "{left:?} {groups:?}"
        );
    }

    #[test]
    fn a_reader_never_sees_the_launched_list_half_written() {
        let dir = std::env::temp_dir().join(format!("gs-screen-atomic-{}", std::process::id()));
        let path = dir.join("launched.json");
        let started = |pid: u32| Some(u64::from(pid));
        let fill = |list: &mut Vec<Launch>| {
            list.clear();
            list.extend((1..=300u32).map(|pid| Launch {
                pid,
                started: u64::from(pid),
            }));
        };
        update_at(&path, started, fill).unwrap();
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let reader = {
            let (path, done) = (path.clone(), std::sync::Arc::clone(&done));
            std::thread::spawn(move || {
                let mut torn = 0;
                while !done.load(std::sync::atomic::Ordering::Relaxed) {
                    let text = std::fs::read_to_string(&path).unwrap_or_default();
                    if serde_json::from_str::<Vec<Launch>>(&text).map_or(true, |l| l.len() != 300) {
                        torn += 1;
                    }
                }
                torn
            })
        };
        for _ in 0..300 {
            update_at(&path, started, fill).unwrap();
        }
        done.store(true, std::sync::atomic::Ordering::Relaxed);
        let torn = reader.join().unwrap();
        let left: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .filter(|name| name.ends_with(".tmp"))
            .collect();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(torn, 0, "reads saw an empty or partial list");
        assert!(left.is_empty(), "temporary files left: {left:?}");
    }

    #[test]
    fn the_launched_list_is_not_changed_without_its_lock() {
        let dir = std::env::temp_dir().join(format!("gs-screen-nolock-{}", std::process::id()));
        let path = dir.join("launched.json");
        let started = |pid: u32| Some(u64::from(pid));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, r#"[{"pid":1,"started":1}]"#).unwrap();
        // A folder where the lock goes: the lock can't be taken.
        std::fs::create_dir(path.with_extension("lock")).unwrap();
        let updated = update_at(&path, started, |list| {
            list.push(Launch { pid: 2, started: 2 });
        });
        let text = std::fs::read_to_string(&path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(text, r#"[{"pid":1,"started":1}]"#);
        assert!(updated.is_err_and(|e| e.starts_with("couldn't lock ")));
    }

    #[cfg(unix)]
    #[test]
    fn a_launched_list_that_cant_be_written_says_so() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = std::env::temp_dir().join(format!("gs-screen-readonly-{}", std::process::id()));
        let path = dir.join("launched.json");
        let started = |pid: u32| Some(u64::from(pid));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, "[]").unwrap();
        std::fs::write(path.with_extension("lock"), "").unwrap();
        // The list and its lock are writable; the folder takes no new file.
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        let updated = update_at(&path, started, |list| {
            list.push(Launch { pid: 2, started: 2 });
        });
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(text, "[]");
        assert!(
            updated
                .as_ref()
                .is_err_and(|e| e.starts_with("couldn't write ")),
            "{updated:?}"
        );
    }

    #[test]
    fn window_relative_input_goes_only_where_the_granted_app_receives_it() {
        let w = Window {
            id: 6,
            pid: 40,
            app: "App".into(),
            title: "Doc".into(),
            x: 100.,
            y: 50.,
            width: 300.,
            height: 200.,
        };
        let at = |pid: u32| {
            let seen = std::cell::Cell::new(None);
            let ok = receives(&w, Some((10., 20.)), |x, y| {
                seen.set(Some((x, y)));
                Ok(Window {
                    id: 9,
                    pid,
                    title: String::new(),
                    ..w.clone()
                })
            });
            (ok, seen.get())
        };
        // Its own app at the absolute point: goes.
        assert_eq!(at(40), (Ok(true), Some((110., 70.))));
        // An untitled window of another app over the point: refused.
        assert_eq!(at(77).0, Ok(false));
        // Nothing could be told there: the lookup's own reason comes back.
        assert_eq!(
            receives(&w, Some((10., 20.)), |_, _| Err("no".into())),
            Err("no".to_string())
        );
        // Keys and text have no point: nothing to look up.
        assert_eq!(receives(&w, None, |_, _| Err("no".into())), Ok(true));
    }

    #[test]
    fn a_scroll_distance_it_cant_finish_is_refused_before_input() {
        for dy in [250., -250., 0., MAX_SCROLL, -MAX_SCROLL] {
            assert_eq!(scroll_distance(dy), Ok(()), "{dy}");
        }
        for dy in [1e30, -1e30, MAX_SCROLL + 1., f64::NAN, f64::INFINITY] {
            assert_eq!(
                scroll_distance(dy).unwrap_err()["error"]["kind"],
                "bad_op",
                "{dy}"
            );
        }
    }

    #[test]
    fn each_activation_typed_is_its_own_part_after_the_text_before_it() {
        assert_eq!(activations("hi there\n", false), ["hi", " ", "there", "\n"]);
        assert_eq!(activations("a  b", false), ["a", " ", " ", "b"]);
        assert_eq!(activations("plain", false), ["plain"]);
        // Linux sends a carriage return as Return; Windows drops it.
        assert_eq!(activations("a\rb", true), ["a", "\r", "b"]);
        assert_eq!(activations("a\rb", false), ["a\rb"]);
        // Ordinary text alone needs no read.
        let op = |text: &str| Op::Type {
            window: 1,
            text: text.into(),
            foreground: false,
        };
        assert_eq!(op_risk(&op("hi"), None, None), None);
    }

    #[test]
    fn only_a_dated_process_is_recorded() {
        let mut list = Vec::new();
        assert!(track(&mut list, 40, |_| Some(4)));
        // Already listed: recorded.
        assert!(track(&mut list, 40, |_| None));
        // Undated: not recorded, and the caller is told.
        assert!(!track(&mut list, 41, |_| None));
        assert_eq!(
            list,
            [Launch {
                pid: 40,
                started: 4
            }]
        );
        // A launch takes an undated process as unrecorded.
        assert_eq!(recorded(Ok(true)), Ok(()));
        assert!(recorded(Ok(false)).is_err());
        assert_eq!(recorded(Err("locked".into())), Err("locked".into()));
    }

    #[cfg(unix)]
    #[test]
    fn a_launched_list_that_cant_be_read_is_never_replaced() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = std::env::temp_dir().join(format!("gs-screen-unread-{}", std::process::id()));
        let path = dir.join("launched.json");
        let started = |pid: u32| Some(u64::from(pid));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, r#"[{"pid":1,"started":1}]"#).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        // Root reads it anyway: nothing to prove there.
        let unreadable = std::fs::read(&path).is_err();
        let updated = update_at(&path, started, |list| {
            list.push(Launch { pid: 2, started: 2 });
        });
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        // A missing list is an empty one.
        let fresh = dir.join("fresh.json");
        let created = update_at(&fresh, started, |list| {
            list.push(Launch { pid: 3, started: 3 });
        });
        let fresh_text = std::fs::read_to_string(&fresh).unwrap_or_default();
        let _ = std::fs::remove_dir_all(&dir);
        if unreadable {
            assert_eq!(text, r#"[{"pid":1,"started":1}]"#);
            assert!(
                updated
                    .as_ref()
                    .is_err_and(|e| e.starts_with("couldn't read ")),
                "{updated:?}"
            );
        }
        assert_eq!(created, Ok(()));
        assert_eq!(fresh_text, r#"[{"pid":3,"started":3}]"#);
    }

    #[test]
    fn input_cut_by_the_end_of_the_grant_reads_as_stopped() {
        assert_eq!(input_error(STOPPED.into())["error"]["kind"], "stopped");
        assert_eq!(input_error(COVERED.into())["error"]["kind"], "covered");
        assert_eq!(
            input_error("XTEST failed".into()),
            error("failed", "XTEST failed")
        );
    }
}
