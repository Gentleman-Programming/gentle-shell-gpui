//! Whether prompt history is captured: the environment value
//! `GENTLE_PI_HISTORY_CAPTURE` wins, then the persisted preference
//! `history-capture.json`, then off. A missing, malformed or unreadable
//! preference fails closed. The rules are the Gentle Shell TUI's, so one
//! preference governs both.

use serde_json::Value;

use super::identity;

pub const ENV: &str = "GENTLE_PI_HISTORY_CAPTURE";
pub const FILE: &str = "history-capture.json";
const SCHEMA: &str = "gentle-pi.history-capture/v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policy {
    On,
    Off,
}

/// What was read of the preference file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preference<'a> {
    /// No file there yet: off by default, and not malformed.
    Missing,
    /// A file that could not be read.
    Unreadable,
    /// The file's text.
    Text(&'a str),
}

/// What decided that capture is on or off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Environment,
    File,
    Default,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Resolution {
    pub enabled: bool,
    pub source: Source,
    /// The persisted preference, reported even while the environment overrides it.
    pub preference: Policy,
    pub environment_override: Option<Policy>,
    pub malformed: bool,
}

/// Only an explicit value overrides: `1`, `true` or `on`, `0`, `false` or
/// `off`, in any case and spacing. Anything else defers to the preference.
pub fn environment_override(value: Option<&str>) -> Option<Policy> {
    match identity::trim(value?).to_lowercase().as_str() {
        "1" | "true" | "on" => Some(Policy::On),
        "0" | "false" | "off" => Some(Policy::Off),
        _ => None,
    }
}

/// The preference file's policy. `None` for any shape but exactly the two
/// keys `schema` and `policy`.
pub fn parse_preference(raw: &str) -> Option<Policy> {
    let Value::Object(fields) = serde_json::from_str(raw).ok()? else {
        return None;
    };
    if fields.len() != 2 {
        return None;
    }
    if fields.get("schema")?.as_str()? != SCHEMA {
        return None;
    }
    match fields.get("policy")?.as_str()? {
        "on" => Some(Policy::On),
        "off" => Some(Policy::Off),
        _ => None,
    }
}

/// The preference as read: its policy, what answered and whether it is malformed.
fn read(file: Preference) -> (Policy, Source, bool) {
    match file {
        Preference::Missing => (Policy::Off, Source::Default, false),
        Preference::Unreadable => (Policy::Off, Source::File, true),
        Preference::Text(raw) => match parse_preference(raw) {
            Some(policy) => (policy, Source::File, false),
            None => (Policy::Off, Source::File, true),
        },
    }
}

/// The full resolution, for the settings screen and the notices; it always
/// reports the preference.
pub fn resolve(environment: Option<&str>, file: Preference) -> Resolution {
    let (preference, source, malformed) = read(file);
    let environment_override = environment_override(environment);
    Resolution {
        enabled: environment_override.unwrap_or(preference) == Policy::On,
        source: environment_override.map_or(source, |_| Source::Environment),
        preference,
        environment_override,
        malformed,
    }
}

/// The per-prompt gate: an explicit environment value never needs the
/// preference file.
pub fn enabled(environment: Option<&str>, file: Preference) -> bool {
    match environment_override(environment) {
        Some(policy) => policy == Policy::On,
        None => read(file).0 == Policy::On,
    }
}

