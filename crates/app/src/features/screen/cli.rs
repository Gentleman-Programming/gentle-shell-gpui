//! Running one `gentle-screen` op: the launched-apps list, finding windows,
//! scaling captures, the input rule, and the JSON answer.

use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};

use gentle_core::screen::{
    Launch, Op, Window, error, is_launched, matches, ok, parse_args, parse_keys, pick, reaches,
    verified_launches,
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
        } => launch(
            &mut Launched::load(),
            command,
            cwd,
            app.as_deref(),
            wait.unwrap_or(20.),
        ),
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
            let mut launched = Launched::load();
            if !launched.launches.iter().any(|l| l.pid == pid) {
                return Err(error(
                    "not_allowed",
                    "gentle-screen only quits apps it launched",
                ));
            }
            if !kill(pid, false) {
                // Still tracked, so `quit` can try again.
                return Err(error("failed", format!("couldn't stop {pid}")));
            }
            launched.launches.retain(|l| l.pid != pid);
            launched.save();
            Ok(ok(json!({ "quit": pid })))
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
/// its children) goes as it always has; any other app needs the user's
/// desktop-control grant.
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
            // be cleared too. Sent where it was checked.
            if (now.x, now.y) != (w.x, w.y) {
                still_cleared(&now, &op, &approved)?;
            }
            native::click(&now, x, y, button, count).map_err(input_error)?;
        }
        // Text goes in short pieces, each assessed against the focus its
        // earlier input left; paced typing (Windows) checks before each
        // character.
        Op::Type { window, text } => {
            for piece in type_pieces(&text) {
                let piece_op = Op::Type {
                    window,
                    text: piece.to_string(),
                };
                let w = cleared(&w, &piece_op, epoch, &mut approved)?;
                for part in sends(piece, cfg!(windows)) {
                    go_on(&w, None, epoch)?;
                    native::type_text(&w, part).map_err(input_error)?;
                }
            }
        }
        // Each chord is assessed against the focus the chords before it
        // left (a Tab can move it to a Send button).
        Op::Key { window, keys } => {
            let chords = parse_keys(&keys).map_err(input_error)?;
            for (chord, written) in chords.iter().zip(keys.split_whitespace()) {
                let chord_op = Op::Key {
                    window,
                    keys: written.to_string(),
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
                w = go_on(&w, Some((x, y)), epoch)?;
                native::scroll(&w, x, y, step).map_err(input_error)?;
            }
        }
        _ => {}
    }
    // Let the app react before the agent looks again.
    std::thread::sleep(Duration::from_millis(200));
    Ok(ok(json!({ "done": true })))
}

/// Right before each piece of input: the grant still holds and `w`'s app
/// is still in front (at the point, for a click or scroll), so a Stop or a
/// window that came forward meanwhile, such as Gentle Shell asking the user,
/// gets nothing. Gives `w` as listed now: input goes where it was checked.
fn go_on(w: &Window, at: Option<(f64, f64)>, epoch: u64) -> Result<Window, Value> {
    if !holds(epoch) {
        return Err(input_error(STOPPED.into()));
    }
    windows()
        .ok()
        .filter(|now| reaches(now, w, at, at.is_none() && native::focused(w)))
        .and_then(|now| now.into_iter().find(|n| n.id == w.id))
        .ok_or_else(|| input_error(COVERED.into()))
}

