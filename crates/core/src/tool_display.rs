//! How an agent tab shows tool calls in the conversation (Configuration ›
//! Appearance), saved in the app's `settings.json`: folded to a quiet row
//! ([`ToolDisplay::Quiet`], the default) or hidden once finished until
//! revealed with the shortcut ([`ToolDisplay::Hidden`]).

use serde_json::Value;

pub const DISPLAY_KEY: &str = "toolDisplay";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ToolDisplay {
    /// Finished calls fold to one quiet row; runs group into one line.
    #[default]
    Quiet,
    /// Finished calls draw nothing; the shortcut shows every call.
    Hidden,
}

impl ToolDisplay {
    pub const ALL: [ToolDisplay; 2] = [ToolDisplay::Quiet, ToolDisplay::Hidden];

    /// What the settings file calls it.
    pub fn id(self) -> &'static str {
        match self {
            ToolDisplay::Quiet => "quiet",
            ToolDisplay::Hidden => "hidden",
        }
    }

    /// Read the saved value; missing or unknown reads as [`Self::Quiet`].
    pub fn from_json(value: Option<&Value>) -> Self {
        match value.and_then(Value::as_str) {
            Some("hidden") => ToolDisplay::Hidden,
            _ => ToolDisplay::Quiet,
        }
    }

    /// The value saved in the settings file.
    pub fn to_json(self) -> Value {
        self.id().into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_saved_value_reads_back() {
        for mode in ToolDisplay::ALL {
            assert_eq!(ToolDisplay::from_json(Some(&mode.to_json())), mode);
        }
    }

    #[test]
    fn a_missing_or_unknown_value_reads_as_quiet() {
        for value in [
            None,
            Some(json!("")),
            Some(json!("collapsed")),
            Some(json!(true)),
        ] {
            assert_eq!(ToolDisplay::from_json(value.as_ref()), ToolDisplay::Quiet);
        }
    }
}