/// The preference file's content for `policy`, newline included.
pub fn serialize_preference(policy: Policy) -> String {
    let word = match policy {
        Policy::On => "on",
        Policy::Off => "off",
    };
    let mut file = String::from(r#"{"schema":"gentle-pi.history-capture/v1","policy":""#);
    file.push_str(word);
    file.push('"');
    file.push_str("}\n");
    file
}

#[cfg(test)]
mod tests {
    use super::*;

    const ON: Preference =
        Preference::Text(r#"{"schema":"gentle-pi.history-capture/v1","policy":"on"}"#);
    const OFF: Preference =
        Preference::Text(r#"{"schema":"gentle-pi.history-capture/v1","policy":"off"}"#);

    #[test]
    fn only_explicit_values_override() {
        assert_eq!(environment_override(Some("  ON ")), Some(Policy::On));
        assert_eq!(environment_override(Some("True")), Some(Policy::On));
        assert_eq!(environment_override(Some("1")), Some(Policy::On));
        assert_eq!(environment_override(Some("off")), Some(Policy::Off));
        assert_eq!(environment_override(Some("0")), Some(Policy::Off));
        assert_eq!(environment_override(Some(" FALSE ")), Some(Policy::Off));
        assert_eq!(environment_override(Some("yes")), None);
        assert_eq!(environment_override(Some("")), None);
        assert_eq!(environment_override(None), None);
    }

    #[test]
    fn the_preference_needs_exactly_its_two_keys() {
        assert_eq!(
            parse_preference(r#"{"schema":"gentle-pi.history-capture/v1","policy":"on"}"#),
            Some(Policy::On)
        );
        assert_eq!(
            parse_preference(r#"{"policy":"off","schema":"gentle-pi.history-capture/v1"}"#),
            Some(Policy::Off),
            "the key order does not matter"
        );
        for raw in [
            r#"{"schema":"gentle-pi.history-capture/v1","policy":"maybe"}"#,
            r#"{"schema":"gentle-pi.history-capture/v2","policy":"on"}"#,
            r#"{"schema":"gentle-pi.history-capture/v1","policy":"on","extra":1}"#,
            r#"{"schema":"gentle-pi.history-capture/v1"}"#,
            r#"{"policy":"on"}"#,
            r#"["on"]"#,
            "{bad json}",
        ] {
            assert_eq!(parse_preference(raw), None, "{raw:?}");
        }
    }

    #[test]
    fn a_missing_preference_is_off_by_default_and_not_malformed() {
        assert_eq!(
            resolve(None, Preference::Missing),
            Resolution {
                enabled: false,
                source: Source::Default,
                preference: Policy::Off,
                environment_override: None,
                malformed: false,
            }
        );
    }

    #[test]
    fn an_unreadable_or_invalid_preference_fails_closed_as_malformed() {
        let expected = Resolution {
            enabled: false,
            source: Source::File,
            preference: Policy::Off,
            environment_override: None,
            malformed: true,
        };
        assert_eq!(resolve(None, Preference::Unreadable), expected);
        assert_eq!(resolve(None, Preference::Text("{bad")), expected);
        assert!(!enabled(None, Preference::Unreadable));
    }

    #[test]
    fn the_file_decides_when_the_environment_is_silent() {
        assert!(resolve(None, ON).enabled);
        assert_eq!(resolve(None, ON).source, Source::File);
        assert!(enabled(None, ON));
        assert!(!enabled(None, OFF));
    }

    #[test]
    fn the_environment_wins_and_the_preference_is_still_reported() {
        assert_eq!(
            resolve(Some("0"), ON),
            Resolution {
                enabled: false,
                source: Source::Environment,
                preference: Policy::On,
                environment_override: Some(Policy::Off),
                malformed: false,
            }
        );
        assert_eq!(
            resolve(Some("1"), Preference::Unreadable),
            Resolution {
                enabled: true,
                source: Source::Environment,
                preference: Policy::Off,
                environment_override: Some(Policy::On),
                malformed: true,
            }
        );
        assert!(
            enabled(Some("1"), Preference::Unreadable),
            "an explicit value never needs the file"
        );
    }

    #[test]
    fn the_preference_is_written_in_the_extensions_shape() {
        assert_eq!(
            serialize_preference(Policy::On),
            r#"{"schema":"gentle-pi.history-capture/v1","policy":"on"}"#.to_owned() + "\n"
        );
        assert_eq!(
            parse_preference(&serialize_preference(Policy::Off)),
            Some(Policy::Off)
        );
    }
}
