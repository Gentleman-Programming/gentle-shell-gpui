//! `gentle-pane split …`: an agent's request to split the pane that shows its
//! session with a terminal or another agent (issue #874). Pure parsing and
//! formatting; the server and the app carry it.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub const HELP: &str = "Usage: gentle-pane split --terminal [--right|--down] [--cwd <dir>] [-- <command…>]\n\
\x20      gentle-pane split --agent    [--right|--down] [--cwd <dir>]\n\
Splits the pane that shows this agent's session, on the agent's machine.\n\
\x20 --terminal          Open a shell\n\
\x20 --agent             Start another Gentle Shell agent\n\
\x20 --right, --down     Where the new pane goes (default: where it fits)\n\
\x20 --cwd <dir>         Folder it starts in (default: the current folder)\n\
\x20 -- <command…>       Run this command in the new terminal\n\
\x20 --help              Show this help";

const USAGE: &str = "Run gentle-pane --help.";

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Parsed {
    Help,
    Split(PaneSplit),
}

/// Parses the words after `gentle-pane`.
pub fn parse(args: &[String]) -> Result<Parsed, String> {
    let mut words = args.iter().map(String::as_str);
    match words.next() {
        None | Some("--help" | "-h" | "help") => return Ok(Parsed::Help),
        Some("split") => {}
        Some(other) => return Err(format!("Unknown command: {other}. {USAGE}")),
    }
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
                    return Err(format!("Choose one of --terminal or --agent. {USAGE}"));
                }
            }
            "--right" | "--down" => {
                let this = if word == "--right" {
                    Direction::Right
                } else {
                    Direction::Down
                };
                if direction.replace(this).is_some_and(|old| old != this) {
                    return Err(format!("Choose one of --right or --down. {USAGE}"));
                }
            }
            "--cwd" => match words.next() {
                Some(dir) if !dir.is_empty() && cwd.is_none() => cwd = Some(PathBuf::from(dir)),
                Some(_) if cwd.is_some() => return Err(format!("--cwd given twice. {USAGE}")),
                _ => return Err(format!("--cwd needs a folder. {USAGE}")),
            },
            "--" => {
                command = words.by_ref().map(str::to_string).collect();
                if command.is_empty() {
                    return Err(format!("Nothing to run after --. {USAGE}"));
                }
            }
            other => return Err(format!("Unknown option: {other}. {USAGE}")),
        }
    }
    let Some(kind) = kind else {
        return Err(format!("Choose one of --terminal or --agent. {USAGE}"));
    };
    if kind == PaneKind::Agent && !command.is_empty() {
        return Err(format!("A command (-- …) needs --terminal. {USAGE}"));
    }
    Ok(Parsed::Split(PaneSplit {
        kind,
        direction,
        cwd,
        command,
    }))
}

/// The line typed into the new terminal. One word is used as written, so an
/// agent can pass a whole shell line (`-- 'cargo test && cargo run'`); several
/// words are quoted for a POSIX shell where needed.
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

/// The one line printed when the pane opened.
pub fn success_line(split: &PaneSplit, direction: Direction, cwd: &std::path::Path) -> String {
    let what = match split.kind {
        PaneKind::Terminal => "terminal",
        PaneKind::Agent => "agent",
    };
    let side = match direction {
        Direction::Right => "(right)",
        Direction::Down => "(below)",
        Direction::Tab => "in a tab of its own",
    };
    format!("Opened a {what} pane {side} in {}", cwd.display())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_words(words: &[&str]) -> Result<Parsed, String> {
        parse(&words.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    fn split(words: &[&str]) -> PaneSplit {
        match parse_words(words) {
            Ok(Parsed::Split(split)) => split,
            other => panic!("{words:?} → {other:?}"),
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
    fn success_line_names_kind_side_and_folder() {
        let split = split(&["split", "--terminal"]);
        assert_eq!(
            success_line(&split, Direction::Down, std::path::Path::new("/w/app")),
            "Opened a terminal pane (below) in /w/app"
        );
        assert_eq!(
            success_line(&split, Direction::Tab, std::path::Path::new("/w/app")),
            "Opened a terminal pane in a tab of its own in /w/app"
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
