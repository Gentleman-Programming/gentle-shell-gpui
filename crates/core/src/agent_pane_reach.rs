//! Which panes of its tab an agent's `gentle-pane read`/`wait`/`run`/
//! `keys`/`close` reach (issue #874): the ones its own session opened with
//! `gentle-pane split`; every other terminal and agent pane of its tab (the
//! person's, other agents', other machines') only while the person turned
//! on the switch in Configuration › Remote access, saved in the app's
//! `settings.json` ([`SETTINGS_KEY`]). Off unless saved on.

use serde_json::Value;

/// Key of the app's `settings.json`. New because the switch's meaning and
/// label changed: the earlier `agentPanesOtherMachines` (on this unreleased
/// branch only) was described as other machines only, so a value saved for
/// it isn't read here.
pub const SETTINGS_KEY: &str = "agentPanesNotTheirs";

/// The saved switch; anything but `true` keeps it off.
pub fn from_json(value: &Value) -> bool {
    *value == Value::Bool(true)
}

/// Whether an agent may work pane `id`: one its session `opened`, or any
/// while panes it didn't open are `allowed`; when not, the error the agent
/// reads, naming `switch`: where the person turns it on.
pub fn reach(id: &str, opened: bool, allowed: bool, switch: &str) -> Result<(), String> {
    if opened || allowed {
        return Ok(());
    }
    Err(format!(
        "{id} wasn't opened by this agent: the person can allow it in {switch}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SWITCH: &str = "Configuration → Remote access → Agents use panes they didn't open";

    #[test]
    fn an_agent_reaches_the_panes_it_opened_with_the_switch_off() {
        assert_eq!(reach("p3", true, false, SWITCH), Ok(()));
    }

    #[test]
    fn a_pane_the_agent_did_not_open_is_refused_naming_the_switch() {
        assert_eq!(
            reach("p4", false, false, SWITCH),
            Err(format!(
                "p4 wasn't opened by this agent: the person can allow it in {SWITCH}"
            ))
        );
    }

    #[test]
    fn with_the_switch_on_an_agent_reaches_panes_it_did_not_open() {
        assert_eq!(reach("p4", false, true, SWITCH), Ok(()));
    }

    #[test]
    fn only_a_saved_true_turns_it_on() {
        assert!(from_json(&Value::Bool(true)));
        for off in [
            Value::Bool(false),
            Value::Null,
            Value::from("true"),
            Value::from(1),
        ] {
            assert!(!from_json(&off), "{off}");
        }
    }
}
