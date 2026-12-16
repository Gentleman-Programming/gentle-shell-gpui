//! Agents using desktop apps, as they use pages with `gentle-browser`: the
//! operations a `gentle-screen` command (or the `screen` tool) asks for —
//! launch an app, list windows, capture one, click, type and press keys in
//! it — how its command line reads, how a key chord is named, and which
//! path input takes on macOS (in the background or through the front). The
//! app runs them through the OS (`features/screen`); this module only reads,
//! decides and words them.
//!
//! Input reaches apps `gentle-screen launch` started (and their child
//! processes) as always: see [`is_launched`]. Any other app needs the user's
//! live desktop-control grant ([`crate::screen_desktop`]).

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    /// Windows on screen, optionally only an app's (by name) or a process's.
    Windows {
        #[serde(default)]
        app: Option<String>,
        #[serde(default)]
        pid: Option<u32>,
    },
    /// Start `command` and wait (up to `wait` seconds, 20 by default) for
    /// its first window. `app` names the app when the command hands off to
    /// another process (`open -a Calculator`).
    Launch {
        command: Vec<String>,
        #[serde(default)]
        cwd: Option<String>,
        #[serde(default)]
        app: Option<String>,
        #[serde(default)]
        wait: Option<f64>,
    },
    /// A PNG of a window (by id), of an app's or a process's front window,
    /// or of the whole screen when none is named. Its pixels are the
    /// window's coordinates for `click`.
    Screenshot {
        #[serde(default)]
        window: Option<u64>,
        #[serde(default)]
        app: Option<String>,
        #[serde(default)]
        pid: Option<u32>,
    },
    /// Click at `x`, `y` in the window (its screenshot's pixels), or at a
    /// point of the whole screen with `screen` (desktop control only).
    /// `foreground` (on every input op) skips the background path.
    Click {
        #[serde(default)]
        window: Option<u64>,
        #[serde(default)]
        screen: bool,
        x: f64,
        y: f64,
        #[serde(default)]
        button: Button,
        #[serde(default = "one")]
        count: u8,
        #[serde(default)]
        foreground: bool,
    },
    /// Type `text` into the window's focused field.
    Type {
        window: u64,
        text: String,
        #[serde(default)]
        foreground: bool,
    },
    /// Press keys: `enter`, `cmd+s`, `ctrl+shift+tab`; several, spaced.
    Key {
        window: u64,
        keys: String,
        #[serde(default)]
        foreground: bool,
    },
    /// Scroll by `dy` (positive is down) at `x`, `y`, or the window's middle;
    /// with `screen`, of the whole screen (desktop control only).
    Scroll {
        #[serde(default)]
        window: Option<u64>,
        #[serde(default)]
        screen: bool,
        #[serde(default)]
        x: Option<f64>,
        #[serde(default)]
        y: Option<f64>,
        dy: f64,
        #[serde(default)]
        foreground: bool,
    },
    /// Stop an app `launch` started.
    Quit { pid: u32 },
}

fn one() -> u8 {
    1
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Button {
    #[default]
    Left,
    Right,
    Middle,
}

impl Op {
    /// The window an input op drives.
    pub fn input_window(&self) -> Option<u64> {
        match self {
            Op::Click { window, .. } | Op::Scroll { window, .. } => *window,
            Op::Type { window, .. } | Op::Key { window, .. } => Some(*window),
            _ => None,
        }
    }

    /// Whether an input op asked for the foreground path only
    /// (`--foreground`, `"foreground": true`).
    pub fn foreground_only(&self) -> bool {
        match self {
            Op::Click { foreground, .. }
            | Op::Type { foreground, .. }
            | Op::Key { foreground, .. }
            | Op::Scroll { foreground, .. } => *foreground,
            _ => false,
        }
    }
}

/// One window, as `windows` lists it. Coordinates are the OS's for input
/// (points on macOS, pixels on Windows and Linux), top-left origin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Window {
    pub id: u64,
    pub pid: u32,
    pub app: String,
    pub title: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// The answer the command prints: `{"ok": …}` or `{"error": {kind, message}}`.
pub fn ok(value: Value) -> Value {
    json!({ "ok": value })
}

pub fn error(kind: &str, message: impl Into<String>) -> Value {
    json!({ "error": { "kind": kind, "message": message.into() } })
}

/// Whether input may reach a window of `pid` without a desktop-control
/// grant: it is a process `launch` started, or one of their children
/// (`parent` names a process's parent).
pub fn is_launched(pid: u32, launched: &[u32], parent: impl Fn(u32) -> Option<u32>) -> bool {
    let mut current = Some(pid);
    // A process tree is shallow; the bound only guards a cycle.
    for _ in 0..64 {
        let Some(p) = current else {
            return false;
        };
        if launched.contains(&p) {
            return true;
        }
        if p <= 1 {
            return false;
        }
        current = parent(p).filter(|parent| *parent != p);
    }
    false
}

/// A process `launch` started, as `launched.json` keeps it: its pid and
/// when it started (seconds since the epoch), so a reused pid or a pid
/// written into the file by hand is not taken for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Launch {
    pub pid: u32,
    pub started: u64,
}

/// The launches in `launched.json`'s `text` whose process still runs and
/// started when recorded, give or take the second a clock adjustment can
/// move it (`started` gives a running process's start time). Anything else,
/// an older bare list of pids included, counts for nothing.
pub fn verified_launches(text: &str, started: impl Fn(u32) -> Option<u64>) -> Vec<Launch> {
    serde_json::from_str::<Vec<Launch>>(text)
        .unwrap_or_default()
        .into_iter()
        .filter(|l| started(l.pid).is_some_and(|now| now.abs_diff(l.started) <= 1))
        .collect()
}

