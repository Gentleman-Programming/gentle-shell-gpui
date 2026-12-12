//! Running one `gentle-screen` op: the launched-apps list, finding windows,
//! scaling captures, the input rule, and the JSON answer.

use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};

use gentle_core::screen::{
    Op, Window, error, is_launched, matches, ok, parse_args, parse_keys, pick, reaches,
};
use gentle_core::screen_blocklist::AppIdentity;
use gentle_core::screen_desktop::type_pieces;
use gentle_core::screen_risk::op_risk;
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
            if !launched.pids.contains(&pid) {
                return Err(error(
                    "not_allowed",
                    "gentle-screen only quits apps it launched",
                ));
            }
            kill(pid);
            launched.pids.retain(|p| *p != pid);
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

/// Mouse and keyboard input always requires a grant. A launch record
/// can outlive the app or the grant and is never a substitute for one.
fn drive(op: Op) -> Result<Value, Value> {
    let Some(id) = op.input_window() else {
        return drive_screen(&op);
    };
    let list = windows()?;
    let w = list
        .iter()
        .find(|w| w.id == id)
        .ok_or_else(|| error("not_found", "no such window (see `gentle-screen windows`)"))?;
    let epoch = authorize(w, &op)?;
    if !holds(epoch) {
        return Err(stopped());
    }
    // Before each piece of text and each key chord: the grant still holds
    // and the target's app is still in front (a window that came forward
    // meanwhile, such as Gentle Shell asking the user, gets nothing).
    let go_on = || {
        if !holds(epoch) {
            Err(STOPPED.to_string())
        } else if !windows().is_ok_and(|now| reaches(&now, w, None, native::focused(w))) {
            Err(COVERED.to_string())
        } else {
            Ok(())
        }
    };
    native::input_ready().map_err(|e| error("permission", e))?;
    native::focus(w).map_err(|e| error("failed", e))?;
    // Input goes where the window is now, the same place just checked.
    let now = in_front(w, &op, epoch)?;
    let w = &now;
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
        // Text goes in short pieces, each checked like a key chord.
        Op::Type { text, .. } => type_pieces(&text)
            .into_iter()
            .try_for_each(|piece| go_on().and_then(|()| native::type_text(w, piece))),
        Op::Key { keys, .. } => parse_keys(&keys)
            .map_err(|e| e.to_string())
            .and_then(|chords| {
                chords
                    .iter()
                    .try_for_each(|c| go_on().and_then(|()| native::key(w, c)))
            }),
        Op::Scroll { x, y, dy, .. } => {
            let (x, y) = (x.unwrap_or(w.width / 2.), y.unwrap_or(w.height / 2.));
            inside(w, x, y)?;
            native::scroll(w, x, y, dy)
        }
        _ => Ok(()),
    };
    done.map_err(input_error)?;
    // Let the app react before the agent looks again.
    std::thread::sleep(Duration::from_millis(200));
    Ok(ok(json!({ "done": true })))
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
fn drive_screen(op: &Op) -> Result<Value, Value> {
    let screen = native::screen_window().map_err(|e| error("failed", e))?;
    let (x, y) = match *op {
        Op::Click { x, y, .. } => (x, y),
        Op::Scroll { x, y, .. } => (
            x.unwrap_or(screen.width / 2.),
            y.unwrap_or(screen.height / 2.),
        ),
        _ => {
            return Err(error(
                "bad_op",
                "only click and scroll take a point of the screen",
            ));
        }
    };
    inside(&screen, x, y)?;
    let owner = native::window_at(x, y).map_err(|e| error("failed", e))?;
    let epoch = authorize(&owner, op)?;
    native::input_ready().map_err(|e| error("permission", e))?;
    // Asking the user brought Gentle Shell forward: give the point back.
    if !holds(epoch) {
        return Err(stopped());
    }
    let _ = native::focus(&owner);
    // Only into the app approved: a window that came over the point meanwhile
    // gets nothing.
    let mut there = false;
    for attempt in 0..5 {
        if !holds(epoch) {
            return Err(stopped());
        }
        there = native::window_at(x, y).is_ok_and(|now| now.pid == owner.pid);
        if there {
            break;
        }
        if attempt < 4 {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    if !there {
        return Err(input_error(COVERED.into()));
    }
    let done = match *op {
        Op::Click { button, count, .. } => native::click(&screen, x, y, button, count),
        Op::Scroll { dy, .. } => native::scroll(&screen, x, y, dy),
        _ => Ok(()),
    };
    done.map_err(input_error)?;
    // Let the app react before the agent looks again.
    std::thread::sleep(Duration::from_millis(200));
    Ok(ok(json!({ "done": true })))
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

/// Check the blocklist before reading the target, then ask the running app.
fn authorize(w: &Window, op: &Op) -> Result<u64, Value> {
    let app = identity(w);
    if let Some(reason) = gentle_core::screen_blocklist::blocked_reason(&app, u32::MAX) {
        return Err(error(
            "blocked",
            format!("gentle-screen never drives {reason}"),
        ));
    }
    // The grant is required even if the reader finds no risk signal.
    let (under, focus) = read_target(w, op);
    // Judged on the whole labels; only the reason's start travels.
    let risk = op_risk(op, under.as_deref(), focus.as_ref()).map(capped);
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
    launched.pids.push(pid);
    launched.save();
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
            if !launched.contains(w.pid) {
                // Matched by name only: never adopt an app input may not reach.
                if let Some(reason) =
                    gentle_core::screen_blocklist::blocked_reason(&identity(&w), u32::MAX)
                {
                    return Err(error(
                        "blocked",
                        format!("gentle-screen never drives {reason}"),
                    ));
                }
                launched.pids.push(w.pid);
                launched.save();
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
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    process.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
}

fn kill(pid: u32) {
    #[cfg(unix)]
    let _ = std::process::Command::new("kill")
        .arg(pid.to_string())
        .status();
    #[cfg(windows)]
    let _ = pi_rpc::command("taskkill")
        .args(["/PID", &pid.to_string(), "/T"])
        .status();
}

/// Launch tracking for discovery and quit, never permission to send input.
struct Launched {
    pids: Vec<u32>,
}

impl Launched {
    fn path() -> Option<PathBuf> {
        Some(
            crate::shared::data_dir::app()?
                .join("screen")
                .join("launched.json"),
        )
    }

    /// The list, without processes that ended.
    fn load() -> Self {
        let pids: Vec<u32> = Self::path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        Self {
            pids: pids.into_iter().filter(|p| native::alive(*p)).collect(),
        }
    }

    fn save(&self) {
        let Some(path) = Self::path() else { return };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, serde_json::to_string(&self.pids).unwrap_or_default());
    }

    fn contains(&self, pid: u32) -> bool {
        is_launched(pid, &self.pids, native::parent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_grant_or_no_app_refuses_input_even_for_launched_apps() {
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
    fn input_cut_by_the_end_of_the_grant_reads_as_stopped() {
        assert_eq!(input_error(STOPPED.into())["error"]["kind"], "stopped");
        assert_eq!(input_error(COVERED.into())["error"]["kind"], "covered");
        assert_eq!(
            input_error("XTEST failed".into()),
            error("failed", "XTEST failed")
        );
    }
}
