//! Which theme follows the system's light or dark appearance: the `themeMode`,
//! `themeLight` and `themeDark` keys of the app's `settings.json`.
//!
//! In Manual the theme the user picked (`theme`) stays put. In Auto the app
//! shows `themeLight` while the system is light and `themeDark` while it is
//! dark, and switches when the system does (on macOS, Appearance set to Auto
//! changes it at sunset and sunrise).

use serde_json::{Map, Value};

/// The `themeMode` key: `"auto"` or `"manual"`.
pub const MODE_KEY: &str = "themeMode";
/// The `themeLight` key: the theme shown while the system is light.
pub const LIGHT_KEY: &str = "themeLight";
/// The `themeDark` key: the theme shown while the system is dark.
pub const DARK_KEY: &str = "themeDark";

/// The light theme Auto starts with: the plain white one most apps look like.
pub const DEFAULT_LIGHT: &str = "GitHub Light";
/// The dark theme Auto starts with: Gentle Shell's own.
pub const DEFAULT_DARK: &str = "Gentleman-Sexy";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeMode {
    /// The theme the user picked, whatever the system's appearance.
    #[default]
    Manual,
    /// The light or dark theme, following the system's appearance.
    Auto,
}

impl ThemeMode {
    pub const ALL: [ThemeMode; 2] = [ThemeMode::Manual, ThemeMode::Auto];

    /// The saved value: `"auto"` is Auto; anything else, or nothing, is Manual,
    /// so a file from before this setting keeps its theme.
    pub fn from_json(value: Option<&Value>) -> Self {
        match value.and_then(Value::as_str) {
            Some(text) if text.trim().eq_ignore_ascii_case("auto") => ThemeMode::Auto,
            _ => ThemeMode::Manual,
        }
    }

    pub fn to_json(self) -> Value {
        Value::String(
            match self {
                ThemeMode::Manual => "manual",
                ThemeMode::Auto => "auto",
            }
            .to_string(),
        )
    }
}

/// The saved Auto choice: the mode and the theme for each appearance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeAppearance {
    pub mode: ThemeMode,
    pub light: String,
    pub dark: String,
}

impl Default for ThemeAppearance {
    fn default() -> Self {
        Self {
            mode: ThemeMode::Manual,
            light: DEFAULT_LIGHT.to_string(),
            dark: DEFAULT_DARK.to_string(),
        }
    }
}

impl ThemeAppearance {
    /// Reads the three keys from the settings object. A missing, empty or
    /// non-text theme name keeps its default.
    pub fn from_settings(settings: &Value) -> Self {
        let name = |key: &str, default: &str| {
            settings
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .unwrap_or(default)
                .to_string()
        };
        Self {
            mode: ThemeMode::from_json(settings.get(MODE_KEY)),
            light: name(LIGHT_KEY, DEFAULT_LIGHT),
            dark: name(DARK_KEY, DEFAULT_DARK),
        }
    }

    /// The three keys to save, ready for the settings object.
    pub fn to_entries(&self) -> Map<String, Value> {
        let mut entries = Map::new();
        entries.insert(MODE_KEY.to_string(), self.mode.to_json());
        entries.insert(LIGHT_KEY.to_string(), Value::String(self.light.clone()));
        entries.insert(DARK_KEY.to_string(), Value::String(self.dark.clone()));
        entries
    }

    /// The theme Auto shows for the system's appearance.
    pub fn for_appearance(&self, system_dark: bool) -> &str {
        if system_dark { &self.dark } else { &self.light }
    }

    /// The theme to show: in Auto the one for the system's appearance, in
    /// Manual the user's pick (`None` leaves the usual default to the caller).
    pub fn wanted<'a>(&'a self, manual: Option<&'a str>, system_dark: bool) -> Option<&'a str> {
        match self.mode {
            ThemeMode::Auto => Some(self.for_appearance(system_dark)),
            ThemeMode::Manual => manual,
        }
    }

    /// Sets the theme of the slot that matches the theme's own brightness: a
    /// light theme becomes the light one, a dark theme the dark one.
    pub fn assign(&mut self, name: &str, theme_is_light: bool) {
        if theme_is_light {
            self.light = name.to_string();
        } else {
            self.dark = name.to_string();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn missing_keys_keep_manual_and_the_default_pair() {
        let saved = ThemeAppearance::from_settings(&json!({ "theme": "Dracula" }));
        assert_eq!(saved.mode, ThemeMode::Manual);
        assert_eq!(saved.light, "GitHub Light");
        assert_eq!(saved.dark, "Gentleman-Sexy");
    }

    #[test]
    fn only_auto_turns_it_on_and_the_mode_round_trips() {
        assert_eq!(
            ThemeMode::from_json(Some(&json!(" AUTO "))),
            ThemeMode::Auto
        );
        assert_eq!(
            ThemeMode::from_json(Some(&json!("system"))),
            ThemeMode::Manual
        );
        assert_eq!(ThemeMode::from_json(Some(&json!(true))), ThemeMode::Manual);
        assert_eq!(ThemeMode::from_json(None), ThemeMode::Manual);
        for mode in ThemeMode::ALL {
            assert_eq!(ThemeMode::from_json(Some(&mode.to_json())), mode);
        }
    }

    #[test]
    fn saved_names_are_read_and_bad_ones_keep_the_default() {
        let saved = ThemeAppearance::from_settings(&json!({
            "themeMode": "auto",
            "themeLight": "  Catppuccin Latte ",
            "themeDark": "",
        }));
        assert_eq!(saved.mode, ThemeMode::Auto);
        assert_eq!(saved.light, "Catppuccin Latte");
        assert_eq!(saved.dark, "Gentleman-Sexy");
        let odd = ThemeAppearance::from_settings(&json!({ "themeLight": 3 }));
        assert_eq!(odd.light, "GitHub Light");
    }

    #[test]
    fn entries_round_trip_through_the_settings_object() {
        let choice = ThemeAppearance {
            mode: ThemeMode::Auto,
            light: "Studio Light".into(),
            dark: "Dracula".into(),
        };
        let settings = Value::Object(choice.to_entries());
        assert_eq!(
            settings,
            json!({ "themeMode": "auto", "themeLight": "Studio Light", "themeDark": "Dracula" })
        );
        assert_eq!(ThemeAppearance::from_settings(&settings), choice);
    }

    #[test]
    fn auto_follows_the_system_and_manual_keeps_the_pick() {
        let mut choice = ThemeAppearance::default();
        assert_eq!(choice.wanted(Some("Dracula"), true), Some("Dracula"));
        assert_eq!(choice.wanted(None, false), None);
        choice.mode = ThemeMode::Auto;
        assert_eq!(choice.wanted(Some("Dracula"), true), Some("Gentleman-Sexy"));
        assert_eq!(choice.wanted(Some("Dracula"), false), Some("GitHub Light"));
    }

    #[test]
    fn a_theme_fills_the_slot_of_its_own_brightness() {
        let mut choice = ThemeAppearance::default();
        choice.assign("Catppuccin Latte", true);
        choice.assign("Dracula", false);
        assert_eq!(choice.light, "Catppuccin Latte");
        assert_eq!(choice.dark, "Dracula");
    }
}