/// The window `windows` names by app (case-insensitive substring of the
/// app's name) or pid: the first one listed, which is the frontmost.
pub fn pick<'a>(windows: &'a [Window], app: Option<&str>, pid: Option<u32>) -> Option<&'a Window> {
    windows.iter().find(|w| matches(w, app, pid))
}

/// `w` belongs to `app` (case-insensitive substring) and `pid`, when given.
pub fn matches(w: &Window, app: Option<&str>, pid: Option<u32>) -> bool {
    app.is_none_or(|app| w.app.to_lowercase().contains(&app.to_lowercase()))
        && pid.is_none_or(|pid| w.pid == pid)
}

/// Whether input for `target` would reach its app, judged from `windows`
/// listed frontmost first after bringing it forward: the frontmost window
/// at `at` (a point in `target`'s own coordinates) for a click or scroll;
/// for keys and text, whether its app has the keyboard (`focused`), since
/// a desktop shell's bars stay above every window without taking keys. Another app's window
/// there (another app, or Gentle Shell asking the user something) means no.
pub fn reaches(windows: &[Window], target: &Window, at: Option<(f64, f64)>, focused: bool) -> bool {
    // Where the window is now: raising it may have moved it (restored from
    // minimized, placed by the window manager).
    let Some(target) = windows.iter().find(|w| w.id == target.id) else {
        return false;
    };
    let front = match at {
        None => return focused,
        Some((x, y)) => {
            let (x, y) = (target.x + x, target.y + y);
            windows
                .iter()
                .find(|w| (w.x..w.x + w.width).contains(&x) && (w.y..w.y + w.height).contains(&y))
        }
    };
    front.is_some_and(|w| w.pid == target.pid)
}

// ── Keys ────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Modifiers {
    /// ⌘ on macOS; the Windows key elsewhere.
    pub cmd: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    /// A character key, lowercase (`a`, `1`, `/`).
    Char(char),
    Enter,
    Tab,
    Escape,
    Backspace,
    Delete,
    Space,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    /// F1–F12.
    F(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chord {
    pub modifiers: Modifiers,
    pub key: Key,
}

/// `cmd+shift+s`, `Enter`, `ctrl+tab`: modifiers then one key, joined by
/// `+`. `meta`/`super`/`win` read as cmd, `option`/`opt` as alt, `control`
/// as ctrl.
pub fn parse_chord(text: &str) -> Result<Chord, String> {
    let bad = || format!("not a key: {text}");
    let parts: Vec<&str> = text.split('+').map(str::trim).collect();
    let (key, mods) = parts.split_last().ok_or_else(bad)?;
    let mut modifiers = Modifiers::default();
    for m in mods {
        match m.to_lowercase().as_str() {
            "cmd" | "command" | "meta" | "super" | "win" => modifiers.cmd = true,
            "ctrl" | "control" => modifiers.ctrl = true,
            "alt" | "option" | "opt" => modifiers.alt = true,
            "shift" => modifiers.shift = true,
            _ => return Err(bad()),
        }
    }
    let lower = key.to_lowercase();
    let key = match lower.as_str() {
        "enter" | "return" => Key::Enter,
        "tab" => Key::Tab,
        "esc" | "escape" => Key::Escape,
        "backspace" => Key::Backspace,
        "delete" | "del" => Key::Delete,
        "space" => Key::Space,
        "up" => Key::Up,
        "down" => Key::Down,
        "left" => Key::Left,
        "right" => Key::Right,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        f if f.len() >= 2
            && f.starts_with('f')
            && f[1..].parse::<u8>().is_ok_and(|n| (1..=12).contains(&n)) =>
        {
            Key::F(f[1..].parse().map_err(|_| bad())?)
        }
        _ => {
            let mut chars = lower.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) if !c.is_whitespace() => Key::Char(c),
                _ => return Err(bad()),
            }
        }
    };
    Ok(Chord { modifiers, key })
}

/// Every chord in `keys` (space-separated).
pub fn parse_keys(keys: &str) -> Result<Vec<Chord>, String> {
    let chords: Result<Vec<Chord>, String> = keys.split_whitespace().map(parse_chord).collect();
    match chords {
        Ok(c) if c.is_empty() => Err("no keys given".into()),
        other => other,
    }
}

// ── Which path input takes (macOS) ──────────────────────────────────────────

/// The path an input op took, in its answer. `background`: Accessibility or
/// events posted to the app's process, with the app left behind and the
/// user's pointer where it was. `foreground`: the app brought to the front
/// and events at the window's place (the pointer moves), as on Windows and
/// Linux always.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Background,
    Foreground,
}

/// An Accessibility element, as a background click sees it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AxElement {
    pub role: String,
    pub subrole: String,
    /// It offers `AXPress`.
    pub pressable: bool,
    /// Its `AXFocused` is settable.
    pub focusable: bool,
}

/// What a click does without the foreground: press element `n` of the
/// chain, focus the first (a text input, caret at the point), or nothing
/// (the foreground path clicks).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClickRoute {
    Press(usize),
    Focus,
    Foreground,
}

/// How many elements, from the one at the point up through its parents,
/// a click looks at for a control to press.
pub const CLICK_DEPTH: usize = 5;

