//! The machines this computer reaches (Configuration → Remote access →
//! Machines): `machines.json`, next to this computer's identity key, a JSON
//! array of [`Machine`]. Each one was added from a host's pairing link and
//! keeps the host key's fingerprint it was paired with.

use serde::{Deserialize, Serialize};

/// A machine this computer paired with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Machine {
    /// What the person calls it: the link's host until renamed.
    pub name: String,
    /// The address or host name it is dialed at.
    pub host: String,
    pub port: u16,
    /// The fingerprint of the host key pinned when pairing.
    pub fingerprint: String,
}

/// The machines in `machines.json`'s text, or why it isn't a machine list.
pub fn parse(text: &str) -> Result<Vec<Machine>, String> {
    serde_json::from_str(text).map_err(|error| format!("not a machine list: {error}"))
}

/// `machines.json`'s text for `list`.
pub fn to_text(list: &[Machine]) -> String {
    let mut text = serde_json::to_string_pretty(list).unwrap_or_else(|_| "[]".into());
    text.push('\n');
    text
}

/// Add `machine` to `list`. A machine paired again (the same host key)
/// takes the new address and port and keeps the name it had.
pub fn add(list: &mut Vec<Machine>, machine: Machine) {
    match list
        .iter_mut()
        .find(|known| known.fingerprint == machine.fingerprint)
    {
        Some(known) => {
            known.host = machine.host;
            known.port = machine.port;
        }
        None => list.push(machine),
    }
}

/// A name as typed, trimmed; why not when it is empty.
pub fn parse_name(text: &str) -> Result<String, &'static str> {
    let name = text.trim();
    if name.is_empty() {
        return Err("Enter a name.");
    }
    Ok(name.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn machine(name: &str, host: &str, fingerprint: &str) -> Machine {
        Machine {
            name: name.into(),
            host: host.into(),
            port: 47470,
            fingerprint: fingerprint.into(),
        }
    }

    #[test]
    fn a_list_round_trips_through_its_file_text() {
        let list = vec![
            machine("studio", "studio.local", "SHA256:a"),
            machine("100.64.0.2", "100.64.0.2", "SHA256:b"),
        ];
        assert_eq!(parse(&to_text(&list)), Ok(list));
        assert_eq!(parse("[]"), Ok(Vec::new()));
    }

    #[test]
    fn a_damaged_file_is_refused_with_a_reason() {
        for text in ["", "{}", "[{\"name\":\"x\"}]", "[1]", "nope"] {
            assert!(
                parse(text).is_err_and(|reason| reason.starts_with("not a machine list")),
                "{text:?}"
            );
        }
    }

    #[test]
    fn pairing_the_same_host_again_moves_it_and_keeps_its_name() {
        let mut list = vec![machine("studio", "studio.local", "SHA256:a")];
        add(&mut list, machine("10.0.0.9", "10.0.0.9", "SHA256:a"));
        assert_eq!(list, [machine("studio", "10.0.0.9", "SHA256:a")]);
        add(&mut list, machine("laptop", "laptop", "SHA256:b"));
        assert_eq!(list.len(), 2);
        assert_eq!(list[1].name, "laptop");
    }

    #[test]
    fn a_name_is_trimmed_and_never_empty() {
        assert_eq!(parse_name("  studio "), Ok("studio".into()));
        assert_eq!(parse_name(" \t"), Err("Enter a name."));
    }
}
