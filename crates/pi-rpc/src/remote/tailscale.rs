//! This machine's own Tailscale CLI: finding it, running it and, from
//! `tailscale status --json`, listing the owner's other devices that run a
//! Gentle Shell server on the tailnet. The server asks the same CLI who a
//! caller is (`server/src/tailnet.rs`); the app asks it what else is there.

use super::tailnet;
use anyhow::{Context as _, Result, anyhow, bail};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

/// How long a `tailscale` command may take.
const CLI_DEADLINE: Duration = Duration::from_secs(10);

/// `$GENTLE_SHELL_TAILSCALE`, else `tailscale` on the PATH, else the macOS
/// app's CLI.
pub fn find() -> Option<PathBuf> {
    std::env::var_os("GENTLE_SHELL_TAILSCALE")
        .filter(|program| !program.is_empty())
        .map(PathBuf::from)
        .or_else(|| crate::find_program("tailscale"))
        .or_else(|| {
            let app = PathBuf::from("/Applications/Tailscale.app/Contents/MacOS/Tailscale");
            app.is_file().then_some(app)
        })
}

/// Run `program args…` and parse its JSON output. Its complaints go to
/// this process's stderr (the server's log).
pub fn json(program: &Path, args: &[&str]) -> Result<Value> {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::inherit());
    let (ok, out) = crate::output_within(&mut command, CLI_DEADLINE).ok_or_else(|| {
        anyhow!(
            "{} did not answer within {CLI_DEADLINE:?}",
            program.display()
        )
    })?;
    if !ok {
        bail!("tailscale {} failed; see the log", args[0]);
    }
    serde_json::from_str(&out).with_context(|| format!("tailscale {} did not print JSON", args[0]))
}

/// Another device of the tailnet's owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peer {
    /// Its MagicDNS name, lowercase and without the trailing dot.
    pub host: String,
    /// Its Tailscale machine name: the first label of `host`.
    pub name: String,
    /// `linux`, `windows`, `macOS`, `android`…
    pub os: String,
}

/// The devices of the user who owns this machine that are online, in
/// `tailscale status --json`, sorted by name. Another user's devices, tagged
/// ones (a server, CI: no person owns them), offline ones and any without a
/// MagicDNS name are left out; a tagged machine has no owner, so it has no
/// peers either.
pub fn parse_peers(status: &Value) -> Vec<Peer> {
    let tagged = |node: &Value| node["Tags"].as_array().is_some_and(|tags| !tags.is_empty());
    let own = &status["Self"];
    let Some(owner) = own["UserID"].as_i64().filter(|_| !tagged(own)) else {
        return Vec::new();
    };
    let mut peers: Vec<Peer> = status["Peer"]
        .as_object()
        .into_iter()
        .flat_map(|peers| peers.values())
        .filter(|node| {
            node["Online"] == true && node["UserID"].as_i64() == Some(owner) && !tagged(node)
        })
        .filter_map(|node| {
            let host = node["DNSName"]
                .as_str()?
                .trim_end_matches('.')
                .to_ascii_lowercase();
            let name = host.split('.').next().filter(|name| !name.is_empty())?;
            Some(Peer {
                name: name.to_string(),
                os: node["OS"].as_str().unwrap_or_default().to_string(),
                host,
            })
        })
        .collect();
    peers.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.host.cmp(&b.host)));
    peers
}

/// The owner's other online devices ([`parse_peers`]), asked of Tailscale.
pub fn peers() -> Result<Vec<Peer>> {
    let program = find().ok_or_else(|| {
        anyhow!("Tailscale's CLI was not found on this computer; is Tailscale installed?")
    })?;
    let status = json(&program, &["status", "--json"])?;
    let state = status["BackendState"].as_str().unwrap_or_default();
    if state != "Running" {
        bail!("Tailscale is not connected here (it is {state:?})");
    }
    Ok(parse_peers(&status))
}

/// The owner's other online devices that answer as a Gentle Shell server on
/// `port` within `within`, each tried on its own thread so a device that
/// drops the connection costs one wait, not one per device.
pub fn find_servers(port: u16, within: Duration) -> Result<Vec<Peer>> {
    let tried: Vec<(Peer, std::thread::JoinHandle<bool>)> = peers()?
        .into_iter()
        .map(|peer| {
            let host = peer.host.clone();
            let probe = std::thread::spawn(move || tailnet::answers(&host, port, within));
            (peer, probe)
        })
        .collect();
    Ok(tried
        .into_iter()
        .filter_map(|(peer, probe)| probe.join().unwrap_or(false).then_some(peer))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn node(dns: &str, user: i64, online: bool) -> Value {
        json!({"DNSName": dns, "HostName": "ignored", "OS": "linux", "Online": online,
               "UserID": user, "Tags": null})
    }

    #[test]
    fn only_the_owners_online_untagged_devices_with_a_magicdns_name_are_listed() {
        let status = json!({
            "Self": {"UserID": 7, "DNSName": "me.tail1.ts.net.", "Tags": null},
            "Peer": {
                "a": node("Zed.Tail1.ts.net.", 7, true),
                "b": node("alpha.tail1.ts.net.", 7, true),
                "c": node("asleep.tail1.ts.net.", 7, false),
                "d": node("friend.tail1.ts.net.", 8, true),
                "e": node("", 7, true),
                "f": {"DNSName": "ci.tail1.ts.net.", "OS": "linux", "Online": true,
                      "UserID": 7, "Tags": ["tag:ci"]},
            }
        });
        let peers = parse_peers(&status);
        assert_eq!(
            peers,
            vec![
                Peer {
                    host: "alpha.tail1.ts.net".into(),
                    name: "alpha".into(),
                    os: "linux".into()
                },
                Peer {
                    host: "zed.tail1.ts.net".into(),
                    name: "zed".into(),
                    os: "linux".into()
                },
            ]
        );
    }

    #[test]
    fn a_tagged_machine_has_no_owner_so_no_peers() {
        let status = json!({
            "Self": {"UserID": 7, "Tags": ["tag:server"]},
            "Peer": {"a": node("a.tail1.ts.net.", 7, true)}
        });
        assert!(parse_peers(&status).is_empty());
    }

    #[test]
    fn a_status_without_peers_or_owner_lists_nothing() {
        assert!(parse_peers(&json!({"Self": {"UserID": 7}})).is_empty());
        assert!(parse_peers(&json!({"Peer": {}})).is_empty());
        assert!(parse_peers(&json!(null)).is_empty());
    }
}