/// Whether an Accessibility action or value that answered `code` may have
/// run. An error doesn't prove it didn't (a press that opens a menu, or a
/// slow handler, times out after acting: `kAXErrorCannotComplete`), so only
/// the errors that say it never reached the element leave it unsent:
/// IllegalArgument, InvalidUIElement, AttributeUnsupported,
/// ActionUnsupported, NotImplemented and APIDisabled.
pub fn ax_action_sent(code: i32) -> bool {
    !matches!(code, -25201 | -25202 | -25205 | -25206 | -25208 | -25211)
}

/// Controls a press actuates. Web content gives `AXPress` to any clickable
/// `AXGroup` too (VS Code's editor lines): pressing one reports success and
/// does nothing a click would (no focus, no caret), so those aren't here.
const CONTROLS: [&str; 8] = [
    "AXButton",
    "AXRadioButton",
    "AXCheckBox",
    "AXLink",
    "AXMenuItem",
    "AXMenuButton",
    "AXPopUpButton",
    "AXDisclosureTriangle",
];
const TEXT_INPUTS: [&str; 4] = ["AXTextField", "AXTextArea", "AXComboBox", "AXSearchField"];
/// Roles whose press would act on a whole region, not a control: the walk
/// up from the element at the point stops there.
const CONTAINERS: [&str; 5] = [
    "AXWindow",
    "AXWebArea",
    "AXApplication",
    "AXScrollArea",
    "AXSplitGroup",
];
/// A window's title-bar buttons. Pressing one through Accessibility
/// actuates it for real: the green one entered full screen, which switched
/// Spaces and brought the app forward.
const TITLE_BAR: [&str; 4] = [
    "AXCloseButton",
    "AXMinimizeButton",
    "AXZoomButton",
    "AXFullScreenButton",
];

/// Whether `role` is a control a press actuates.
pub fn is_control(role: &str) -> bool {
    CONTROLS.contains(&role)
}

/// Whether `role` takes text (focus and caret through Accessibility).
pub fn is_text_input(role: &str) -> bool {
    TEXT_INPUTS.contains(&role)
}

/// Whether a click may have a background route: a single left click.
/// Accessibility has no right, middle or double click, and posted mouse
/// clicks don't act in an app that isn't active.
pub fn may_click_in_background(button: Button, count: u8) -> bool {
    button == Button::Left && count <= 1
}

/// The background route of a click, from the element at the point and its
/// parents (`chain`, at most [`CLICK_DEPTH`] are read): the first pressable
/// control up to a region (never a title-bar button), else the text input
/// at the point, else none (the foreground clicks).
pub fn click_route(button: Button, count: u8, chain: &[AxElement]) -> ClickRoute {
    if !may_click_in_background(button, count) {
        return ClickRoute::Foreground;
    }
    for (n, el) in chain.iter().take(CLICK_DEPTH).enumerate() {
        if CONTAINERS.contains(&el.role.as_str()) {
            break;
        }
        if TITLE_BAR.contains(&el.subrole.as_str()) {
            return ClickRoute::Foreground;
        }
        if is_control(&el.role) && el.pressable {
            return ClickRoute::Press(n);
        }
    }
    match chain.first() {
        Some(el) if is_text_input(&el.role) && el.focusable => ClickRoute::Focus,
        _ => ClickRoute::Foreground,
    }
}

/// Where a click in a text input puts the caret: `character` is
/// Accessibility's answer for the point (`AXRangeForPosition`: location and
/// length), `text_len` the input's length in UTF-16 units. Before that
/// character; past the text (below its last line) the answer has no
/// character, `(0, 0)`, and a click there puts the caret at the end.
pub fn caret_at(character: (i64, i64), text_len: i64) -> i64 {
    match character {
        (location, length) if length > 0 => location,
        _ => text_len,
    }
}

/// Whether `chords` can go to the app's process in the background: none
/// holds ⌘. Menu key equivalents (⌘A, ⌘S) only run in the active app, so
/// one ⌘ chord sends the whole op through the front.
pub fn keys_in_background(chords: &[Chord]) -> bool {
    chords.iter().all(|c| !c.modifiers.cmd)
}

// ── The command line ────────────────────────────────────────────────────────

pub const USAGE: &str = "\
gentle-screen: launch desktop apps, look at their windows and use them

  gentle-screen launch [--app NAME] [--wait S] [--cwd DIR] -- <command…>
  gentle-screen windows [--app NAME] [--pid N]
  gentle-screen screenshot [--window ID | --app NAME | --pid N]   (the whole screen without one)
  gentle-screen click <window> <x> <y> [--right] [--double] [--foreground]
  gentle-screen click --screen <x> <y> [--right] [--double]   (a point of the whole screen)
  gentle-screen type <window> <text> [--foreground]
  gentle-screen key <window> <keys> [--foreground]   enter, cmd+s, ctrl+shift+tab (several, spaced)
  gentle-screen scroll <window> <dy> [--at X,Y] [--foreground]
  gentle-screen scroll --screen <dy> [--at X,Y]
  gentle-screen quit <pid>
  gentle-screen --json '<op>'

