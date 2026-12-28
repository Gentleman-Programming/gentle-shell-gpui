//! `gentle-screen` on Hyprland (a wlroots-style Wayland compositor): its
//! native Wayland windows aren't X11 clients, so `linux.rs` can't see them,
//! and XWayland can't read the screen (`GetImage` answers `Match`). Here
//! windows come from `hyprctl clients -j` (native and XWayland alike, so ids
//! stay consistent) and pictures from `grim` (wlr-screencopy) as PNG.
//! Typing and keys reach native Wayland windows through `wtype`
//! (zwp_virtual_keyboard) once Hyprland focuses them; XWayland windows take
//! every input through XTEST (`linux.rs`).
//!
//! Window ids are the client's Hyprland address (`"0x55d0c8a1b2c0"`, a hex
//! pointer) read as a number, so `0x{id:x}` names it back to `hyprctl`.
//!
//! Everything here is plain Rust over an injected command runner (`Run`),
//! so it is tested on every OS; only `linux.rs` calls it for real.

use std::cell::Cell;
use std::io::{ErrorKind, Read};
use std::time::{Duration, Instant};

use gentle_core::screen::{Chord, Key, Window, in_front};
use image::RgbImage;
use serde_json::Value;

/// A finished command: whether it exited 0, and what it printed.
pub struct Ran {
    pub ok: bool,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Runs a program with arguments for at most the given time (an `Err` when
/// it couldn't start, of kind `TimedOut` when it didn't finish in time).
pub type Run<'a> = &'a dyn Fn(&str, &[String], Duration) -> std::io::Result<Ran>;

/// How long a `hyprctl` or `grim` call may take outside `focus` (which
/// bounds its calls by its own wait): generous, so only a stalled
/// compositor reaches it, and the command fails instead of hanging.
pub const LIMIT: Duration = Duration::from_secs(10);

/// `Run` for real: the program with no stdin, its output collected; past
/// `limit` it is killed and reaped.
pub fn system(program: &str, args: &[String], limit: Duration) -> std::io::Result<Ran> {
    use std::process::{Command, Stdio};
    let until = Instant::now() + limit;
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    // Both pipes are read while waiting, so a big output (grim's PNG)
    // can't fill one and stall the child.
    let (stdout, stderr) = (drain(child.stdout.take()), drain(child.stderr.take()));
    let mut pause = Duration::from_millis(1);
    let status = loop {
        let failed = match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < until => None,
            Ok(None) => Some(std::io::Error::new(
                ErrorKind::TimedOut,
                format!("timed out after {limit:?}"),
            )),
            Err(e) => Some(e),
        };
        if let Some(e) = failed {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
        std::thread::sleep(pause);
        pause = (pause * 2).min(Duration::from_millis(10));
    };
    // The pipes end only when every process holding them closes them, which
    // a child the program left behind may never do: the limit bounds this
    // wait too, and a reader still blocked then is left to end on its own.
    let collect = |pipe: std::sync::mpsc::Receiver<Vec<u8>>| {
        pipe.recv_timeout(until.saturating_duration_since(Instant::now()))
            .map_err(|_| {
                std::io::Error::new(
                    ErrorKind::TimedOut,
                    format!("output still open after {limit:?}"),
                )
            })
    };
    Ok(Ran {
        ok: status.success(),
        stdout: collect(stdout)?,
        stderr: collect(stderr)?,
    })
}

/// A child's pipe, read to its end on a thread of its own; what it read
/// arrives on the returned channel.
fn drain<R: Read + Send + 'static>(pipe: Option<R>) -> std::sync::mpsc::Receiver<Vec<u8>> {
    let (sent, read) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut out = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut out);
        }
        let _ = sent.send(out);
    });
    read
}

pub const GRIM_MISSING: &str =
    "screen capture on Wayland needs `grim` (wlr-screencopy); install it";
pub const POINTER_INPUT: &str = "clicking and scrolling native Wayland windows isn't supported yet; type and key work, and XWayland windows take all input";
pub const WTYPE_MISSING: &str =
    "typing into native Wayland windows needs `wtype` (virtual-keyboard); install it";
pub const WAYLAND_CAPTURE: &str = "screen capture isn't supported on this Wayland session: it needs the wlr-screencopy protocol (Hyprland, through `grim`), and XWayland can't read the screen here";

/// Which path `gentle-screen` takes on Linux.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Session {
    /// Not a Wayland session: X11 as always.
    X11,
    /// Hyprland with a working `hyprctl`.
    Hyprland,
    /// Another Wayland compositor: X11 (XWayland) windows and input only.
    Wayland,
}

/// The session, from the environment (`var`) and, only under Hyprland,
/// whether `hyprctl` runs.
pub fn session(var: &dyn Fn(&str) -> Option<String>, run: Run) -> Session {
    let set = |name: &str| var(name).filter(|v| !v.is_empty());
    let wayland = set("WAYLAND_DISPLAY").is_some()
        || set("XDG_SESSION_TYPE").is_some_and(|t| t.eq_ignore_ascii_case("wayland"));
    if !wayland {
        return Session::X11;
    }
    let hyprctl = || run("hyprctl", &args(&["version"]), LIMIT).is_ok_and(|r| r.ok);
    if set("HYPRLAND_INSTANCE_SIGNATURE").is_some() && hyprctl() {
        Session::Hyprland
    } else {
        Session::Wayland
    }
}

/// This process's session, read once.
pub fn current() -> Session {
    static SESSION: std::sync::OnceLock<Session> = std::sync::OnceLock::new();
    *SESSION.get_or_init(|| session(&|name| std::env::var(name).ok(), &system))
}

/// An X11 capture error as the agent reads it: under a Wayland session
/// that isn't Hyprland, the missing capability instead of the X11 detail.
pub fn capture_error(session: Session, x11: String) -> String {
    match session {
        Session::Wayland => WAYLAND_CAPTURE.into(),
        _ => x11,
    }
}

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|a| (*a).to_string()).collect()
}

/// A client's address as a window id.
pub fn window_id(address: &str) -> Option<u64> {
    u64::from_str_radix(address.strip_prefix("0x")?, 16).ok()
}

/// A window id as the address `hyprctl` takes.
pub fn address(id: u64) -> String {
    format!("0x{id:x}")
}

/// A client `hyprctl` lists: its window, and whether it's an X11 one.
#[derive(Debug, Clone, PartialEq)]
pub struct Client {
    pub window: Window,
    pub xwayland: bool,
}

/// A workspace as `hyprctl` names it: its id and its name. Hyprland 0.57.2
/// leaves the id out for named workspaces, so either may be missing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Workspace {
    pub id: Option<i64>,
    pub name: Option<String>,
}