/// Input to a window of an app `launch` started: no grant, blocklist or
/// risk check, exactly as before desktop control existed.
fn drive_launched(w: &Window, op: Op) -> Result<Value, Value> {
    native::input_ready().map_err(|e| error("permission", e))?;
    native::focus(w).map_err(|e| error("failed", e))?;
    let done = match op {
        Op::Click {
            x,
            y,
            button,
            count,
            ..
        } => {
            inside(w, x, y)?;
            native::click(w, x, y, button, count)
        }
        Op::Type { text, .. } => native::type_text(w, &text),
        Op::Key { keys, .. } => parse_keys(&keys)
            .map_err(|e| e.to_string())
            .and_then(|chords| chords.iter().try_for_each(|c| native::key(w, c))),
        Op::Scroll { x, y, dy, .. } => {
            let (x, y) = (x.unwrap_or(w.width / 2.), y.unwrap_or(w.height / 2.));
            inside(w, x, y)?;
            native::scroll(w, x, y, dy)
        }
        _ => Ok(()),
    };
    done.map_err(|e| error("failed", e))?;
    // Let the app react before the agent looks again.
    std::thread::sleep(Duration::from_millis(200));
    Ok(ok(json!({ "done": true })))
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
        if reaches(&list, w, at, at.is_none() && native::focused(w))
            && let Some(now) = list.into_iter().find(|n| n.id == w.id)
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
    // Right before each send (each scroll notch): the grant holds and the
    // owner is still the app at the point.
    let go_on = || {
        if !holds(epoch) {
            Err(input_error(STOPPED.into()))
        } else if !native::window_at(x, y).is_ok_and(|now| now.pid == owner.pid) {
            Err(input_error(COVERED.into()))
        } else {
            Ok(())
        }
    };
    match op {
        Op::Click { button, count, .. } => {
            go_on()?;
            native::click(&screen, x, y, button, count).map_err(input_error)?;
        }
        Op::Scroll { dy, .. } => {
            for step in scroll_steps(dy, cfg!(target_os = "linux")) {
                go_on()?;
                native::scroll(&screen, x, y, step).map_err(input_error)?;
            }
        }
        _ => {}
    }
    // Let the app react before the agent looks again.
    std::thread::sleep(Duration::from_millis(200));
    Ok(ok(json!({ "done": true })))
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
        } => {
            let (x, y) = input_point(x, y, whole);
            Op::Click {
                window,
                screen,
                x,
                y,
                button,
                count,
            }
        }
        Op::Scroll {
            window,
            screen,
            x,
            y,
            dy,
        } => {
            let (x, y) = input_point(x.unwrap_or(w.width / 2.), y.unwrap_or(w.height / 2.), whole);
            Op::Scroll {
                window,
                screen,
                x: Some(x),
                y: Some(y),
                dy,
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
    launched: &mut Launched,
    command: Vec<String>,
    cwd: Option<String>,
    app: Option<&str>,
    wait: f64,
) -> Result<Value, Value> {
    let before: Vec<u64> = windows().unwrap_or_default().iter().map(|w| w.id).collect();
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
    let child = process
        .spawn()
        .map_err(|e| error("failed", format!("couldn't start {}: {e}", command[0])))?;
    let pid = child.id();
    launched.add(pid);
    let until = Instant::now() + Duration::from_secs_f64(wait.clamp(1., 120.));
    while Instant::now() < until {
        std::thread::sleep(Duration::from_millis(250));
        let Ok(list) = native::windows() else {
            continue;
        };
        // The app's first new window: from the process started or a child
        // of it, or (when the command hands off, `open -a`) from `app`.
        let found = list.into_iter().find(|w| {
            !before.contains(&w.id)
                && (launched.contains(w.pid) || app.is_some_and(|app| matches(w, Some(app), None)))
        });
        if let Some(w) = found {
            // Never keep an app input may not reach, started or adopted.
            if let Some(mut refused) = blocked(&identity(&w)) {
                // Stop what it started too: its process group and the
                // window's process when it descends from it, never an app
                // matched by name only. What doesn't stop stays tracked,
                // so `quit` can try again.
                let descends = launched.contains(w.pid);
                let left: Vec<u32> = to_stop(pid, w.pid, descends)
                    .into_iter()
                    // A process (or group) already gone isn't left running.
                    .filter(|&(target, group)| !kill(target, group) && native::alive(target))
                    .map(|(target, _)| target)
                    .collect();
                launched
                    .launches
                    .retain(|l| l.pid != pid || left.contains(&pid));
                launched.save();
                for &target in &left {
                    if !launched.launches.iter().any(|l| l.pid == target) {
                        launched.add(target);
                    }
                }
                if !left.is_empty() {
                    let still: Vec<String> = left.iter().map(u32::to_string).collect();
                    refused["error"]["message"] = format!(
                        "{}; still running: {} (`gentle-screen quit <pid>` stops it)",
                        refused["error"]["message"].as_str().unwrap_or_default(),
                        still.join(", ")
                    )
                    .into();
                }
                return Err(refused);
            }
            if !launched.contains(w.pid) {
                // Matched by name only (the command handed off).
                launched.add(w.pid);
            }
            return Ok(ok(json!({ "pid": pid, "window": describe(&w, launched) })));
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

/// What a launch refused for its window stops: the process group it
/// started (`group`), and the window's process when it descends from it.
/// A window matched by name only belongs to another app: never stopped.
fn to_stop(launcher: u32, owner: u32, owner_descends: bool) -> Vec<(u32, bool)> {
    let mut stop = vec![(launcher, true)];
    if owner_descends && owner != launcher {
        stop.push((owner, false));
    }
    stop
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
        let text = Self::path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .unwrap_or_default();
        Self {
            launches: verified_launches(&text, started),
        }
    }

    /// Records `pid` with its start time; a process already gone is not kept.
    fn add(&mut self, pid: u32) {
        if let Some(started) = started(pid) {
            self.launches.push(Launch { pid, started });
            self.save();
        }
    }

    fn save(&self) {
        let Some(path) = Self::path() else { return };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(
            path,
            serde_json::to_string(&self.launches).unwrap_or_default(),
        );
    }

    fn contains(&self, pid: u32) -> bool {
        let pids: Vec<u32> = self.launches.iter().map(|l| l.pid).collect();
        is_launched(pid, &pids, native::parent)
    }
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
    fn a_refused_launch_stops_its_group_and_only_a_descendant_window() {
        // The window's process descends from the launch: both go.
        assert_eq!(to_stop(40, 41, true), [(40, true), (41, false)]);
        // The launcher's own window: once.
        assert_eq!(to_stop(40, 40, true), [(40, true)]);
        // Matched by name only: never the other app.
        assert_eq!(to_stop(40, 77, false), [(40, true)]);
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