x and y are pixels of that window's screenshot (with --screen, of the whole
screen's). Input reaches apps `launch` started; any other app (and every
--screen point) needs an active desktop-control grant in Gentle Shell. Listing
windows and taking screenshots do not require a grant. On macOS input to an
app `launch` started reaches it in the background when it can (your pointer
and front app stay), else brings it to the front and moves the pointer; each
answer says which: \"mode\": \"background\" or \"foreground\" (always
\"foreground\" with a grant). --foreground always brings it to the front.
Answers {\"ok\": …} or {\"error\": {\"kind\", \"message\"}} (exit 1).";

/// The op in `gentle-screen`'s arguments.
pub fn parse_args(args: &[String]) -> Result<Op, String> {
    // `launch … -- command`: everything after `--` is the command.
    let (args, command) = match args.iter().position(|a| a == "--") {
        Some(at) => (&args[..at], args[at + 1..].to_vec()),
        None => (args, Vec::new()),
    };
    let mut words: Vec<&str> = Vec::new();
    let mut flags: Vec<(&str, Option<&str>)> = Vec::new();
    let valued = [
        "--app", "--pid", "--window", "--wait", "--cwd", "--at", "--json",
    ];
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if valued.contains(&arg) {
            flags.push((arg, args.get(i + 1).map(String::as_str)));
            i += 2;
        } else if arg.starts_with("--") && arg.len() > 2 {
            flags.push((arg, None));
            i += 1;
        } else {
            words.push(arg);
            i += 1;
        }
    }
    let flag = |name: &str| flags.iter().find(|(f, _)| *f == name).and_then(|(_, v)| *v);
    let has = |name: &str| flags.iter().any(|(f, _)| *f == name);
    if let Some(json) = flag("--json") {
        let op: Op = serde_json::from_str(json).map_err(|e| format!("--json: {e}"))?;
        // A missing window is never taken for the whole screen.
        return match op {
            Op::Click { window, screen, .. } | Op::Scroll { window, screen, .. }
                if window.is_some() == screen =>
            {
                Err("--json: click and scroll need a window or \"screen\": true, not both".into())
            }
            op => Ok(op),
        };
    }
    let usage = || USAGE.to_string();
    let word = |n: usize| words.get(n).copied().ok_or_else(usage);
    let number = |text: &str, what: &str| -> Result<f64, String> {
        text.parse::<f64>()
            .map_err(|_| format!("{what} must be a number"))
    };
    let window = || -> Result<u64, String> {
        word(1)?
            .parse()
            .map_err(|_| "the window is its id, from `gentle-screen windows`".to_string())
    };
    let pid = |text: Option<&str>| -> Result<Option<u32>, String> {
        text.map(|p| {
            p.parse()
                .map_err(|_| "--pid takes a process id".to_string())
        })
        .transpose()
    };
    match word(0)? {
        "windows" => Ok(Op::Windows {
            app: flag("--app").map(str::to_string),
            pid: pid(flag("--pid"))?,
        }),
        "launch" => {
            if command.is_empty() {
                return Err("launch needs a command after `--`".into());
            }
            Ok(Op::Launch {
                command,
                cwd: flag("--cwd").map(str::to_string),
                app: flag("--app").map(str::to_string),
                wait: flag("--wait").map(|w| number(w, "--wait")).transpose()?,
            })
        }
        "screenshot" => Ok(Op::Screenshot {
            window: flag("--window")
                .map(|w| {
                    w.parse()
                        .map_err(|_| "--window takes a window id".to_string())
                })
                .transpose()?,
            app: flag("--app").map(str::to_string),
            pid: pid(flag("--pid"))?,
        }),
        "click" => {
            // `--screen`: a point of the whole screen, with no window word.
            let screen = has("--screen");
            let (window, at) = if screen {
                // Exactly x and y: an extra word or a `--window` means a
                // window was meant.
                if words.len() != 3 || has("--window") {
                    return Err(usage());
                }
                (None, 1)
            } else {
                (Some(window()?), 2)
            };
            Ok(Op::Click {
                window,
                screen,
                x: number(word(at)?, "x")?,
                y: number(word(at + 1)?, "y")?,
                button: if has("--right") {
                    Button::Right
                } else if has("--middle") {
                    Button::Middle
                } else {
                    Button::Left
                },
                count: if has("--double") { 2 } else { 1 },
                foreground: has("--foreground"),
            })
        }
        "type" => Ok(Op::Type {
            window: window()?,
            text: words
                .get(2..)
                .filter(|w| !w.is_empty())
                .ok_or_else(usage)?
                .join(" "),
            foreground: has("--foreground"),
        }),
        "key" => {
            let keys = words
                .get(2..)
                .filter(|w| !w.is_empty())
                .ok_or_else(usage)?
                .join(" ");
            parse_keys(&keys)?;
            Ok(Op::Key {
                window: window()?,
                keys,
                foreground: has("--foreground"),
            })
        }
        "scroll" => {
            let at = flag("--at")
                .map(|at| {
                    let (x, y) = at.split_once(',').ok_or("--at takes X,Y")?;
                    Ok::<_, String>((number(x.trim(), "x")?, number(y.trim(), "y")?))
                })
                .transpose()?;
            let screen = has("--screen");
            let (window, first) = if screen {
                // Exactly dy: an extra word or a `--window` means a window
                // was meant.
                if words.len() != 2 || has("--window") {
                    return Err(usage());
                }
                (None, 1)
            } else {
                (Some(window()?), 2)
            };
            Ok(Op::Scroll {
                window,
                screen,
                dy: number(word(first)?, "dy")?,
                x: at.map(|a| a.0),
                y: at.map(|a| a.1),
                foreground: has("--foreground"),
            })
        }
        "quit" => Ok(Op::Quit {
            pid: word(1)?
                .parse()
                .map_err(|_| "quit takes a process id".to_string())?,
        }),
        _ => Err(usage()),
    }
}

