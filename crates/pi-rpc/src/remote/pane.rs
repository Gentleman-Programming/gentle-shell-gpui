//! `gentle-pane …`: an agent's commands for the panes of the tab that shows
//! its session (issue #874): split it with a terminal or another agent,
//! list the tab's panes, read a terminal, wait for text in it, type a
//! command or keys into it, close a pane. Pure parsing and formatting; the
//! server and the app carry it.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub const HELP: &str = "Usage: gentle-pane split --terminal [--right|--down] [--cwd <dir>] [-- <command…>]\n\
\x20      gentle-pane split --agent    [--right|--down] [--cwd <dir>]\n\
\x20      gentle-pane list [--json]\n\
\x20      gentle-pane read <pane> [--lines <n>]\n\
\x20      gentle-pane wait <pane> <text> [--timeout <seconds>]\n\
\x20      gentle-pane run <pane> -- <command…>\n\
\x20      gentle-pane keys <pane> <key>… | --text <text>\n\
\x20      gentle-pane close <pane>\n\
Controls the panes of the tab that shows this agent's session, on the agent's machine.\n\
Panes have ids like p3: split prints the new one's, list shows them all.\n\
\x20 split               Split this agent's pane; prints where it opened and its id\n\
\x20 --terminal          Open a shell\n\
\x20 --agent             Start another Gentle Shell agent\n\
\x20 --right, --down     Where the new pane goes (default: where it fits)\n\
\x20 --cwd <dir>         Folder it starts in (default: the current folder)\n\
\x20 -- <command…>       Run this command in the new terminal\n\
\x20 list                The tab's panes: id, kind, machine, folder; * marks this agent\n\
\x20 --json              The list as JSON\n\
\x20 read                A terminal's last lines, visible text and scrollback\n\
\x20 --lines <n>         How many (default 50, at most 2000)\n\
\x20 wait                Wait until a terminal shows the text; exits 1 if it doesn't\n\
\x20 --timeout <seconds> How long (default 30, at most 300)\n\
\x20 run                 Type the command into a terminal and press Enter\n\
\x20 keys                Press keys in a terminal: enter, tab, esc, backspace, up,\n\
\x20                     down, left, right, ctrl-<letter> (ctrl-c stops a program)\n\
\x20 --text <text>       Type this text instead (no Enter)\n\
\x20 close               Close a pane, as its × does (never this agent's own)\n\
\x20 --help              Show this help";

const USAGE: &str = "Run gentle-pane --help.";

/// How many lines `read` returns unless told, and at most.
pub const READ_LINES: u32 = 50;
pub const MAX_READ_LINES: u32 = 2000;

/// How long `wait` waits unless told, and at most, in seconds.
pub const WAIT_SECS: u64 = 30;
pub const MAX_WAIT_SECS: u64 = 300;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaneKind {
    Terminal,
    Agent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Right,
    Down,
    /// No room beside or below: a tab of its own. Only the app answers it;
    /// never asked for (`parse` gives `Right` or `Down` only).
    Tab,
}

/// What the agent asked for. `cwd` is as typed; the caller resolves it
/// against its own folder before sending.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneSplit {
    pub kind: PaneKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direction: Option<Direction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub command: Vec<String>,
}

/// A key `gentle-pane keys` presses, by its name (`enter`, `ctrl-c`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum Key {
    Enter,
    Tab,
    Esc,
    Backspace,
    Up,
    Down,
    Left,
    Right,
    /// Ctrl and a lowercase ASCII letter.
    Ctrl(char),
}

const KEY_NAMES: &str = "enter, tab, esc, backspace, up, down, left, right, ctrl-<letter>";

impl Key {
    /// The key named `name`, as `keys` takes it.
    pub fn named(name: &str) -> Option<Self> {
        Some(match name {
            "enter" => Self::Enter,
            "tab" => Self::Tab,
            "esc" => Self::Esc,
            "backspace" => Self::Backspace,
            "up" => Self::Up,
            "down" => Self::Down,
            "left" => Self::Left,
            "right" => Self::Right,
            _ => {
                let letter = name.strip_prefix("ctrl-")?;
                let mut chars = letter.chars();
                match (chars.next(), chars.next()) {
                    (Some(c), None) if c.is_ascii_lowercase() => Self::Ctrl(c),
                    _ => return None,
                }
            }
        })
    }
}

impl TryFrom<String> for Key {
    type Error = String;

