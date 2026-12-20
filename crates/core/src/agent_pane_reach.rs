//! Which panes of its tab an agent's `gentle-pane read`/`wait`/`run`/
//! `keys`/`close` reach (issue #874): every terminal and agent pane on the
//! agent's own machine; one of another machine only while the person turned
//! on the switch in Configuration › Remote access, saved in the app's
//! `settings.json` ([`SETTINGS_KEY`]). Off unless saved on.

use serde_json::Value;

/// Key of the app's `settings.json`.
pub const SETTINGS_KEY: &str = "agentPanesOtherMachines";

/// The saved switch; anything but `true` keeps it off.
pub fn from_json(value: &Value) -> bool {
    *value == Value::Bool(true)
}

/// Whether an agent of the machine whose key is `agent` may work pane `id`,
/// of the machine whose key is `pane` and whose name is `pane_name`, with
/// other machines' panes `allowed` or not; when not, the error the agent
/// reads, naming `switch`: where the person turns it on.
pub fn reach(
    id: &str,
    agent: &str,
    pane: &str,
    pane_name: &str,
    allowed: bool,
    switch: &str,
) -> Result<(), String> {
    if agent == pane || allowed {
        return Ok(());
    }
    Err(format!(
        "{id} is on another machine ({pane_name}): turn on {switch} to let agents reach it"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SWITCH: &str = "Configuration → Remote access → Agents reach other machines' panes";

    #[test]
    fn an_agent_reaches_its_own_machines_panes_and_others_only_when_allowed() {
        assert_eq!(
            reach("p3", "studio", "studio", "studio", false, SWITCH),
            Ok(())
        );
        assert_eq!(
            reach("p4", "studio", "local", "this computer", false, SWITCH),
            Err(format!(
                "p4 is on another machine (this computer): turn on {SWITCH} to let agents reach it"
            ))
        );
        assert_eq!(
            reach("p4", "studio", "local", "this computer", true, SWITCH),
            Ok(())
        );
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