#[cfg(test)]
mod tests {
    /// An Accessibility error doesn't prove the action didn't run: only the
    /// errors that say it never reached the element leave it unsent.
    #[test]
    fn only_refusals_leave_an_accessibility_action_unsent() {
        assert!(ax_action_sent(0));
        // kAXErrorCannotComplete: a press that opened a menu timed out.
        assert!(ax_action_sent(-25204));
        assert!(ax_action_sent(-25200));
        for refused in [-25201, -25202, -25205, -25206, -25208, -25211] {
            assert!(!ax_action_sent(refused), "{refused}");
        }
    }

    #[test]
    fn foreground_must_be_a_boolean() {
        let bad = r#"{"op":"click","window":1,"x":1,"y":1,"foreground":"yes"}"#;
        assert!(serde_json::from_str::<Op>(bad).is_err());
        let scroll = r#"{"op":"scroll","window":1,"dy":3,"foreground":true}"#;
        assert!(
            serde_json::from_str::<Op>(scroll)
                .unwrap()
                .foreground_only()
        );
    }

    #[test]
    fn mode_answers_in_snake_case() {
        assert_eq!(
            serde_json::to_value(Mode::Background).unwrap(),
            "background"
        );
        assert_eq!(
            serde_json::to_value(Mode::Foreground).unwrap(),
            "foreground"
        );
    }

    #[test]
    fn nested_title_bar_buttons_stay_in_the_foreground() {
        let chain = [
            el("AXStaticText", "", false, false),
            el("AXButton", "AXFullScreenButton", true, false),
            el("AXWindow", "", false, false),
        ];
        assert_eq!(click_route(Button::Left, 1, &chain), ClickRoute::Foreground);
    }

    use super::*;

    fn args(line: &str) -> Vec<String> {
        line.split(' ').map(str::to_string).collect()
    }

    #[test]
    fn the_command_line_reads_each_op() {
        assert_eq!(
            parse_args(&args(
                "launch --app Calculator --wait 5 -- open -a Calculator"
            ))
            .unwrap(),
            Op::Launch {
                command: vec!["open".into(), "-a".into(), "Calculator".into()],
                cwd: None,
                app: Some("Calculator".into()),
                wait: Some(5.),
            }
        );
        assert!(parse_args(&args("launch --app X")).is_err());
        assert_eq!(
            parse_args(&args("click 42 10 20.5 --double")).unwrap(),
            Op::Click {
                window: Some(42),
                screen: false,
                x: 10.,
                y: 20.5,
                button: Button::Left,
                count: 2,
                foreground: false,
            }
        );
        assert_eq!(
            parse_args(&args("type 42 hello world")).unwrap(),
            Op::Type {
                window: 42,
                text: "hello world".into(),
                foreground: false,
            }
        );
        assert!(parse_args(&args("key 42 cmd+nope+s")).is_err());
        assert_eq!(
            parse_args(&args("scroll 42 300 --at 5,6")).unwrap(),
            Op::Scroll {
                window: Some(42),
                screen: false,
                x: Some(5.),
                y: Some(6.),
                dy: 300.,
                foreground: false,
            }
        );
        assert_eq!(
            parse_args(&args("screenshot --app Safari")).unwrap(),
            Op::Screenshot {
                window: None,
                app: Some("Safari".into()),
                pid: None
            }
        );
        assert!(parse_args(&args("click notanid 1 2")).is_err());
        let json = r#"{"op":"click","window":7,"x":1,"y":2}"#;
        assert_eq!(
            serde_json::from_str::<Op>(json).unwrap(),
            Op::Click {
                window: Some(7),
                screen: false,
                x: 1.,
                y: 2.,
                button: Button::Left,
                count: 1,
                foreground: false,
            }
        );
    }

    #[test]
    fn foreground_forces_the_foreground_path_on_every_input_op() {
        assert_eq!(
            parse_args(&args("click 42 10 20 --foreground")).unwrap(),
            Op::Click {
                window: Some(42),
                screen: false,
                x: 10.,
                y: 20.,
                button: Button::Left,
                count: 1,
                foreground: true,
            }
        );
        for line in [
            "type 42 hi --foreground",
            "key 42 enter --foreground",
            "scroll 42 300 --foreground",
        ] {
            assert!(parse_args(&args(line)).unwrap().foreground_only(), "{line}");
        }
        // The flag is not part of the text.
        assert_eq!(
            parse_args(&args("type 42 hi --foreground")).unwrap(),
            Op::Type {
                window: 42,
                text: "hi".into(),
                foreground: true,
            }
        );
        // Without it, the background path is tried first.
        for line in ["click 42 1 2", "type 42 hi", "key 42 enter", "scroll 42 3"] {
            assert!(
                !parse_args(&args(line)).unwrap().foreground_only(),
                "{line}"
            );
        }
        // The `screen` tool's option.
        let json = r#"{"op":"key","window":7,"keys":"enter","foreground":true}"#;
        assert!(serde_json::from_str::<Op>(json).unwrap().foreground_only());
        let json = r#"{"op":"type","window":7,"text":"x"}"#;
        assert!(!serde_json::from_str::<Op>(json).unwrap().foreground_only());
        // Ops that send no input ignore it.
        let json = r#"{"op":"windows","foreground":true}"#;
        assert!(!serde_json::from_str::<Op>(json).unwrap().foreground_only());
        assert!(USAGE.contains("--foreground"));
    }

