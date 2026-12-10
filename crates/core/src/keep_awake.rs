//! Keep-awake policy while local agents are working: settings persistence
//! (`keepAwakeWhileAgentsWork` in `settings.json`) and pure state-transition
//! rules for holding and releasing the OS sleep inhibitor.

use std::time::Duration;

use serde_json::{Value, json};

/// Key of the app's `settings.json`.
pub const SETTINGS_KEY: &str = "keepAwakeWhileAgentsWork";

/// Default for a fresh install: keep the computer awake while local agents work.
pub const DEFAULT_ENABLED: bool = true;

/// Keep holding the OS sleep inhibitor this long after the last local agent
/// finishes, so consecutive turns do not flap the inhibitor.
pub const RELEASE_GRACE: Duration = Duration::from_secs(60);

/// What the app should do with its OS sleep inhibitor after `enabled` or
/// `working` changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoldDecision {
    /// Start holding the inhibitor (or keep it held and cancel any grace timer).
    Acquire,
    /// Keep holding as-is (no change needed).
    Keep,
    /// Keep holding for this grace duration, then release if still idle.
    ReleaseAfter(Duration),
    /// Release the inhibitor immediately (e.g. setting turned off or app exiting).
    ReleaseNow,
    /// Not holding and nothing to acquire.
    Idle,
}

/// Read `keepAwakeWhileAgentsWork` from `settings.json`; missing or non-boolean
/// values fall back to [`DEFAULT_ENABLED`].
pub fn from_json(value: Option<&Value>) -> bool {
    value.and_then(Value::as_bool).unwrap_or(DEFAULT_ENABLED)
}

/// Encode `keepAwakeWhileAgentsWork` for `settings.json`.
pub fn to_json(enabled: bool) -> Value {
    json!(enabled)
}

/// Decide how to update the OS sleep inhibitor given:
/// - `enabled`: whether the user setting is on
/// - `working`: whether at least one local agent is actively working
/// - `holding`: whether an OS sleep inhibitor is currently held
/// - `grace_pending`: whether a delayed-release timer is currently armed
pub fn transition(
    enabled: bool,
    working: bool,
    holding: bool,
    grace_pending: bool,
) -> HoldDecision {
    if !enabled {
        return if holding || grace_pending {
            HoldDecision::ReleaseNow
        } else {
            HoldDecision::Idle
        };
    }
    if working {
        return if holding && !grace_pending {
            HoldDecision::Keep
        } else {
            HoldDecision::Acquire
        };
    }
    if holding {
        if grace_pending {
            HoldDecision::Keep
        } else {
            HoldDecision::ReleaseAfter(RELEASE_GRACE)
        }
    } else {
        HoldDecision::Idle
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_defaults_to_enabled_when_missing_or_invalid() {
        assert!(from_json(None));
        assert!(from_json(Some(&json!("yes"))));
        assert!(from_json(Some(&json!(true))));
        assert!(!from_json(Some(&json!(false))));
        assert_eq!(to_json(true), json!(true));
        assert_eq!(to_json(false), json!(false));
    }

    #[test]
    fn acquires_when_enabled_and_local_agent_starts() {
        assert_eq!(transition(true, false, false, false), HoldDecision::Idle);
        assert_eq!(transition(true, true, false, false), HoldDecision::Acquire);
        assert_eq!(transition(true, true, true, false), HoldDecision::Keep);
    }

    #[test]
    fn releases_after_grace_when_work_finishes_and_cancels_grace_if_work_resumes() {
        assert_eq!(
            transition(true, false, true, false),
            HoldDecision::ReleaseAfter(RELEASE_GRACE)
        );
        assert_eq!(transition(true, false, true, true), HoldDecision::Keep);
        assert_eq!(transition(true, true, true, true), HoldDecision::Acquire);
    }

    #[test]
    fn disabling_setting_releases_immediately_without_grace() {
        assert_eq!(
            transition(false, true, true, false),
            HoldDecision::ReleaseNow
        );
        assert_eq!(
            transition(false, false, true, true),
            HoldDecision::ReleaseNow
        );
        assert_eq!(transition(false, true, false, false), HoldDecision::Idle);
    }
}
