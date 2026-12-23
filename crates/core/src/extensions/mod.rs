//! User extensions' pure policy (docs/adr/0005-user-extensions.md): the
//! `extension.json` manifest, declared settings, budgets, timers, the log,
//! private storage and the notice queue. No threads, clocks or files here:
//! the runtime and the host feed strings, values and instants in and act on
//! what comes back.

pub mod budget;
pub mod localized;
pub mod log;
pub mod manifest;
pub mod notices;
pub mod settings;
pub mod storage;
pub mod timers;

#[cfg(test)]
mod examples_test;

pub use budget::{Budget, CpuShare, DisableReason, Fatal, Supervisor, frame_interval};
pub use localized::Localized;
pub use log::LogRing;
pub use manifest::{Command, Manifest, validate_folder};
pub use notices::{Closed, Entry, Notice, NoticeAction, NoticeKey, NoticeQueue, Placement};
pub use settings::{SettingDecl, SettingKind, resolve, validate_set};
pub use storage::{check_storage, check_storage_set};
pub use timers::Timers;

use serde_json::{Map, Value};

/// Longest extension, command, setting, notice or action id.
pub const ID_MAX: usize = 64;

/// Windows device names: a folder with one of these names can't be created
/// or opened there, so an extension id may not be one.
const RESERVED: [&str; 24] = [
    "con", "prn", "aux", "nul", "com0", "com1", "com2", "com3", "com4", "com5", "com6", "com7",
    "com8", "com9", "lpt0", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// An id the core may use as a single directory name on every system and as
/// a map key: 1–64 characters of `a-z`, `0-9` and `-`, starting with a
/// letter, with no `--` and not a Windows device name (`con`, `nul`,
/// `com1`…). No `.`, `/` or `\` can appear, so it never escapes its folder.
pub fn is_valid_id(id: &str) -> bool {
    let len = id.chars().count();
    (1..=ID_MAX).contains(&len)
        && id.starts_with(|c: char| c.is_ascii_lowercase())
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !id.contains("--")
        && !RESERVED.contains(&id)
}

const ID_RULE: &str = "must be 1-64 characters of a-z, 0-9 and -, start with a letter, \
                       not contain -- and not be a Windows device name";

/// `text` cut to at most `max` characters, the last one `…` when it was
/// longer.
fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut cut: String = text.chars().take(max.saturating_sub(1)).collect();
    cut.push('…');
    cut
}

/// A string of `min`–`max` characters (with `min > 0`, blank counts as
/// empty); the problem, if any, names `path`.
fn text_value(
    value: &Value,
    path: &str,
    min: usize,
    max: usize,
    errors: &mut Vec<String>,
) -> String {
    let Some(text) = value.as_str() else {
        errors.push(format!("{path}: must be a string"));
        return String::new();
    };
    if min > 0 && text.trim().is_empty() {
        errors.push(format!("{path}: must not be empty"));
    } else if text.chars().count() > max {
        errors.push(format!("{path}: must be at most {max} characters"));
    }
    text.to_string()
}

/// The `id` field of `obj`, following [`is_valid_id`].
fn required_id(obj: &Map<String, Value>, path: &str, errors: &mut Vec<String>) -> String {
    match obj.get("id") {
        None => {
            errors.push(format!("{path}: missing"));
            String::new()
        }
        Some(Value::String(id)) if is_valid_id(id) => id.clone(),
        Some(Value::String(_)) => {
            errors.push(format!("{path}: {ID_RULE}"));
            String::new()
        }
        Some(_) => {
            errors.push(format!("{path}: must be a string"));
            String::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_safe_single_directory_names() {
        for good in [
            "water",
            "a",
            "a1-b2",
            "con-x",
            "com10",
            "nulls",
            &"a".repeat(64),
        ] {
            assert!(is_valid_id(good), "{good}");
        }
        for bad in [
            "",
            "..",
            "a..b",
            "a/b",
            "a\\b",
            "a.b",
            "Water",
            "9lives",
            "-a",
            "a--b",
            "a b",
            "ñ",
            "con",
            "prn",
            "aux",
            "nul",
            "com1",
            "com9",
            "lpt1",
            "lpt9",
            &"a".repeat(65),
        ] {
            assert!(!is_valid_id(bad), "{bad}");
        }
    }

    #[test]
    fn truncation_keeps_the_limit_with_an_ellipsis() {
        assert_eq!(truncate("abc", 3), "abc");
        assert_eq!(truncate("abcd", 3), "ab…");
        assert_eq!(truncate("ñññ", 2), "ñ…");
    }
}