    fn el(role: &str, subrole: &str, pressable: bool, focusable: bool) -> AxElement {
        AxElement {
            role: role.into(),
            subrole: subrole.into(),
            pressable,
            focusable,
        }
    }

    #[test]
    fn a_left_click_presses_the_control_at_the_point_or_a_parent() {
        assert_eq!(
            click_route(Button::Left, 1, &[el("AXButton", "", true, false)]),
            ClickRoute::Press(0)
        );
        // VS Code's activity bar: the text inside a radio button.
        let chain = [
            el("AXStaticText", "", false, false),
            el("AXGroup", "", false, false),
            el("AXRadioButton", "", true, false),
        ];
        assert_eq!(click_route(Button::Left, 1, &chain), ClickRoute::Press(2));
        for role in [
            "AXButton",
            "AXRadioButton",
            "AXCheckBox",
            "AXLink",
            "AXMenuItem",
            "AXMenuButton",
            "AXPopUpButton",
            "AXDisclosureTriangle",
        ] {
            assert!(is_control(role), "{role}");
            assert_eq!(
                click_route(Button::Left, 1, &[el(role, "", true, false)]),
                ClickRoute::Press(0),
                "{role}"
            );
        }
        // A control without AXPress: its parent may have one.
        let chain = [
            el("AXButton", "", false, false),
            el("AXCheckBox", "", true, false),
        ];
        assert_eq!(click_route(Button::Left, 1, &chain), ClickRoute::Press(1));
    }

    #[test]
    fn title_bar_buttons_are_never_pressed_in_the_background() {
        // The green button entered full screen and switched Spaces.
        for subrole in [
            "AXCloseButton",
            "AXMinimizeButton",
            "AXZoomButton",
            "AXFullScreenButton",
        ] {
            assert_eq!(
                click_route(Button::Left, 1, &[el("AXButton", subrole, true, false)]),
                ClickRoute::Foreground,
                "{subrole}"
            );
            // Nor a control around one.
            let chain = [
                el("AXButton", subrole, true, false),
                el("AXButton", "", true, false),
            ];
            assert_eq!(
                click_route(Button::Left, 1, &chain),
                ClickRoute::Foreground,
                "{subrole}"
            );
        }
    }

    #[test]
    fn a_click_in_a_text_input_focuses_it() {
        for role in ["AXTextField", "AXTextArea", "AXComboBox", "AXSearchField"] {
            assert!(is_text_input(role), "{role}");
            assert_eq!(
                click_route(Button::Left, 1, &[el(role, "", false, true)]),
                ClickRoute::Focus,
                "{role}"
            );
            // Not focusable: the foreground clicks.
            assert_eq!(
                click_route(Button::Left, 1, &[el(role, "", false, false)]),
                ClickRoute::Foreground,
                "{role}"
            );
        }
        // Only the element at the point is focused, not a parent.
        let chain = [
            el("AXStaticText", "", false, false),
            el("AXTextArea", "", false, true),
        ];
        assert_eq!(click_route(Button::Left, 1, &chain), ClickRoute::Foreground);
        assert!(!is_text_input("AXGroup") && !is_control("AXGroup"));
    }

    #[test]
    fn other_clicks_fall_back_to_the_foreground() {
        let button = [el("AXButton", "", true, false)];
        // Right, middle and double clicks: AX has no press for them.
        assert_eq!(
            click_route(Button::Right, 1, &button),
            ClickRoute::Foreground
        );
        assert_eq!(
            click_route(Button::Middle, 1, &button),
            ClickRoute::Foreground
        );
        assert_eq!(
            click_route(Button::Left, 2, &button),
            ClickRoute::Foreground
        );
        // Nothing found at the point.
        assert_eq!(click_route(Button::Left, 1, &[]), ClickRoute::Foreground);
        // Web content's pressable groups do nothing a click would.
        assert_eq!(
            click_route(Button::Left, 1, &[el("AXGroup", "", true, false)]),
            ClickRoute::Foreground
        );
        // The walk up stops at a region: a press there acts on all of it.
        for container in [
            "AXWindow",
            "AXWebArea",
            "AXApplication",
            "AXScrollArea",
            "AXSplitGroup",
        ] {
            let chain = [
                el("AXGroup", "", true, false),
                el(container, "", true, false),
                el("AXButton", "", true, false),
            ];
            assert_eq!(
                click_route(Button::Left, 1, &chain),
                ClickRoute::Foreground,
                "{container}"
            );
        }
        // At most CLICK_DEPTH elements are looked at.
        let mut chain = vec![el("AXGroup", "", false, false); CLICK_DEPTH];
        chain.push(el("AXButton", "", true, false));
        assert_eq!(click_route(Button::Left, 1, &chain), ClickRoute::Foreground);
        chain.remove(0);
        assert_eq!(
            click_route(Button::Left, 1, &chain),
            ClickRoute::Press(CLICK_DEPTH - 1)
        );
    }

    #[test]
    fn the_caret_goes_before_the_character_at_the_point_or_after_the_text() {
        // TextEdit: "line two" is 20..28, its newline 28; the click's
        // character comes back with length 1.
        assert_eq!(caret_at((25, 1), 44), 25);
        // Right of a line's text: its newline, so the line's end.
        assert_eq!(caret_at((28, 1), 44), 28);
        assert_eq!(caret_at((0, 1), 44), 0);
        // Below the text no character answers (0, 0): a click there puts
        // the caret at the end, not the start.
        assert_eq!(caret_at((0, 0), 44), 44);
        // An empty field.
        assert_eq!(caret_at((0, 0), 0), 0);
    }