impl Workspace {
    /// A `workspace` object; `None` when it names nothing (no id, or id 0,
    /// and no name: a closed special workspace).
    fn read(v: &Value) -> Option<Workspace> {
        let id = v["id"].as_i64();
        let name = v["name"]
            .as_str()
            .filter(|n| !n.is_empty())
            .map(String::from);
        if id == Some(0) || (id.is_none() && name.is_none()) {
            return None;
        }
        Some(Workspace { id, name })
    }

    /// The same workspace: by id when both have one (numbered workspaces,
    /// older formats), else by name.
    fn is(&self, other: &Workspace) -> bool {
        match (self.id, other.id) {
            (Some(a), Some(b)) => a == b,
            _ => self.name.is_some() && self.name == other.name,
        }
    }
}

/// The workspaces some monitor shows (its active one and, when open, its
/// special one), from `hyprctl monitors -j`; `None` when unreadable.
pub fn shown_workspaces(monitors: &str) -> Option<Vec<Workspace>> {
    let list: Vec<Value> = serde_json::from_str(monitors).ok()?;
    Some(
        list.iter()
            .flat_map(|m| ["activeWorkspace", "specialWorkspace"].map(|k| Workspace::read(&m[k])))
            .flatten()
            .collect(),
    )
}

/// The clients on screen (mapped, not hidden, with a size, and on a shown
/// workspace when `shown` is known), frontmost first: fullscreen ones, then
/// floating ones (Hyprland draws them over tiled ones), then by focus
/// history (most recently focused first).
pub fn parse_clients(clients: &str, shown: Option<&[Workspace]>) -> Result<Vec<Client>, String> {
    let list: Vec<Value> = serde_json::from_str(clients)
        .map_err(|e| format!("couldn't read `hyprctl clients -j`: {e}"))?;
    let mut found: Vec<(i64, bool, i64, Client)> = list
        .iter()
        .filter_map(|c| {
            let id = window_id(c["address"].as_str()?)?;
            let pair = |k: &str| Some((c[k][0].as_f64()?, c[k][1].as_f64()?));
            let ((x, y), (width, height)) = (pair("at")?, pair("size")?);
            let mapped = c["mapped"].as_bool().unwrap_or(true);
            let hidden = c["hidden"].as_bool().unwrap_or(false);
            // With monitor data, only a client whose workspace is a shown
            // one counts (one that names no workspace can't be placed).
            let visible = shown.is_none_or(|shown| {
                Workspace::read(&c["workspace"]).is_some_and(|ws| shown.iter().any(|s| ws.is(s)))
            });
            if !mapped || hidden || !visible || width <= 0. || height <= 0. {
                return None;
            }
            let text = |k: &str| c[k].as_str().unwrap_or_default().to_string();
            let client = Client {
                window: Window {
                    id,
                    pid: c["pid"]
                        .as_i64()
                        .and_then(|p| u32::try_from(p).ok())
                        .unwrap_or(0),
                    app: text("class"),
                    title: text("title"),
                    x,
                    y,
                    width,
                    height,
                },
                xwayland: c["xwayland"].as_bool().unwrap_or(false),
            };
            let fullscreen = c["fullscreen"]
                .as_i64()
                .or_else(|| c["fullscreen"].as_bool().map(i64::from))
                .unwrap_or(0);
            let floating = c["floating"].as_bool().unwrap_or(false);
            let history = c["focusHistoryID"].as_i64().unwrap_or(i64::MAX);
            Some((fullscreen, floating, history, client))
        })
        .collect();
    found.sort_by(|a, b| (b.0 != 0, b.1).cmp(&(a.0 != 0, a.1)).then(a.2.cmp(&b.2)));
    Ok(found.into_iter().map(|f| f.3).collect())
}

/// What a failed command printed: stderr, then stdout (hyprctl prints its
/// own errors there).
fn printed(r: &Ran) -> String {
    let stderr = String::from_utf8_lossy(&r.stderr);
    let stdout = String::from_utf8_lossy(&r.stdout);
    [stderr.trim(), stdout.trim()]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("; ")
}

fn hyprctl(run: Run, list: &[&str]) -> Result<String, String> {
    let what = format!("hyprctl {}", list.join(" "));
    let r = run("hyprctl", &args(list), LIMIT).map_err(|e| format!("{what} couldn't run: {e}"))?;
    if !r.ok {
        return Err(format!("{what} failed: {}", printed(&r)));
    }
    Ok(String::from_utf8_lossy(&r.stdout).into_owned())
}

/// The clients on screen, frontmost first.
pub fn clients(run: Run) -> Result<Vec<Client>, String> {
    let list = hyprctl(run, &["clients", "-j"])?;
    let shown = hyprctl(run, &["monitors", "-j"])
        .ok()
        .and_then(|m| shown_workspaces(&m));
    parse_clients(&list, shown.as_deref())
}

/// Windows on screen, frontmost first.
pub fn windows(run: Run) -> Result<Vec<Window>, String> {
    Ok(clients(run)?.into_iter().map(|c| c.window).collect())
}

/// Window `id`, or `None` when it isn't on screen.
pub fn window(run: Run, id: u64) -> Result<Option<Window>, String> {
    Ok(windows(run)?.into_iter().find(|w| w.id == id))
}

/// `grim`'s arguments: PNG on stdout, of `region` (layout coordinates, as
/// `at`/`size`; grim renders it at the output's scale, and `cli` scales a
/// window's picture back to its size) or of every output.
pub fn grim_args(region: Option<&Window>) -> Vec<String> {
    let mut list = Vec::new();
    if let Some(w) = region {
        let (x, y) = (w.x.round() as i64, w.y.round() as i64);
        let (width, height) = (w.width.round().max(1.), w.height.round().max(1.));
        list.push("-g".into());
        list.push(format!("{x},{y} {width}x{height}"));
    }
    list.extend(args(&["-t", "png", "-"]));
    list
}

/// What the screen shows at `region` (or all of it), through `grim`.
pub fn capture(run: Run, region: Option<&Window>) -> Result<RgbImage, String> {
    let r = run("grim", &grim_args(region), LIMIT).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => GRIM_MISSING.to_string(),
        _ => format!("grim couldn't run: {e}"),
    })?;
    if !r.ok {
        let detail = String::from_utf8_lossy(&r.stderr);
        return Err(format!(
            "grim couldn't capture the screen: {}",
            detail.trim()
        ));
    }
    decode_png(&r.stdout)
}

pub fn decode_png(bytes: &[u8]) -> Result<RgbImage, String> {
    image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
        .map(|picture| picture.to_rgb8())
        .map_err(|e| format!("grim's picture isn't a PNG: {e}"))
}

/// The focused client's window id, from `hyprctl activewindow -j`.
pub fn active(json: &str) -> Option<u64> {
    let value: Value = serde_json::from_str(json).ok()?;
    window_id(value["address"].as_str()?)
}