    fn try_from(name: String) -> Result<Self, String> {
        Self::named(&name).ok_or_else(|| format!("unknown key {name:?}"))
    }
}

impl From<Key> for String {
    fn from(key: Key) -> String {
        match key {
            Key::Enter => "enter".into(),
            Key::Tab => "tab".into(),
            Key::Esc => "esc".into(),
            Key::Backspace => "backspace".into(),
            Key::Up => "up".into(),
            Key::Down => "down".into(),
            Key::Left => "left".into(),
            Key::Right => "right".into(),
            Key::Ctrl(letter) => format!("ctrl-{letter}"),
        }
    }
}

/// One `gentle-pane` operation, as the server and the app carry it
/// (`{"op":"read","pane":"p3","lines":50}`). `pane` is an id like `p3`
/// ([`is_pane_id`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum PaneOp {
    Split(PaneSplit),
    List,
    Read {
        pane: String,
        lines: u32,
    },
    Wait {
        pane: String,
        text: String,
        timeout_secs: u64,
    },
    Run {
        pane: String,
        command: Vec<String>,
    },
    /// Either `keys` or `text`, never both.
    Keys {
        pane: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        keys: Vec<Key>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
    },
    Close {
        pane: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Parsed {
    Help,
    /// `json`: `list --json`, printed as JSON (never sent).
    Op {
        op: PaneOp,
        json: bool,
    },
}

/// Whether `id` is a pane id: `p` and 1 to 20 digits.
pub fn is_pane_id(id: &str) -> bool {
    id.strip_prefix('p').is_some_and(|digits| {
        (1..=20).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit())
    })
}

fn usage(message: impl std::fmt::Display) -> String {
    format!("{message} {USAGE}")
}

/// Parses the words after `gentle-pane`.
pub fn parse(args: &[String]) -> Result<Parsed, String> {
    let Some((command, rest)) = args.split_first() else {
        return Ok(Parsed::Help);
    };
    if matches!(command.as_str(), "--help" | "-h" | "help")
        || matches!(rest.first().map(String::as_str), Some("--help" | "-h"))
    {
        return Ok(Parsed::Help);
    }
    let mut words = rest.iter().map(String::as_str);
    let op = match command.as_str() {
        "split" => return split(words),
        "list" => {
            let mut json = false;
            for word in words {
                match word {
                    "--json" => json = true,
                    other => return Err(usage(format_args!("Unknown option: {other}."))),
                }
            }
            return Ok(Parsed::Op {
                op: PaneOp::List,
                json,
            });
        }
        "read" => {
            let pane = pane_id(&mut words, "read")?;
            let mut lines = READ_LINES;
            while let Some(word) = words.next() {
                match word {
                    "--help" | "-h" => return Ok(Parsed::Help),
                    "--lines" => {
                        lines = words
                            .next()
                            .and_then(|n| n.parse().ok())
                            .filter(|n| (1..=MAX_READ_LINES).contains(n))
                            .ok_or_else(|| {
                                usage(format_args!(
                                    "--lines needs a number from 1 to {MAX_READ_LINES}."
                                ))
                            })?;
                    }
                    other => return Err(usage(format_args!("Unknown option: {other}."))),
                }
            }
            PaneOp::Read { pane, lines }
        }
        "wait" => {
            let pane = pane_id(&mut words, "wait")?;
            let text = match words.next() {
                Some(text) if !text.is_empty() => text.to_string(),
                _ => return Err(usage("wait needs the text to wait for.")),
            };
            let mut timeout_secs = WAIT_SECS;
            while let Some(word) = words.next() {
                match word {
                    "--help" | "-h" => return Ok(Parsed::Help),
                    "--timeout" => {
                        timeout_secs = words
                            .next()
                            .and_then(|n| n.parse().ok())
                            .filter(|n| (1..=MAX_WAIT_SECS).contains(n))
                            .ok_or_else(|| {
                                usage(format_args!(
                                    "--timeout needs seconds from 1 to {MAX_WAIT_SECS}."
                                ))
                            })?;
                    }
                    other => return Err(usage(format_args!("Unknown option: {other}."))),
                }
            }
            PaneOp::Wait {
                pane,
                text,
                timeout_secs,
            }
        }
        "run" => {
            let pane = pane_id(&mut words, "run")?;
            match words.next() {
                Some("--") => {}
                Some("--help" | "-h") => return Ok(Parsed::Help),
                _ => return Err(usage("run needs -- and the command to run.")),
            }
            let command: Vec<String> = words.map(str::to_string).collect();
            if command.is_empty() {
                return Err(usage("Nothing to run after --."));
            }
            PaneOp::Run { pane, command }
        }
        "keys" => {
            let pane = pane_id(&mut words, "keys")?;
            let mut names = Vec::new();
            let mut text = None;
            while let Some(word) = words.next() {
                match word {
                    "--help" | "-h" => return Ok(Parsed::Help),
                    "--text" => match words.next() {
                        Some(typed) if !typed.is_empty() && text.is_none() => {
                            text = Some(typed.to_string())
                        }
                        Some(_) if text.is_some() => {
                            return Err(usage("--text given twice."));
                        }
                        _ => return Err(usage("--text needs the text to type.")),
                    },
                    name => names.push(name),
                }
            }
            if !names.is_empty() && text.is_some() {
                return Err(usage("Choose key names or --text, not both."));
            }
            if names.is_empty() && text.is_none() {
                return Err(usage("keys needs key names or --text <text>."));
            }
            let unknown: Vec<&str> = names
                .iter()
                .copied()
                .filter(|name| Key::named(name).is_none())
                .collect();
            match unknown.as_slice() {
                [] => {}
                [one] => {
                    return Err(usage(format_args!(
                        "Unknown key: {one} (keys: {KEY_NAMES})."
                    )));
                }
                many => {
                    return Err(usage(format_args!(
                        "Unknown keys: {} (keys: {KEY_NAMES}).",
                        many.join(", ")
                    )));
                }
            }
            PaneOp::Keys {
                pane,
                keys: names.into_iter().filter_map(Key::named).collect(),
                text,
            }
        }
        "close" => {
            let pane = pane_id(&mut words, "close")?;
            if let Some(other) = words.next() {
                return Err(usage(format_args!("Unknown option: {other}.")));
            }
            PaneOp::Close { pane }
        }
        other => return Err(usage(format_args!("Unknown command: {other}."))),
    };
    Ok(Parsed::Op { op, json: false })
}