    #[test]
    fn keys_without_cmd_go_to_the_process_and_cmd_needs_the_front() {
        let keys = |k: &str| keys_in_background(&parse_keys(k).unwrap());
        assert!(keys("enter"));
        assert!(keys("escape right shift+left"));
        assert!(keys("ctrl+a alt+x ctrl+shift+tab f5"));
        // Menu key equivalents run only in the active app.
        assert!(!keys("cmd+a"));
        assert!(!keys("cmd+shift+s"));
        // One ⌘ chord sends the whole op through the front.
        assert!(!keys("enter cmd+s"));
    }

    #[test]
    fn chords_read_modifiers_then_a_key() {
        let chord = parse_chord("Cmd+Shift+S").unwrap();
        assert!(chord.modifiers.cmd && chord.modifiers.shift && !chord.modifiers.ctrl);
        assert_eq!(chord.key, Key::Char('s'));
        assert_eq!(parse_chord("enter").unwrap().key, Key::Enter);
        assert_eq!(parse_chord("ctrl+F5").unwrap().key, Key::F(5));
        assert_eq!(parse_chord("/").unwrap().key, Key::Char('/'));
        assert!(parse_chord("hyper+a").is_err());
        assert!(parse_chord("abc").is_err());
        assert_eq!(parse_keys("tab tab enter").unwrap().len(), 3);
        assert!(parse_keys("  ").is_err());
    }

    #[test]
    fn input_reaches_launched_apps_and_their_children_only() {
        // 100 launched 200, which started 300; 500 is the user's.
        let parent = |pid: u32| match pid {
            300 => Some(200),
            200 => Some(100),
            100 | 500 => Some(1),
            _ => None,
        };
        assert!(is_launched(100, &[100], parent));
        assert!(is_launched(300, &[100], parent));
        assert!(!is_launched(500, &[100], parent));
        assert!(!is_launched(500, &[], parent));
        // A loop in a broken process table ends.
        assert!(!is_launched(7, &[100], |p| Some(p + 1)));
    }

    #[test]
    fn only_launches_whose_process_started_when_recorded_count() {
        // 100 runs since 5000, 200 since 7000 (a reused pid), 300 ended.
        let started = |pid: u32| match pid {
            100 => Some(5000),
            200 => Some(7000),
            _ => None,
        };
        let text =
            r#"[{"pid":100,"started":5000},{"pid":200,"started":6000},{"pid":300,"started":1}]"#;
        assert_eq!(
            verified_launches(text, started),
            [Launch {
                pid: 100,
                started: 5000
            }]
        );
        // The clock can move the start time read later by a second.
        let drifted = |_| Some(5001);
        assert_eq!(
            verified_launches(r#"[{"pid":100,"started":5000}]"#, drifted).len(),
            1
        );
        // A bare pid list, as older builds or a hand edit write, grants nothing.
        assert!(verified_launches("[100, 200]", started).is_empty());
        assert!(verified_launches("not json", started).is_empty());
    }

    #[test]
    fn windows_are_picked_by_app_or_pid() {
        let w = |id, pid, app: &str| Window {
            id,
            pid,
            app: app.into(),
            title: String::new(),
            x: 0.,
            y: 0.,
            width: 1.,
            height: 1.,
        };
        let list = [
            w(1, 10, "Finder"),
            w(2, 20, "Calculator"),
            w(3, 20, "Calculator"),
        ];
        assert_eq!(pick(&list, Some("calc"), None).map(|w| w.id), Some(2));
        assert_eq!(pick(&list, None, Some(10)).map(|w| w.id), Some(1));
        assert_eq!(pick(&list, Some("finder"), Some(20)), None);
    }
}

#[cfg(test)]
mod reach_tests {
    use super::*;

    fn win(id: u64, pid: u32, x: f64, y: f64, w: f64, h: f64) -> Window {
        Window {
            id,
            pid,
            app: format!("app{pid}"),
            title: String::new(),
            x,
            y,
            width: w,
            height: h,
        }
    }

    #[test]
    fn a_click_reaches_the_target_only_where_nothing_else_covers_it() {
        let target = win(1, 10, 100., 100., 400., 300.);
        let dialog = win(2, 99, 200., 150., 100., 80.); // Gentle Shell, in front
        let list = [dialog, target.clone()];
        assert!(
            !reaches(&list, &target, Some((150., 100.)), false),
            "under the dialog"
        );
        assert!(
            reaches(&list, &target, Some((10., 10.)), false),
            "beside it"
        );
    }

    #[test]
    fn the_targets_own_windows_in_front_still_count_as_the_target() {
        let target = win(1, 10, 0., 0., 400., 300.);
        let its_dialog = win(3, 10, 50., 50., 100., 100.);
        assert!(reaches(
            &[its_dialog.clone(), target.clone()],
            &target,
            Some((60., 60.)),
            false,
        ));
        assert!(reaches(&[its_dialog, target.clone()], &target, None, true));
    }

    #[test]
    fn keys_reach_the_target_only_when_its_app_has_the_keyboard_focus() {
        let target = win(1, 10, 0., 0., 400., 300.);
        // A desktop shell's bars stay above every window (seelen-ui, docks).
        let bar = win(2, 99, 0., 0., 1920., 40.);
        let list = [bar, target.clone()];
        assert!(reaches(&list, &target, None, true));
        assert!(!reaches(&list, &target, None, false));
    }

