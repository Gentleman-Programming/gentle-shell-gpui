//! Release eligibility for local subscription agents.

use crate::version::{is_newer, stable_parts};
use serde::Deserialize;

pub fn available(current: &str, latest: &str) -> bool {
    stable_parts(latest)
        .zip(stable_parts(current))
        .is_some_and(|(latest, current)| is_newer(latest, current))
}

/// `agy --no-server models` prints one tab-separated ID and display name per row.
pub fn agy_has_models(output: &str) -> bool {
    output.lines().any(|line| {
        line.split_once('\t').is_some_and(|(id, name)| {
            let name = name.trim();
            !id.is_empty()
                && !id.contains(char::is_whitespace)
                && !id.ends_with(':')
                && !name.is_empty()
                && !(id == "ID" && name == "Name")
        })
    })
}

pub fn agy_version(manifest: &str) -> Option<String> {
    #[derive(Deserialize)]
    struct Manifest {
        version: String,
    }
    Some(serde_json::from_str::<Manifest>(manifest).ok()?.version)
}

pub fn claude_connected(status: &str) -> bool {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Status {
        logged_in: bool,
        auth_method: String,
    }
    serde_json::from_str::<Status>(status)
        .is_ok_and(|s| s.logged_in && s.auth_method == "claude.ai")
}

/// Only a native installation matching `--version` can update itself.
pub fn claude_channel<'a>(report: &'a str, current: &str) -> Option<&'a str> {
    let field = |name: &str| {
        let mut values = report
            .lines()
            .filter_map(|line| line.trim().strip_prefix(name));
        let value = values.next()?;
        values.next().is_none().then_some(value)
    };
    if field("Running: ")? != format!("native ({current})")
        || field("Config install method: ")? != "native"
    {
        return None;
    }
    let channel = field("Auto-update channel: ")?;
    matches!(channel, "stable" | "latest").then_some(channel)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_newer_stable_releases_are_available() {
        assert!(available("1.6.7", "1.6.10"));
        assert!(!available("unknown", "1.6.10"));
        for latest in ["1.6.7", "1.6.6", "", "1.6.8-beta"] {
            assert!(!available("1.6.7", latest));
        }
    }

    #[test]
    fn agy_requires_a_model_id_and_display_name() {
        assert!(agy_has_models("id-with-dashes\tDisplay name (suffix)\r\n"));
        for output in [
            "",
            "Error: sign in first",
            "id-only\t ",
            "\tName",
            "Error: failed\tName",
        ] {
            assert!(!agy_has_models(output));
        }
    }

    #[test]
    fn agy_header_alone_is_not_a_model() {
        assert!(!agy_has_models("ID\tName\r\n"));
        assert!(agy_has_models("ID\tName\r\ncustom\tCustom model\r\n"));
    }

    #[test]
    fn agy_tabbed_diagnostic_is_not_a_model() {
        assert!(!agy_has_models("Error:\tsign in first"));
    }

    #[test]
    fn reads_the_antigravity_manifest_version_only() {
        assert_eq!(
            agy_version(r#"{"version":"1.6.10"}"#).as_deref(),
            Some("1.6.10")
        );
        assert_eq!(agy_version(r#"{"other":"1.6.10"}"#), None);
    }

    #[test]
    fn claude_requires_a_subscription_not_just_an_api_key() {
        assert!(claude_connected(
            r#"{"loggedIn":true,"authMethod":"claude.ai"}"#
        ));
        for status in [
            "{}",
            r#"{"loggedIn":true,"authMethod":"api_key"}"#,
            r#"{"loggedIn":false,"authMethod":"claude.ai"}"#,
        ] {
            assert!(!claude_connected(status));
        }
    }

    #[test]
    fn claude_follows_the_native_installations_own_channel() {
        for channel in ["stable", "latest"] {
            let report = format!(
                "  Running: native (2.1.352)\r\n  Config install method: native\r\n  Auto-update channel: {channel}\r\n"
            );
            assert_eq!(claude_channel(&report, "2.1.352"), Some(channel));
            assert_eq!(claude_channel(&report, "2.1.351"), None);
        }
        for report in [
            "Running: native (2.1.352)\nConfig install method: native",
            "Running: npm\nConfig install method: native\nAuto-update channel: latest",
            "Running: native (2.1.352)\nConfig install method: npm\nAuto-update channel: latest",
            "Running: native (2.1.352)\nConfig install method: native\nAuto-update channel: unknown",
        ] {
            assert_eq!(claude_channel(report, "2.1.352"), None);
        }
    }
}