/// Focus `w`, and `w` as it is once Hyprland reports it focused and, for
/// input at `point` (a click or a scroll, so only on an XWayland window:
/// that is XTEST), no other app's window covers it there; `failed` when
/// that doesn't hold within `wait`. Every `hyprctl` call gets only the time
/// left, so a stalled one can't outlast `wait` either.
pub fn focus(
    run: Run,
    w: &Window,
    point: Option<(f64, f64)>,
    wait: Duration,
    failed: &str,
) -> Result<Window, String> {
    let until = Instant::now() + wait;
    let expired = Cell::new(false);
    let bounded = |program: &str, list: &[String], limit: Duration| {
        let left = until.saturating_duration_since(Instant::now());
        let r = if left.is_zero() {
            Err(std::io::Error::new(ErrorKind::TimedOut, "no time left"))
        } else {
            run(program, list, limit.min(left))
        };
        if r.as_ref().is_err_and(|e| e.kind() == ErrorKind::TimedOut) {
            expired.set(true);
        }
        r
    };
    match focus_until(&bounded, w, point, until, failed) {
        Err(_) if expired.get() => Err(failed.into()),
        done => done,
    }
}

fn focus_until(
    run: Run,
    w: &Window,
    point: Option<(f64, f64)>,
    until: Instant,
    failed: &str,
) -> Result<Window, String> {
    let listed = clients(run)?;
    match listed.iter().find(|c| c.window.id == w.id) {
        None => return Err("no such window (see `gentle-screen windows`)".into()),
        Some(c) if !c.xwayland && point.is_some() => return Err(POINTER_INPUT.into()),
        Some(_) => {}
    }
    let target = format!("address:{}", address(w.id));
    // The classic dispatcher; Hyprland 0.57 with a Lua config only takes
    // `hl.dsp.focus`, so that is tried when the first one is refused.
    if let Err(classic) = hyprctl(run, &["dispatch", "focuswindow", &target]) {
        let lua = format!("hl.dsp.focus({{ window = \"{target}\" }})");
        hyprctl(run, &["dispatch", &lua]).map_err(|lua| format!("{classic}; {lua}"))?;
    }
    loop {
        let front = hyprctl(run, &["activewindow", "-j"])
            .ok()
            .and_then(|a| active(&a));
        if front == Some(w.id) {
            let Some(point) = point else {
                return Ok(w.clone());
            };
            if let Some(now) = in_front(&windows(run)?, w.id, point) {
                return Ok(now.clone());
            }
        }
        if Instant::now() >= until {
            return Err(failed.into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Whether window `id` is a native Wayland one (else XWayland).
fn native(run: Run, id: u64) -> Result<bool, String> {
    clients(run)?
        .iter()
        .find(|c| c.window.id == id)
        .map(|c| !c.xwayland)
        .ok_or_else(|| "no such window (see `gentle-screen windows`)".into())
}

/// The wait between keys for `per_key` (wtype sends none by default).
const PER_KEY_MS: &str = "15";

/// `wtype`'s arguments typing `text`: newlines (`\n`, `\r\n`, `\r`) as
/// Return and tabs as Tab, and a text's leading dashes as `minus` keys, so
/// no piece reads as an option (or `-` as stdin). Nothing for empty text.
pub fn wtype_text_args(text: &str, per_key: bool) -> Vec<String> {
    let mut list = Vec::new();
    let mut piece = String::new();
    let flush = |piece: &mut String, list: &mut Vec<String>| {
        let rest = piece.trim_start_matches('-');
        for _ in 0..piece.len() - rest.len() {
            list.extend(args(&["-k", "minus"]));
        }
        if !rest.is_empty() {
            list.push(rest.to_string());
        }
        piece.clear();
    };
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let key = match c {
            '\r' => {
                chars.next_if_eq(&'\n');
                "Return"
            }
            '\n' => "Return",
            '\t' => "Tab",
            c => {
                piece.push(c);
                continue;
            }
        };
        flush(&mut piece, &mut list);
        list.extend(args(&["-k", key]));
    }
    flush(&mut piece, &mut list);
    if per_key && !list.is_empty() {
        list.splice(0..0, args(&["-d", PER_KEY_MS]));
    }
    list
}

/// `wtype`'s arguments for `chord`: its modifiers held (cmd as the logo
/// key, in the X11 path's order), the key, then the modifiers released in
/// reverse. Keys are xkb keysym names; characters other than letters and
/// digits go by code point (`U002F`).
pub fn wtype_key_args(chord: &Chord) -> Vec<String> {
    let m = chord.modifiers;
    let held: Vec<&str> = [
        (m.cmd, "logo"),
        (m.ctrl, "ctrl"),
        (m.alt, "alt"),
        (m.shift, "shift"),
    ]
    .into_iter()
    .filter_map(|(on, name)| on.then_some(name))
    .collect();
    let key = match chord.key {
        Key::Char(c) if c.is_ascii_alphanumeric() => c.to_string(),
        Key::Char(c) => format!("U{:04X}", u32::from(c)),
        Key::Enter => "Return".into(),
        Key::Tab => "Tab".into(),
        Key::Escape => "Escape".into(),
        Key::Backspace => "BackSpace".into(),
        Key::Delete => "Delete".into(),
        Key::Space => "space".into(),
        Key::Left => "Left".into(),
        Key::Up => "Up".into(),
        Key::Right => "Right".into(),
        Key::Down => "Down".into(),
        Key::Home => "Home".into(),
        Key::End => "End".into(),
        Key::PageUp => "Page_Up".into(),
        Key::PageDown => "Page_Down".into(),
        Key::F(n) => format!("F{}", n.max(1)),
    };
    let mut list = Vec::new();
    for name in &held {
        list.extend(args(&["-M", name]));
    }
    list.extend(["-k".to_string(), key]);
    for name in held.iter().rev() {
        list.extend(args(&["-m", name]));
    }
    list
}

/// What wtype itself waits for every key, with or without `-d`: 2 ms after
/// the press and 2 ms after the release.
const WTYPE_KEY_MS: u64 = 4;

/// How long `wtype` may take for `list`: the general limit plus, for every
/// key it sends (each text character and each `-k`), its own wait for the
/// key and any `-d` wait between keys, so a long text isn't cut off.
pub fn wtype_limit(list: &[String]) -> Duration {
    let mut delay = 0u64;
    let mut keys = 0u64;
    let mut items = list.iter();
    while let Some(item) = items.next() {
        match item.as_str() {
            "-d" => delay = items.next().and_then(|ms| ms.parse().ok()).unwrap_or(0),
            "-k" => {
                items.next();
                keys += 1;
            }
            "-M" | "-m" => {
                items.next();
            }
            text => keys += text.chars().count() as u64,
        }
    }
    LIMIT + Duration::from_millis(delay.saturating_add(WTYPE_KEY_MS).saturating_mul(keys))
}

fn wtype(run: Run, list: &[String]) -> Result<(), String> {
    if list.is_empty() {
        return Ok(());
    }
    let r = run("wtype", list, wtype_limit(list)).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => WTYPE_MISSING.to_string(),
        _ => format!("wtype couldn't run: {e}"),
    })?;
    if !r.ok {
        return Err(format!("wtype couldn't type: {}", printed(&r)));
    }
    Ok(())
}

/// Type `text` into `w` (already focused) through `wtype` when it's a
/// native Wayland window: whether it did; `false` leaves an XWayland one
/// to XTEST.
pub fn type_text(run: Run, w: &Window, text: &str, per_key: bool) -> Result<bool, String> {
    if !native(run, w.id)? {
        return Ok(false);
    }
    wtype(run, &wtype_text_args(text, per_key))?;
    Ok(true)
}

/// Press `chord` in `w` (already focused), as `type_text` does.
pub fn key(run: Run, w: &Window, chord: &Chord) -> Result<bool, String> {
    if !native(run, w.id)? {
        return Ok(false);
    }
    wtype(run, &wtype_key_args(chord))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// Two monitors side by side (the second at x 2560) showing workspaces
    /// 1 and 2, and the special workspace open on the first.
    const MONITORS: &str = r#"[
        {"id":0,"name":"DP-1","x":0,"y":0,"width":2560,"height":1440,"scale":1.25,
         "activeWorkspace":{"id":1,"name":"1"},"specialWorkspace":{"id":-98,"name":"special:magic"},"focused":true},
        {"id":1,"name":"HDMI-A-1","x":2560,"y":0,"width":1920,"height":1080,"scale":1.0,
         "activeWorkspace":{"id":2,"name":"2"},"specialWorkspace":{"id":0,"name":""},"focused":false}
    ]"#;

    const CLIENTS: &str = r#"[
        {"address":"0x55d0c8a1b2c0","mapped":true,"hidden":false,"at":[10,40],"size":[1260,700],
         "workspace":{"id":1,"name":"1"},"floating":false,"monitor":0,"class":"foot","title":"~ foot",
         "pid":4242,"xwayland":false,"fullscreen":0,"focusHistoryID":1},
        {"address":"0x55d0c8a1f000","mapped":true,"hidden":false,"at":[2600,60],"size":[400,600],
         "workspace":{"id":2,"name":"2"},"floating":true,"monitor":1,"class":"gnome-calculator","title":"Calculator",
         "pid":5151,"xwayland":true,"fullscreen":0,"focusHistoryID":2},
        {"address":"0x55d0c8a20000","mapped":true,"hidden":true,"at":[0,0],"size":[800,600],
         "workspace":{"id":1,"name":"1"},"floating":false,"class":"hidden","title":"grouped",
         "pid":6000,"xwayland":false,"fullscreen":0,"focusHistoryID":3},
        {"address":"0x55d0c8a30000","mapped":false,"hidden":false,"at":[0,0],"size":[800,600],
         "workspace":{"id":1,"name":"1"},"floating":false,"class":"unmapped","title":"",
         "pid":6001,"xwayland":false,"fullscreen":0,"focusHistoryID":4},
        {"address":"0x55d0c8a40000","mapped":true,"hidden":false,"at":[20,50],"size":[800,600],
         "workspace":{"id":3,"name":"3"},"floating":false,"class":"elsewhere","title":"",
         "pid":6002,"xwayland":false,"fullscreen":0,"focusHistoryID":0},
        {"address":"0x55d0c8a50000","mapped":true,"hidden":false,"at":[1300,40],"size":[1240,1380],
         "workspace":{"id":-98,"name":"special:magic"},"floating":false,"class":"Code","title":"main.rs",
         "pid":-1,"xwayland":false,"fullscreen":0,"focusHistoryID":5}
    ]"#;

    fn ok(stdout: &str) -> std::io::Result<Ran> {
        Ok(Ran {
            ok: true,
            stdout: stdout.as_bytes().to_vec(),
            stderr: Vec::new(),
        })
    }

    fn png(width: u32, height: u32) -> Vec<u8> {
        let picture = RgbImage::from_pixel(width, height, image::Rgb([200, 10, 30]));
        let mut bytes = std::io::Cursor::new(Vec::new());
        picture
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        bytes.into_inner()
    }

    /// A Hyprland whose `activewindow` answers `active`; every call is kept.
    fn hyprland<'a>(
        calls: &'a RefCell<Vec<String>>,
        active: &'a str,
    ) -> impl Fn(&str, &[String], Duration) -> std::io::Result<Ran> + 'a {
        move |program, list, _limit| {
            let line = format!("{program} {}", list.join(" "));
            calls.borrow_mut().push(line.clone());
            match line.as_str() {
                "hyprctl clients -j" => ok(CLIENTS),
                "hyprctl monitors -j" => ok(MONITORS),
                "hyprctl activewindow -j" => ok(active),
                _ => ok("ok"),
            }
        }
    }

    fn env<'a>(pairs: &'a [(&str, &str)]) -> impl Fn(&str) -> Option<String> + 'a {
        |name| {
            pairs
                .iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| (*v).to_string())
        }
    }

    #[test]
    fn x11_sessions_stay_x11_without_running_hyprctl() {
        let calls = RefCell::new(Vec::new());
        let run = hyprland(&calls, "{}");
        let vars = [("DISPLAY", ":0"), ("HYPRLAND_INSTANCE_SIGNATURE", "abc")];
        assert_eq!(session(&env(&vars), &run), Session::X11);
        let empty = [("WAYLAND_DISPLAY", ""), ("XDG_SESSION_TYPE", "x11")];
        assert_eq!(session(&env(&empty), &run), Session::X11);
        assert!(calls.borrow().is_empty());
    }

    #[test]
    fn hyprland_needs_its_signature_and_a_working_hyprctl() {
        let calls = RefCell::new(Vec::new());
        let run = hyprland(&calls, "{}");
        let hypr = [
            ("WAYLAND_DISPLAY", "wayland-1"),
            ("DISPLAY", ":0"),
            ("HYPRLAND_INSTANCE_SIGNATURE", "abc_123"),
        ];
        assert_eq!(session(&env(&hypr), &run), Session::Hyprland);
        assert_eq!(*calls.borrow(), ["hyprctl version"]);

        let by_type = [
            ("XDG_SESSION_TYPE", "wayland"),
            ("HYPRLAND_INSTANCE_SIGNATURE", "abc"),
        ];
        assert_eq!(session(&env(&by_type), &run), Session::Hyprland);

        let missing = |_: &str, _: &[String], _: Duration| -> std::io::Result<Ran> {
            Err(std::io::ErrorKind::NotFound.into())
        };
        assert_eq!(session(&env(&hypr), &missing), Session::Wayland);
        let gnome = [("WAYLAND_DISPLAY", "wayland-0"), ("DISPLAY", ":0")];
        assert_eq!(session(&env(&gnome), &run), Session::Wayland);
    }

    #[test]
    fn only_other_wayland_sessions_hide_the_x11_capture_error() {
        let raw = "X11: X11Error { error_kind: Match, request_name: Some(\"GetImage\") }";
        assert_eq!(capture_error(Session::X11, raw.into()), raw);
        assert_eq!(capture_error(Session::Wayland, raw.into()), WAYLAND_CAPTURE);
        assert_eq!(
            WAYLAND_CAPTURE,
            "screen capture isn't supported on this Wayland session: it needs the wlr-screencopy protocol (Hyprland, through `grim`), and XWayland can't read the screen here"
        );
    }

    #[test]
    fn addresses_are_window_ids_both_ways() {
        assert_eq!(window_id("0x55d0c8a1b2c0"), Some(0x55d0_c8a1_b2c0));
        assert_eq!(address(0x55d0_c8a1_b2c0), "0x55d0c8a1b2c0");
        assert_eq!(window_id("55d0"), None);
        assert_eq!(window_id("0xnope"), None);
    }

    #[test]
    fn clients_on_shown_workspaces_frontmost_first() {
        let shown = shown_workspaces(MONITORS).unwrap();
        let ids: Vec<Option<i64>> = shown.iter().map(|w| w.id).collect();
        assert_eq!(ids, [Some(1), Some(-98), Some(2)]);
        let list = parse_clients(CLIENTS, Some(&shown)).unwrap();
        let calculator = Client {
            window: Window {
                id: 0x55d0_c8a1_f000,
                pid: 5151,
                app: "gnome-calculator".into(),
                title: "Calculator".into(),
                x: 2600.,
                y: 60.,
                width: 400.,
                height: 600.,
            },
            xwayland: true,
        };
        let foot = Client {
            window: Window {
                id: 0x55d0_c8a1_b2c0,
                pid: 4242,
                app: "foot".into(),
                title: "~ foot".into(),
                x: 10.,
                y: 40.,
                width: 1260.,
                height: 700.,
            },
            xwayland: false,
        };
        // Floating first, then by focus history; hidden, unmapped and
        // off-screen workspaces are left out; a pid of -1 reads as 0.
        assert_eq!(list.len(), 3, "{list:#?}");
        assert_eq!(list[0], calculator);
        assert_eq!(list[1], foot);
        assert_eq!(list[2].window.app, "Code");
        assert_eq!(list[2].window.pid, 0);
    }

    #[test]
    fn without_monitors_every_mapped_client_counts() {
        let list = parse_clients(CLIENTS, None).unwrap();
        let apps: Vec<&str> = list.iter().map(|c| c.window.app.as_str()).collect();
        assert_eq!(apps, ["gnome-calculator", "elsewhere", "foot", "Code"]);
        assert_eq!(shown_workspaces("not json"), None);
    }

    #[test]
    fn unreadable_clients_say_so() {
        let e = parse_clients("nope", None).unwrap_err();
        assert!(e.starts_with("couldn't read `hyprctl clients -j`: "), "{e}");
    }

    #[test]
    fn windows_and_window_come_from_hyprctl() {
        let calls = RefCell::new(Vec::new());
        let run = hyprland(&calls, "{}");
        let list = windows(&run).unwrap();
        assert_eq!(list.len(), 3);
        assert_eq!(
            window(&run, 0x55d0_c8a1_b2c0).unwrap().map(|w| w.pid),
            Some(4242)
        );
        assert_eq!(window(&run, 0x55d0_c8a2_0000).unwrap(), None);

        let failing = |_: &str, _: &[String], _: Duration| -> std::io::Result<Ran> {
            Ok(Ran {
                ok: false,
                stdout: Vec::new(),
                stderr: b"HYPRLAND_INSTANCE_SIGNATURE invalid\n".to_vec(),
            })
        };
        assert_eq!(
            windows(&failing).unwrap_err(),
            "hyprctl clients -j failed: HYPRLAND_INSTANCE_SIGNATURE invalid"
        );
    }

    /// Hyprland 0.57.2 leaves `workspace.id` out for named workspaces (it
    /// prints the name); a monitor may show one by name alone too.
    const NAMED_MONITORS: &str = r#"[
        {"id":0,"name":"DP-1","activeWorkspace":{"name":"name:web"},
         "specialWorkspace":{"id":0,"name":""}},
        {"id":1,"name":"HDMI-A-1","activeWorkspace":{"id":2,"name":"2"},
         "specialWorkspace":{"id":0,"name":""}}
    ]"#;

    const NAMED_CLIENTS: &str = r#"[
        {"address":"0x1000","at":[0,0],"size":[100,100],"class":"shown-web",
         "workspace":{"name":"name:web"},"focusHistoryID":0},
        {"address":"0x2000","at":[0,0],"size":[100,100],"class":"offscreen-mail",
         "workspace":{"name":"name:mail"},"focusHistoryID":1},
        {"address":"0x3000","at":[0,0],"size":[100,100],"class":"shown-two",
         "workspace":{"id":2,"name":"2"},"focusHistoryID":2},
        {"address":"0x4000","at":[0,0],"size":[100,100],"class":"offscreen-three",
         "workspace":{"id":3,"name":"3"},"focusHistoryID":3},
        {"address":"0x5000","at":[0,0],"size":[100,100],"class":"no-workspace",
         "focusHistoryID":4},
        {"address":"0x6000","at":[0,0],"size":[100,100],"class":"shown-web-by-name",
         "workspace":{"id":-1337,"name":"name:web"},"focusHistoryID":5}
    ]"#;

    #[test]
    fn named_workspaces_are_matched_by_name_when_hyprland_omits_their_id() {
        let monitors = NAMED_MONITORS;
        let run = |_: &str, list: &[String], _: Duration| match list.join(" ").as_str() {
            "clients -j" => ok(NAMED_CLIENTS),
            "monitors -j" => ok(monitors),
            _ => ok("ok"),
        };
        let apps: Vec<String> = windows(&run).unwrap().into_iter().map(|w| w.app).collect();
        assert_eq!(apps, ["shown-web", "shown-two", "shown-web-by-name"]);
        assert_eq!(window(&run, 0x2000).unwrap(), None);
        assert_eq!(window(&run, 0x5000).unwrap(), None);
        assert_eq!(window(&run, 0x1000).unwrap().map(|w| w.id), Some(0x1000));

        // No monitor data: no workspace filter, as before.
        let blind = |_: &str, list: &[String], _: Duration| match list.join(" ").as_str() {
            "clients -j" => ok(NAMED_CLIENTS),
            _ => ok("not json"),
        };
        assert_eq!(windows(&blind).unwrap().len(), 6);
    }

    #[test]
    fn grim_takes_the_window_geometry_or_the_whole_screen() {
        assert_eq!(grim_args(None), ["-t", "png", "-"]);
        let w = Window {
            id: 1,
            pid: 1,
            app: String::new(),
            title: String::new(),
            x: -1919.6,
            y: 40.,
            width: 1260.4,
            height: 700.,
        };
        assert_eq!(
            grim_args(Some(&w)),
            ["-g", "-1920,40 1260x700", "-t", "png", "-"]
        );
    }

    #[test]
    fn captures_decode_grims_png() {
        let calls = RefCell::new(Vec::new());
        let grim = |program: &str, list: &[String], _: Duration| {
            calls
                .borrow_mut()
                .push(format!("{program} {}", list.join(" ")));
            Ok(Ran {
                ok: true,
                stdout: png(3, 2),
                stderr: Vec::new(),
            })
        };
        let picture = capture(&grim, None).unwrap();
        assert_eq!(picture.dimensions(), (3, 2));
        assert_eq!(picture.get_pixel(2, 1).0, [200, 10, 30]);
        assert_eq!(*calls.borrow(), ["grim -t png -"]);
        assert!(
            decode_png(b"jpeg?")
                .unwrap_err()
                .starts_with("grim's picture isn't a PNG")
        );
    }

    #[test]
    fn capture_errors_name_what_is_missing() {
        let missing = |_: &str, _: &[String], _: Duration| -> std::io::Result<Ran> {
            Err(std::io::ErrorKind::NotFound.into())
        };
        assert_eq!(
            capture(&missing, None).unwrap_err(),
            "screen capture on Wayland needs `grim` (wlr-screencopy); install it"
        );
        let refused = |_: &str, _: &[String], _: Duration| -> std::io::Result<Ran> {
            Ok(Ran {
                ok: false,
                stdout: Vec::new(),
                stderr: b"compositor doesn't support wlr-screencopy-unstable-v1\n".to_vec(),
            })
        };
        assert_eq!(
            capture(&refused, None).unwrap_err(),
            "grim couldn't capture the screen: compositor doesn't support wlr-screencopy-unstable-v1"
        );
    }

    const FOOT: u64 = 0x55d0_c8a1_b2c0;
    const CALCULATOR: u64 = 0x55d0_c8a1_f000;

    fn strings(list: &[&str]) -> Vec<String> {
        args(list)
    }

    #[test]
    fn clicks_and_scrolls_on_native_wayland_windows_are_refused_before_focusing() {
        let calls = RefCell::new(Vec::new());
        let run = hyprland(&calls, r#"{"address":"0x55d0c8a1b2c0"}"#);
        let foot = window(&run, FOOT).unwrap().unwrap();
        calls.borrow_mut().clear();
        let e = focus(&run, &foot, Some((5., 5.)), SOON, "failed").unwrap_err();
        assert_eq!(
            e,
            "clicking and scrolling native Wayland windows isn't supported yet; type and key work, and XWayland windows take all input"
        );
        assert!(!calls.borrow().iter().any(|c| c.contains("dispatch")));
    }

    #[test]
    fn native_wayland_windows_are_focused_for_keyboard_input() {
        let calls = RefCell::new(Vec::new());
        let run = hyprland(&calls, r#"{"address":"0x55d0c8a1b2c0"}"#);
        let foot = window(&run, FOOT).unwrap().unwrap();
        let now = focus(&run, &foot, None, SOON, "x").unwrap();
        assert_eq!(now, foot);
        assert!(
            calls
                .borrow()
                .contains(&"hyprctl dispatch focuswindow address:0x55d0c8a1b2c0".to_string())
        );
        let elsewhere = hyprland(&calls, r#"{"address":"0x55d0c8a1f000"}"#);
        let e = focus(&elsewhere, &foot, None, Duration::ZERO, "not in front");
        assert_eq!(e.unwrap_err(), "not in front");
    }

    #[test]
    fn wtype_types_text_with_dashes_newlines_and_tabs_as_keys() {
        assert_eq!(wtype_text_args("hello", false), strings(&["hello"]));
        assert_eq!(wtype_text_args("", false), Vec::<String>::new());
        assert_eq!(wtype_text_args("hi", true), strings(&["-d", "15", "hi"]));
        // A leading '-' would read as an option (and "-" alone as stdin).
        assert_eq!(
            wtype_text_args("-rf x", false),
            strings(&["-k", "minus", "rf x"])
        );
        assert_eq!(
            wtype_text_args("--", false),
            strings(&["-k", "minus", "-k", "minus"])
        );
        assert_eq!(wtype_text_args("a-b", false), strings(&["a-b"]));
        assert_eq!(
            wtype_text_args("a\nb\r\nc\rd", false),
            strings(&[
                "a", "-k", "Return", "b", "-k", "Return", "c", "-k", "Return", "d"
            ])
        );
        assert_eq!(
            wtype_text_args("\tx\n-flag\n", false),
            strings(&[
                "-k", "Tab", "x", "-k", "Return", "-k", "minus", "flag", "-k", "Return"
            ])
        );
        assert_eq!(
            wtype_text_args("héllo 🎉 日本", false),
            strings(&["héllo 🎉 日本"])
        );
    }

    fn chord(text: &str) -> Chord {
        gentle_core::screen::parse_chord(text).unwrap()
    }

    #[test]
    fn wtype_presses_chords_modifiers_first_released_in_reverse() {
        assert_eq!(wtype_key_args(&chord("enter")), strings(&["-k", "Return"]));
        assert_eq!(
            wtype_key_args(&chord("ctrl+shift+tab")),
            strings(&[
                "-M", "ctrl", "-M", "shift", "-k", "Tab", "-m", "shift", "-m", "ctrl"
            ])
        );
        assert_eq!(
            wtype_key_args(&chord("cmd+alt+s")),
            strings(&[
                "-M", "logo", "-M", "alt", "-k", "s", "-m", "alt", "-m", "logo"
            ])
        );
        assert_eq!(
            wtype_key_args(&chord("alt+f4")),
            strings(&["-M", "alt", "-k", "F4", "-m", "alt"])
        );
        assert_eq!(
            wtype_key_args(&chord("ctrl+/")),
            strings(&["-M", "ctrl", "-k", "U002F", "-m", "ctrl"])
        );
        let names: Vec<String> = [
            "escape",
            "backspace",
            "delete",
            "space",
            "left",
            "up",
            "right",
            "down",
            "home",
            "end",
            "pageup",
            "pagedown",
            "1",
        ]
        .iter()
        .map(|k| wtype_key_args(&chord(k))[1].clone())
        .collect();
        assert_eq!(
            names,
            strings(&[
                "Escape",
                "BackSpace",
                "Delete",
                "space",
                "Left",
                "Up",
                "Right",
                "Down",
                "Home",
                "End",
                "Page_Up",
                "Page_Down",
                "1",
            ])
        );
    }

    #[test]
    fn keyboard_input_goes_through_wtype_only_for_native_windows() {
        let calls = RefCell::new(Vec::new());
        let run = hyprland(&calls, "{}");
        let foot = window(&run, FOOT).unwrap().unwrap();
        let calculator = window(&run, CALCULATOR).unwrap().unwrap();
        calls.borrow_mut().clear();
        assert_eq!(type_text(&run, &foot, "-x\n", false), Ok(true));
        assert_eq!(key(&run, &foot, &chord("ctrl+s")), Ok(true));
        let wtype: Vec<String> = calls
            .borrow()
            .iter()
            .filter(|c| c.starts_with("wtype"))
            .cloned()
            .collect();
        assert_eq!(
            wtype,
            ["wtype -k minus x -k Return", "wtype -M ctrl -k s -m ctrl"]
        );
        calls.borrow_mut().clear();
        // XWayland windows keep XTEST: nothing runs wtype.
        assert_eq!(type_text(&run, &calculator, "hi", false), Ok(false));
        assert_eq!(key(&run, &calculator, &chord("enter")), Ok(false));
        assert!(!calls.borrow().iter().any(|c| c.starts_with("wtype")));
        // Empty text sends nothing.
        assert_eq!(type_text(&run, &foot, "", false), Ok(true));
        assert!(!calls.borrow().iter().any(|c| c.starts_with("wtype")));
        let gone = Window { id: 0x1234, ..foot };
        assert_eq!(
            type_text(&run, &gone, "x", false).unwrap_err(),
            "no such window (see `gentle-screen windows`)"
        );
    }

    #[test]
    fn wtype_gets_the_time_its_typing_delay_needs() {
        // wtype waits 4 ms for every key on its own, so a long text needs
        // more than the general limit even without a delay between keys.
        let text = "x".repeat(3000);
        let quick = wtype_limit(&wtype_text_args(&text, false));
        assert!(
            quick >= LIMIT + Duration::from_millis(4 * 3000),
            "{quick:?}"
        );
        let slow = wtype_limit(&wtype_text_args(&text, true));
        assert!(
            slow >= LIMIT + Duration::from_millis((15 + 4) * 3000),
            "{slow:?}"
        );
        // Keys sent as `-k` count too (newlines, tabs, leading dashes).
        let keys = wtype_limit(&wtype_text_args("--a\nb\tc", true));
        assert!(
            keys >= LIMIT + Duration::from_millis((15 + 4) * 7),
            "{keys:?}"
        );

        let given = RefCell::new(Vec::new());
        let run = |program: &str, list: &[String], limit: Duration| {
            if program == "wtype" {
                given.borrow_mut().push(limit);
                return Ok(Ran {
                    ok: true,
                    stdout: Vec::new(),
                    stderr: Vec::new(),
                });
            }
            hyprland(&RefCell::new(Vec::new()), "{}")(program, list, limit)
        };
        let foot = Window {
            id: FOOT,
            pid: 4242,
            app: "foot".into(),
            title: String::new(),
            x: 0.,
            y: 0.,
            width: 1.,
            height: 1.,
        };
        assert!(type_text(&run, &foot, &text, true).unwrap());
        assert_eq!(given.borrow().as_slice(), [slow]);
    }

    #[test]
    fn wtype_errors_name_what_is_missing_and_what_it_printed() {
        fn with_wtype(
            wtype: impl Fn() -> std::io::Result<Ran>,
        ) -> impl Fn(&str, &[String], Duration) -> std::io::Result<Ran> {
            move |program, list, limit| {
                if program == "wtype" {
                    return wtype();
                }
                hyprland(&RefCell::new(Vec::new()), "{}")(program, list, limit)
            }
        }
        let foot = Window {
            id: FOOT,
            pid: 4242,
            app: "foot".into(),
            title: String::new(),
            x: 0.,
            y: 0.,
            width: 1.,
            height: 1.,
        };
        let missing = with_wtype(|| Err(std::io::ErrorKind::NotFound.into()));
        assert_eq!(
            type_text(&missing, &foot, "x", false).unwrap_err(),
            "typing into native Wayland windows needs `wtype` (virtual-keyboard); install it"
        );
        assert_eq!(
            key(&missing, &foot, &chord("enter")).unwrap_err(),
            WTYPE_MISSING
        );
        let refused = with_wtype(|| {
            Ok(Ran {
                ok: false,
                stdout: b"partial\n".to_vec(),
                stderr: b"Compositor does not support the virtual keyboard protocol\n".to_vec(),
            })
        });
        assert_eq!(
            type_text(&refused, &foot, "x", false).unwrap_err(),
            "wtype couldn't type: Compositor does not support the virtual keyboard protocol; partial"
        );
        let denied = with_wtype(|| Err(std::io::ErrorKind::PermissionDenied.into()));
        assert!(
            key(&denied, &foot, &chord("enter"))
                .unwrap_err()
                .starts_with("wtype couldn't run: "),
        );
    }

    /// Hyprland 0.57 with a Lua config refuses the classic dispatcher
    /// (`dispatch in lua is a shorthand for hl.dispatch(...)`, on stdout,
    /// exit 7); focus then goes through `hl.dsp.focus`.
    #[test]
    fn a_lua_configured_hyprland_is_focused_through_hl_dsp_focus() {
        let calls = RefCell::new(Vec::new());
        let base = hyprland(&calls, r#"{"address":"0x55d0c8a1f000"}"#);
        let run = |program: &str, list: &[String], limit: Duration| {
            if list.first().map(String::as_str) == Some("dispatch")
                && list.get(1).map(String::as_str) == Some("focuswindow")
            {
                base(program, list, limit)?;
                return Ok(Ran {
                    ok: false,
                    stdout: b"error: 3 ')' expected near 'address'\n \xe2\x86\x92 Note: dispatch in lua is a shorthand for hl.dispatch(...)\n".to_vec(),
                    stderr: Vec::new(),
                });
            }
            base(program, list, limit)
        };
        let calculator = window(&run, 0x55d0_c8a1_f000).unwrap().unwrap();
        let now = focus(&run, &calculator, None, SOON, "x").unwrap();
        assert_eq!(now, calculator);
        assert!(calls.borrow().contains(
            &r#"hyprctl dispatch hl.dsp.focus({ window = "address:0x55d0c8a1f000" })"#.to_string()
        ));
    }

    /// A failing hyprctl names what it printed, even when that is on stdout.
    #[test]
    fn a_failing_hyprctl_reports_its_output() {
        let run = |_: &str, _: &[String], _: Duration| {
            Ok(Ran {
                ok: false,
                stdout: b"error: no such dispatcher\n".to_vec(),
                stderr: Vec::new(),
            })
        };
        assert_eq!(
            hyprctl(&run, &["dispatch", "x"]).unwrap_err(),
            "hyprctl dispatch x failed: error: no such dispatcher"
        );
    }

    #[test]
    fn xwayland_windows_are_focused_through_hyprctl() {
        let calls = RefCell::new(Vec::new());
        let run = hyprland(&calls, r#"{"address":"0x55d0c8a1f000"}"#);
        let calculator = window(&run, 0x55d0_c8a1_f000).unwrap().unwrap();
        let now = focus(&run, &calculator, Some((10., 10.)), SOON, "x").unwrap();
        assert_eq!(now, calculator);
        assert!(
            calls
                .borrow()
                .contains(&"hyprctl dispatch focuswindow address:0x55d0c8a1f000".to_string())
        );

        let elsewhere = hyprland(&calls, r#"{"address":"0x55d0c8a1b2c0"}"#);
        let e = focus(
            &elsewhere,
            &calculator,
            None,
            Duration::from_millis(50),
            "not in front",
        );
        assert_eq!(e.unwrap_err(), "not in front");
    }

    /// A `focus` wait the fake Hyprland answers well within.
    const SOON: Duration = Duration::from_secs(5);

    #[test]
    fn focus_bounds_every_hyprctl_call_by_the_time_left() {
        let calls = RefCell::new(Vec::new());
        let limits = RefCell::new(Vec::new());
        let base = hyprland(&calls, r#"{"address":"0x55d0c8a1f000"}"#);
        let run = |program: &str, list: &[String], limit: Duration| {
            limits
                .borrow_mut()
                .push((format!("{program} {}", list.join(" ")), limit));
            base(program, list, limit)
        };
        let calculator = window(&run, 0x55d0_c8a1_f000).unwrap().unwrap();
        // Outside `focus`, calls get the generous default bound.
        assert!(limits.borrow().iter().all(|(_, l)| *l == LIMIT));
        limits.borrow_mut().clear();

        let wait = Duration::from_millis(1500);
        focus(&run, &calculator, Some((10., 10.)), wait, "x").unwrap();
        let seen = limits.borrow();
        let lines: Vec<&str> = seen.iter().map(|(l, _)| l.as_str()).collect();
        assert_eq!(
            lines,
            [
                "hyprctl clients -j",
                "hyprctl monitors -j",
                "hyprctl dispatch focuswindow address:0x55d0c8a1f000",
                "hyprctl activewindow -j",
                "hyprctl clients -j",
                "hyprctl monitors -j",
            ]
        );
        for (line, limit) in seen.iter() {
            assert!(!limit.is_zero() && *limit <= wait, "{line}: {limit:?}");
        }
    }

    /// A Hyprland where the call `stalls` picks hangs: like the real runner,
    /// it gives up when its limit runs out.
    type Stalls<'a> = &'a dyn Fn(&str, usize) -> bool;

    fn stalled(
        stalls: Stalls<'_>,
    ) -> impl Fn(&str, &[String], Duration) -> std::io::Result<Ran> + '_ {
        let seen = RefCell::new(Vec::<String>::new());
        move |_, list, limit| {
            let line = list.join(" ");
            let nth = seen.borrow().iter().filter(|l| **l == line).count();
            seen.borrow_mut().push(line.clone());
            if stalls(&line, nth) {
                std::thread::sleep(limit);
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "timed out",
                ));
            }
            match line.as_str() {
                "clients -j" => ok(CLIENTS),
                "monitors -j" => ok(MONITORS),
                "activewindow -j" => ok(r#"{"address":"0x55d0c8a1f000"}"#),
                "dispatch focuswindow address:0x55d0c8a1f000" => Ok(Ran {
                    ok: false,
                    stdout: b"lua config\n".to_vec(),
                    stderr: Vec::new(),
                }),
                _ => ok("ok"),
            }
        }
    }

    #[test]
    fn a_stalled_hyprctl_ends_focus_with_the_failure_by_its_deadline() {
        let calculator = window(&stalled(&|_, _| false), 0x55d0_c8a1_f000)
            .unwrap()
            .unwrap();
        let wait = Duration::from_millis(200);
        let cases: [(&str, Stalls); 5] = [
            ("lookup", &|l, _| l == "clients -j"),
            ("dispatch", &|l, _| l.starts_with("dispatch focuswindow")),
            ("lua dispatch", &|l, _| {
                l.starts_with("dispatch hl.dsp.focus")
            }),
            ("activewindow", &|l, _| l == "activewindow -j"),
            ("windows", &|l, nth| l == "clients -j" && nth > 0),
        ];
        for (what, stalls) in cases {
            let run = stalled(stalls);
            let start = Instant::now();
            let e = focus(&run, &calculator, Some((10., 10.)), wait, "failed");
            assert_eq!(e.unwrap_err(), "failed", "{what}");
            let took = start.elapsed();
            assert!(took < wait + Duration::from_millis(150), "{what}: {took:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_system_runner_kills_and_reaps_a_child_past_its_limit() {
        let start = Instant::now();
        let e = system("sleep", &args(&["5"]), Duration::from_millis(100)).err();
        assert_eq!(e.map(|e| e.kind()), Some(std::io::ErrorKind::TimedOut));
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "{:?}",
            start.elapsed()
        );

        // Within its limit: exit status and both outputs, a big one included.
        let script = "printf err >&2; printf out; head -c 300000 /dev/zero; exit 3";
        let r = system("sh", &args(&["-c", script]), LIMIT).unwrap();
        assert!(!r.ok);
        assert_eq!(r.stdout.len(), 3 + 300_000);
        assert!(r.stdout.starts_with(b"out"));
        assert_eq!(r.stderr, b"err");
        assert!(system("true", &[], LIMIT).unwrap().ok);
    }

    /// A wrapper that exits while a child it left behind keeps its stdout
    /// open: collecting the output still ends by the limit.
    #[cfg(unix)]
    #[test]
    fn the_limit_also_bounds_output_a_leftover_child_holds_open() {
        let start = Instant::now();
        let e = system(
            "sh",
            &args(&["-c", "printf out; sleep 5 & exit 0"]),
            Duration::from_millis(300),
        )
        .err();
        assert_eq!(e.map(|e| e.kind()), Some(std::io::ErrorKind::TimedOut));
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "{:?}",
            start.elapsed()
        );
    }
}