    #[test]
    fn a_target_no_longer_listed_or_a_point_outside_every_window_is_not_reached() {
        let target = win(1, 10, 0., 0., 100., 100.);
        assert!(!reaches(&[], &target, None, true));
        assert!(!reaches(
            std::slice::from_ref(&target),
            &target,
            Some((150., 50.)),
            false,
        ));
    }
}

#[cfg(test)]
mod reach_moved_tests {
    use super::*;

    #[test]
    fn a_window_that_moved_when_raised_is_judged_where_it_is_now() {
        // Listed minimized (Windows parks it at -32000) before focusing...
        let before = Window {
            id: 1,
            pid: 10,
            app: "a".into(),
            title: String::new(),
            x: -32000.,
            y: -32000.,
            width: 160.,
            height: 28.,
        };
        // ...and restored to its real place once raised.
        let now = Window {
            x: 100.,
            y: 100.,
            width: 400.,
            height: 300.,
            ..before.clone()
        };
        assert!(reaches(
            std::slice::from_ref(&now),
            &before,
            Some((50., 50.)),
            false,
        ));
    }
}

#[cfg(test)]
mod screen_point_tests {
    use super::*;

    fn args(line: &str) -> Vec<String> {
        line.split(' ').map(str::to_string).collect()
    }

    #[test]
    fn foreground_is_a_flag_not_a_word_of_a_screen_point() {
        // `--screen` still takes exactly its numbers with `--foreground`.
        for line in [
            "click --screen 1 2 --foreground",
            "scroll --screen 3 --foreground",
        ] {
            let op = parse_args(&args(line)).unwrap();
            assert!(
                op.foreground_only() && op.input_window().is_none(),
                "{line}"
            );
        }
        for line in [
            "click --screen 1 2 3 --foreground",
            "scroll --screen 3 4 --foreground",
            "click --screen 1 2 --window 5 --foreground",
        ] {
            assert!(parse_args(&args(line)).is_err(), "{line}");
        }
    }

    #[test]
    fn click_and_scroll_can_aim_at_a_point_of_the_whole_screen() {
        assert_eq!(
            parse_args(&args("click --screen 1722 1416")).unwrap(),
            Op::Click {
                window: None,
                screen: true,
                x: 1722.,
                y: 1416.,
                button: Button::Left,
                count: 1,
                foreground: false,
            }
        );
        assert_eq!(
            parse_args(&args("scroll --screen 300 --at 10,20")).unwrap(),
            Op::Scroll {
                window: None,
                screen: true,
                x: Some(10.),
                y: Some(20.),
                dy: 300.,
                foreground: false,
            }
        );
        // The tool's JSON says so with `screen: true`.
        let op = parse_args(&[
            "--json".into(),
            r#"{"op":"click","screen":true,"x":5,"y":6}"#.into(),
        ])
        .unwrap();
        assert_eq!(op.input_window(), None);
        assert!(matches!(
            op,
            Op::Click {
                window: None,
                screen: true,
                ..
            }
        ));
    }

    /// A missing window is never read as "the whole screen": click and
    /// scroll name a window or say `screen: true`, never both or neither.
    #[test]
    fn a_point_of_the_screen_must_be_asked_for_explicitly() {
        let json = |text: &str| parse_args(&["--json".into(), text.into()]);
        for op in [
            r#"{"op":"click","x":5,"y":6}"#,
            r#"{"op":"click","screen":false,"x":5,"y":6}"#,
            r#"{"op":"scroll","dy":3}"#,
            r#"{"op":"click","window":7,"screen":true,"x":5,"y":6}"#,
            r#"{"op":"scroll","window":7,"screen":true,"dy":3}"#,
        ] {
            assert_eq!(
                json(op).unwrap_err(),
                "--json: click and scroll need a window or \"screen\": true, not both",
                "{op}"
            );
        }
        assert_eq!(
            json(r#"{"op":"scroll","screen":true,"dy":3}"#)
                .unwrap()
                .input_window(),
            None
        );
        assert_eq!(
            json(r#"{"op":"click","window":7,"x":5,"y":6}"#)
                .unwrap()
                .input_window(),
            Some(7)
        );
        // Without `--screen` the words still need a window.
        assert!(parse_args(&args("click 10 20")).is_err());
        // A window command with `--screen` added by mistake is refused,
        // not read as a different point or distance.
        assert_eq!(
            parse_args(&args("click --screen 42 10 20")).unwrap_err(),
            USAGE
        );
        assert_eq!(
            parse_args(&args("scroll --screen 42 300")).unwrap_err(),
            USAGE
        );
        // So is a window selector next to `--screen`: it would be dropped.
        assert_eq!(
            parse_args(&args("click --screen --window 42 10 20")).unwrap_err(),
            USAGE
        );
        assert_eq!(
            parse_args(&args("scroll --screen --window 42 300")).unwrap_err(),
            USAGE
        );
    }

    #[test]
    fn a_window_still_aims_inside_it() {
        assert_eq!(
            parse_args(&args("click 42 10 20")).unwrap().input_window(),
            Some(42)
        );
        assert_eq!(
            parse_args(&args("scroll 42 300")).unwrap().input_window(),
            Some(42)
        );
        assert_eq!(
            parse_args(&args("type 42 hi")).unwrap().input_window(),
            Some(42)
        );
    }
}