/// The pane id `command` takes first.
fn pane_id<'a>(words: &mut impl Iterator<Item = &'a str>, command: &str) -> Result<String, String> {
    match words.next() {
        None => Err(usage(format_args!(
            "{command} needs a pane id (see gentle-pane list)."
        ))),
        Some(id) if is_pane_id(id) => Ok(id.to_string()),
        Some(_) => Err(usage("Pane ids look like p3.")),
    }
}

/// `split`'s options.
fn split<'a>(mut words: impl Iterator<Item = &'a str>) -> Result<Parsed, String> {
    let mut kind = None;
    let mut direction = None;
    let mut cwd = None;
    let mut command = Vec::new();
    while let Some(word) = words.next() {
        match word {
            "--help" | "-h" => return Ok(Parsed::Help),
            "--terminal" | "--agent" => {
                let this = if word == "--terminal" {
                    PaneKind::Terminal
                } else {
                    PaneKind::Agent
                };
                if kind.replace(this).is_some_and(|old| old != this) {
                    return Err(usage("Choose one of --terminal or --agent."));
                }
            }
            "--right" | "--down" => {
                let this = if word == "--right" {
                    Direction::Right
                } else {
                    Direction::Down
                };
                if direction.replace(this).is_some_and(|old| old != this) {
                    return Err(usage("Choose one of --right or --down."));
                }
            }
            "--cwd" => match words.next() {
                Some(dir) if !dir.is_empty() && cwd.is_none() => cwd = Some(PathBuf::from(dir)),
                Some(_) if cwd.is_some() => return Err(usage("--cwd given twice.")),
                _ => return Err(usage("--cwd needs a folder.")),
            },
            "--" => {
                command = words.by_ref().map(str::to_string).collect();
                if command.is_empty() {
                    return Err(usage("Nothing to run after --."));
                }
            }
            other => return Err(usage(format_args!("Unknown option: {other}."))),
        }
    }
    let Some(kind) = kind else {
        return Err(usage("Choose one of --terminal or --agent."));
    };
    if kind == PaneKind::Agent && !command.is_empty() {
        return Err(usage("A command (-- …) needs --terminal."));
    }
    Ok(Parsed::Op {
        op: PaneOp::Split(PaneSplit {
            kind,
            direction,
            cwd,
            command,
        }),
        json: false,
    })
}

