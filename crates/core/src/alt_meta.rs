//! "Alt / Option is Meta": a user setting, off by default.

use serde_json::Value;

/// Key of the app's `settings.json`.
pub const SETTINGS_KEY: &str = "altAsMeta";

/// Whether Alt (Option on macOS) is Meta for every key in a terminal.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AltMeta {
    /// `true`: no Alt chord composes on macOS, Windows or Linux, so macOS
    /// Option+2 and Windows AltGr+2 reach the shell as Meta+2. Off, each
    /// system keeps its behavior: Option and AltGr type their characters,
    /// and Alt is Meta for every other key.
    pub enabled: bool,
}

impl AltMeta {
    /// Off by default; any non-boolean saved value falls back to off.
    pub fn from_json(value: &Value) -> Self {
        Self {
            enabled: value.as_bool().unwrap_or(false),
        }
    }

    pub fn to_json(self) -> Value {
        Value::Bool(self.enabled)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The default is off: each platform keeps its own behavior (macOS
    /// Option and Windows AltGr compose, Alt is Meta elsewhere), on macOS,
    /// Windows and Linux alike.
    #[test]
    fn the_setting_is_off_by_default_and_round_trips() {
        assert!(!AltMeta::default().enabled);
        assert!(!AltMeta::from_json(&Value::Null).enabled);
        for odd in [json!({}), json!("meta"), json!("true"), json!(1)] {
            assert!(!AltMeta::from_json(&odd).enabled, "{odd}");
        }
        let on = AltMeta::from_json(&Value::Bool(true));
        assert!(on.enabled);
        assert_eq!(on.to_json(), Value::Bool(true));
        assert_eq!(SETTINGS_KEY, "altAsMeta");
    }

    /// Only the boolean `true` turns it on; the other JSON spellings of
    /// "yes" that a hand-edited file might hold are off, like a missing key.
    #[test]
    fn only_the_boolean_true_turns_the_setting_on() {
        for off in [json!(false), json!(0), json!(0.0)] {
            let setting = AltMeta::from_json(&off);
            assert!(!setting.enabled, "{off}");
            assert_eq!(setting.to_json(), Value::Bool(false), "{off}");
        }
        assert_eq!(AltMeta::default().to_json(), Value::Bool(false));
        assert!(AltMeta::from_json(&json!(true)).enabled);
    }
}