/// The line typed into a terminal (`split -- …`, `run`). One word is used
/// as written, so an agent can pass a whole shell line
/// (`-- 'cargo test && cargo run'`); several words are quoted for a POSIX
/// shell where needed.
pub fn command_line(command: &[String]) -> String {
    if let [line] = command {
        return line.clone();
    }
    command
        .iter()
        .map(|word| {
            let plain = !word.is_empty()
                && word
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_./=:,+@%^".contains(c));
            if plain {
                word.clone()
            } else {
                format!("'{}'", word.replace('\'', "'\\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The shell that reads a line typed into a terminal: a POSIX one, or
/// cmd or PowerShell on Windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypedShell {
    Posix,
    Cmd,
    PowerShell,
}

/// The line typed into a terminal whose shell is `shell`, POSIX or not
/// (cmd or PowerShell on Windows): [`command_line`]; for the others,
/// several words only when none needs quoting, as nothing quotes them there
/// (a leading `@` is PowerShell's splatting).
pub fn typed_line(command: &[String], shell: TypedShell) -> Result<String, String> {
    let plain = |word: &String| {
        !word.is_empty()
            // PowerShell splats `@name`.
            && !(shell == TypedShell::PowerShell && word.starts_with('@'))
            && word
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_./=:+@\\".contains(c))
    };
    if shell == TypedShell::Posix || command.len() < 2 {
        return Ok(command_line(command));
    }
    if command.iter().all(plain) {
        return Ok(command.join(" "));
    }
    Err(
        "this terminal's shell isn't POSIX, so several words can't be quoted for it: \
         pass the whole command as one line (-- \"<command>\")"
            .into(),
    )
}

/// The one line printed when the pane opened: what, where, and its id
/// last (`…: p7`).
pub fn success_line(
    split: &PaneSplit,
    direction: Direction,
    cwd: &std::path::Path,
    pane: &str,
) -> String {
    let what = match split.kind {
        PaneKind::Terminal => "terminal",
        PaneKind::Agent => "agent",
    };
    let side = match direction {
        Direction::Right => "(right)",
        Direction::Down => "(below)",
        Direction::Tab => "in a tab of its own",
    };
    format!("Opened a {what} pane {side} in {}: {pane}", cwd.display())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn parse_words(words: &[&str]) -> Result<Parsed, String> {
        parse(&words.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    fn split(words: &[&str]) -> PaneSplit {
        match parse_words(words) {
            Ok(Parsed::Op {
                op: PaneOp::Split(split),
                json: false,
            }) => split,
            other => panic!("{words:?} → {other:?}"),
        }
    }

    fn op(words: &[&str]) -> PaneOp {
        match parse_words(words) {
            Ok(Parsed::Op { op, json: false }) => op,
            other => panic!("{words:?} → {other:?}"),
        }
    }

    fn texts(words: &[&str]) -> Vec<String> {
        words.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn list_with_or_without_json() {
        assert_eq!(op(&["list"]), PaneOp::List);
        assert_eq!(
            parse_words(&["list", "--json"]),
            Ok(Parsed::Op {
                op: PaneOp::List,
                json: true
            })
        );
    }

    #[test]
    fn read_takes_the_last_50_lines_unless_told() {
        assert_eq!(
            op(&["read", "p3"]),
            PaneOp::Read {
                pane: "p3".into(),
                lines: 50
            }
        );
        assert_eq!(
            op(&["read", "p3", "--lines", "2000"]),
            PaneOp::Read {
                pane: "p3".into(),
                lines: 2000
            }
        );
    }

    #[test]
    fn wait_waits_30_seconds_unless_told() {
        assert_eq!(
            op(&["wait", "p12", "ready on :3000"]),
            PaneOp::Wait {
                pane: "p12".into(),
                text: "ready on :3000".into(),
                timeout_secs: 30
            }
        );
        assert_eq!(
            op(&["wait", "p1", "--> ok", "--timeout", "300"]),
            PaneOp::Wait {
                pane: "p1".into(),
                text: "--> ok".into(),
                timeout_secs: 300
            }
        );
    }

    #[test]
    fn run_types_the_words_after_the_dashes() {
        assert_eq!(
            op(&["run", "p2", "--", "npm", "run", "dev", "--", "--port"]),
            PaneOp::Run {
                pane: "p2".into(),
                command: texts(&["npm", "run", "dev", "--", "--port"])
            }
        );
    }

    #[test]
    fn keys_by_name_or_literal_text() {
        assert_eq!(
            op(&[
                "keys",
                "p2",
                "ctrl-c",
                "enter",
                "tab",
                "esc",
                "backspace",
                "up",
                "down",
                "left",
                "right",
                "ctrl-d"
            ]),
            PaneOp::Keys {
                pane: "p2".into(),
                keys: vec![
                    Key::Ctrl('c'),
                    Key::Enter,
                    Key::Tab,
                    Key::Esc,
                    Key::Backspace,
                    Key::Up,
                    Key::Down,
                    Key::Left,
                    Key::Right,
                    Key::Ctrl('d')
                ],
                text: None
            }
        );
        assert_eq!(
            op(&["keys", "p2", "--text", "y"]),
            PaneOp::Keys {
                pane: "p2".into(),
                keys: vec![],
                text: Some("y".into())
            }
        );
    }

    #[test]
    fn close_names_the_pane() {
        assert_eq!(op(&["close", "p9"]), PaneOp::Close { pane: "p9".into() });
    }

    #[test]
    fn each_op_on_the_wire() {
        let cases = [
            (PaneOp::List, json!({"op": "list"})),
            (
                op(&["split", "--agent"]),
                json!({"op": "split", "kind": "agent"}),
            ),
            (
                op(&["read", "p1"]),
                json!({"op": "read", "pane": "p1", "lines": 50}),
            ),
            (
                op(&["wait", "p1", "up"]),
                json!({"op": "wait", "pane": "p1", "text": "up", "timeout_secs": 30}),
            ),
            (
                op(&["run", "p1", "--", "ls"]),
                json!({"op": "run", "pane": "p1", "command": ["ls"]}),
            ),
            (
                op(&["keys", "p1", "ctrl-c", "enter"]),
                json!({"op": "keys", "pane": "p1", "keys": ["ctrl-c", "enter"]}),
            ),
            (
                op(&["keys", "p1", "--text", "hi"]),
                json!({"op": "keys", "pane": "p1", "text": "hi"}),
            ),
            (op(&["close", "p1"]), json!({"op": "close", "pane": "p1"})),
        ];
        for (op, wire) in cases {
            assert_eq!(serde_json::to_value(&op).unwrap(), wire);
            assert_eq!(serde_json::from_value::<PaneOp>(wire).unwrap(), op);
        }
        assert!(
            serde_json::from_value::<PaneOp>(json!({"op": "keys", "pane": "p1", "keys": ["f1"]}))
                .is_err()
        );
        assert!(
            serde_json::from_value::<PaneOp>(
                json!({"op": "keys", "pane": "p1", "keys": ["ctrl-1"]})
            )
            .is_err()
        );
    }

    #[test]
    fn pane_ids_are_p_and_digits() {
        for good in ["p0", "p3", "p1234567890"] {
            assert!(is_pane_id(good), "{good}");
        }
        for bad in [
            "",
            "p",
            "3",
            "P3",
            "p3a",
            "p-3",
            "pp3",
            "p123456789012345678901",
        ] {
            assert!(!is_pane_id(bad), "{bad}");
        }
    }

    #[test]
    fn help_options_keep_their_indent() {
        assert!(
            HELP.lines()
                .any(|line| line == "  --help              Show this help")
        );
        assert!(HELP.lines().any(|line| line.starts_with("  --terminal ")));
    }

    #[test]
    fn help_forms() {
        for words in [
            &[][..],
            &["--help"],
            &["-h"],
            &["help"],
            &["split", "--help"],
            &["list", "--help"],
            &["read", "-h"],
            &["read", "p3", "--help"],
            &["wait", "--help"],
            &["run", "--help"],
            &["keys", "--help"],
            &["close", "--help"],
        ] {
            assert_eq!(parse_words(words), Ok(Parsed::Help), "{words:?}");
        }
    }

    #[test]
    fn terminal_with_defaults_leaves_direction_and_folder_to_the_caller() {
        assert_eq!(
            split(&["split", "--terminal"]),
            PaneSplit {
                kind: PaneKind::Terminal,
                direction: None,
                cwd: None,
                command: vec![],
            }
        );
    }

    #[test]
    fn terminal_with_every_option_and_a_command() {
        assert_eq!(
            split(&[
                "split",
                "--down",
                "--terminal",
                "--cwd",
                "my dir",
                "--",
                "cargo",
                "test",
                "--",
                "--nocapture"
            ]),
            PaneSplit {
                kind: PaneKind::Terminal,
                direction: Some(Direction::Down),
                cwd: Some("my dir".into()),
                command: ["cargo", "test", "--", "--nocapture"]
                    .map(String::from)
                    .to_vec(),
            }
        );
    }

    #[test]
    fn agent_to_the_right() {
        assert_eq!(
            split(&["split", "--agent", "--right"]),
            PaneSplit {
                kind: PaneKind::Agent,
                direction: Some(Direction::Right),
                cwd: None,
                command: vec![],
            }
        );
    }

    #[test]
    fn repeating_the_same_flag_is_fine() {
        assert_eq!(
            split(&["split", "--terminal", "--terminal", "--right", "--right"]).kind,
            PaneKind::Terminal
        );
    }

    #[test]
    fn usage_errors_say_what_is_wrong() {
        let cases: &[(&[&str], &str)] = &[
            (&["merge"], "Unknown command: merge."),
            (&["split"], "Choose one of --terminal or --agent."),
            (
                &["split", "--terminal", "--agent"],
                "Choose one of --terminal or --agent.",
            ),
            (
                &["split", "--agent", "--terminal"],
                "Choose one of --terminal or --agent.",
            ),
            (
                &["split", "--terminal", "--right", "--down"],
                "Choose one of --right or --down.",
            ),
            (&["split", "--terminal", "--cwd"], "--cwd needs a folder."),
            (
                &["split", "--terminal", "--cwd", ""],
                "--cwd needs a folder.",
            ),
            (
                &["split", "--terminal", "--cwd", "a", "--cwd", "b"],
                "--cwd given twice.",
            ),
            (&["split", "--terminal", "--"], "Nothing to run after --."),
            (
                &["split", "--agent", "--", "ls"],
                "A command (-- …) needs --terminal.",
            ),
            (
                &["split", "--terminal", "--left"],
                "Unknown option: --left.",
            ),
            (&["list", "--all"], "Unknown option: --all."),
            (&["read"], "read needs a pane id (see gentle-pane list)."),
            (&["read", "3"], "Pane ids look like p3."),
            (
                &["read", "p3", "--lines"],
                "--lines needs a number from 1 to 2000.",
            ),
            (
                &["read", "p3", "--lines", "0"],
                "--lines needs a number from 1 to 2000.",
            ),
            (
                &["read", "p3", "--lines", "2001"],
                "--lines needs a number from 1 to 2000.",
            ),
            (&["read", "p3", "x"], "Unknown option: x."),
            (&["wait"], "wait needs a pane id (see gentle-pane list)."),
            (&["wait", "x", "ok"], "Pane ids look like p3."),
            (&["wait", "p3"], "wait needs the text to wait for."),
            (&["wait", "p3", ""], "wait needs the text to wait for."),
            (
                &["wait", "p3", "ok", "--timeout", "301"],
                "--timeout needs seconds from 1 to 300.",
            ),
            (
                &["wait", "p3", "ok", "--timeout", "soon"],
                "--timeout needs seconds from 1 to 300.",
            ),
            (&["run"], "run needs a pane id (see gentle-pane list)."),
            (&["run", "p", "--", "ls"], "Pane ids look like p3."),
            (&["run", "p3"], "run needs -- and the command to run."),
            (&["run", "p3", "ls"], "run needs -- and the command to run."),
            (&["run", "p3", "--"], "Nothing to run after --."),
            (&["keys"], "keys needs a pane id (see gentle-pane list)."),
            (&["keys", "p3"], "keys needs key names or --text <text>."),
            (
                &["keys", "p3", "f1"],
                "Unknown key: f1 (keys: enter, tab, esc, backspace, up, down, left, right, ctrl-<letter>).",
            ),
            (
                &["keys", "p3", "enter", "ctrl-1", "Enter"],
                "Unknown keys: ctrl-1, Enter (keys: enter, tab, esc, backspace, up, down, left, right, ctrl-<letter>).",
            ),
            (&["keys", "p3", "--text"], "--text needs the text to type."),
            (
                &["keys", "p3", "--text", ""],
                "--text needs the text to type.",
            ),
            (
                &["keys", "p3", "--text", "a", "--text", "b"],
                "--text given twice.",
            ),
            (
                &["keys", "p3", "enter", "--text", "y"],
                "Choose key names or --text, not both.",
            ),
            (
                &["keys", "p3", "--text", "y", "enter"],
                "Choose key names or --text, not both.",
            ),
            (&["close"], "close needs a pane id (see gentle-pane list)."),
            (&["close", "pane3"], "Pane ids look like p3."),
            (&["close", "p3", "p4"], "Unknown option: p4."),
        ];
        for (words, message) in cases {
            assert_eq!(
                parse_words(words),
                Err(format!("{message} Run gentle-pane --help.")),
                "{words:?}"
            );
        }
    }

    #[test]
    fn one_word_command_is_typed_as_written() {
        assert_eq!(
            command_line(&["cargo test && cargo run".into()]),
            "cargo test && cargo run"
        );
    }

    #[test]
    fn several_words_are_quoted_where_needed() {
        assert_eq!(
            command_line(&[
                "echo".into(),
                "a b".into(),
                "it's".into(),
                "".into(),
                "x=1".into()
            ]),
            "echo 'a b' 'it'\\''s' '' x=1"
        );
    }

    #[test]
    fn one_word_is_typed_as_written_into_any_shell() {
        for shell in [TypedShell::Posix, TypedShell::Cmd, TypedShell::PowerShell] {
            assert_eq!(
                typed_line(&["cargo test && cargo run".into()], shell),
                Ok("cargo test && cargo run".to_string()),
                "{shell:?}"
            );
        }
    }

    #[test]
    fn several_words_are_quoted_for_a_posix_shell() {
        let words: Vec<String> = vec!["echo".into(), "a b".into(), "x=1".into()];
        assert_eq!(
            typed_line(&words, TypedShell::Posix),
            Ok("echo 'a b' x=1".to_string())
        );
    }

    #[test]
    fn several_words_for_another_shell_ask_for_one_line() {
        let words: Vec<String> = vec!["C:\\Program Files\\tool.exe".into(), "arg".into()];
        let why = typed_line(&words, TypedShell::Cmd).unwrap_err();
        assert!(why.contains("as one line"), "{why}");
        for special in ["%PATH%", "a^b", "a,b", "it's", ""] {
            let words = vec!["echo".to_string(), special.to_string()];
            assert!(typed_line(&words, TypedShell::Cmd).is_err(), "{special:?}");
        }
    }

    /// PowerShell reads a word starting with `@` as splatting (`@args`
    /// passes `$args`), not as the text.
    /// Only PowerShell splats `@name`: cmd takes a scoped package as it is.
    #[test]
    fn a_leading_at_is_plain_for_cmd() {
        let words: Vec<String> = ["npm", "install", "@types/node"].map(String::from).to_vec();
        assert_eq!(
            typed_line(&words, TypedShell::Cmd).as_deref(),
            Ok("npm install @types/node")
        );
    }

    #[test]
    fn several_words_for_another_shell_with_a_leading_at_ask_for_one_line() {
        let words: Vec<String> = vec!["echo".into(), "@args".into()];
        let why = typed_line(&words, TypedShell::PowerShell).unwrap_err();
        assert!(why.contains("as one line"), "{why}");
        assert_eq!(
            typed_line(&words, TypedShell::Posix).as_deref(),
            Ok("echo @args"),
            "a POSIX shell reads it as written"
        );
    }

    #[test]
    fn several_words_that_need_no_quotes_go_to_any_shell_as_written() {
        let words: Vec<String> = ["npm", "run", "dev", "--port=3000", "C:\\w\\app"]
            .map(String::from)
            .to_vec();
        assert_eq!(
            typed_line(&words, TypedShell::Cmd).as_deref(),
            Ok("npm run dev --port=3000 C:\\w\\app")
        );
    }

    #[test]
    fn success_line_names_kind_side_folder_and_id() {
        let split = split(&["split", "--terminal"]);
        assert_eq!(
            success_line(
                &split,
                Direction::Down,
                std::path::Path::new("/w/app"),
                "p7"
            ),
            "Opened a terminal pane (below) in /w/app: p7"
        );
        assert_eq!(
            success_line(&split, Direction::Tab, std::path::Path::new("/w/app"), "p8"),
            "Opened a terminal pane in a tab of its own in /w/app: p8"
        );
    }

    #[test]
    fn wire_shape_omits_defaults() {
        let split = split(&["split", "--terminal"]);
        assert_eq!(
            serde_json::to_string(&split).unwrap(),
            r#"{"kind":"terminal"}"#
        );
    }
}
