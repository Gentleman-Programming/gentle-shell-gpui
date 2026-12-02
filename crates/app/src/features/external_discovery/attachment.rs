//! Desktop-side attachment lifecycle. The helper owns only a client socket.
use std::{process::Stdio, time::Duration};

use gpui_kit::{App, BorrowAppContext as _};
use serde::Deserialize;
use smol::{
    Timer, future,
    io::{AsyncBufReadExt as _, AsyncReadExt as _, BufReader},
};

use super::{ExternalDiscovery, ProcessState, Source, State};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Key {
    pub source: String,
    pub instance: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Phase {
    Connecting,
    Attached,
    Failed(String),
}

pub(super) struct Entry {
    token: u64,
    pub phase: Phase,
    // Dropping the only sender signals detach, including on config changes.
    _stop: async_channel::Sender<()>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Hello {
    version: u32,
    #[serde(rename = "type")]
    kind: String,
    instance_id: String,
}

fn validate_hello(line: &str, id: &str) -> Result<(), String> {
    let hello: Hello = serde_json::from_str(line).map_err(|_| "Invalid attachment handshake")?;
    if hello.version != 1 || hello.kind != "attached" || hello.instance_id != id {
        return Err("Unexpected attachment identity or protocol".into());
    }
    Ok(())
}

async fn run(
    source: Source,
    id: String,
    stop: async_channel::Receiver<()>,
    events: &async_channel::Sender<Phase>,
) -> Result<(), String> {
    let command = future::race(
        async { source.command("attach", "remote-attach", Some(&id)).await.map(Some) },
        async { let _ = stop.recv().await; Ok(None) },
    ).await?;
    let Some(mut command) = command else { return Ok(()); };
    command.stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut child = command.spawn().map_err(|e| e.to_string())?;
    let stdin = child.stdin.take().ok_or("Missing attachment stdin")?;
    let stdout = child.stdout.take().ok_or("Missing attachment stdout")?;
    let mut reader = BufReader::new(stdout.take(8193));
    let timeout = Duration::from_secs(if source.remote.is_some() { 190 } else { 70 });
    let mut line = String::new();
    let handshake = future::race(
        async {
            let n = reader.read_line(&mut line).await.map_err(|e| e.to_string())?;
            if n == 0 || n > 8192 || !line.ends_with('\n') {
                return Err("Attachment helper closed or invalid response; rebuild the bridge helper".into());
            }
            validate_hello(&line, &id)
        },
        async {
            Timer::after(timeout).await;
            Err("Attachment handshake timed out".into())
        },
    );
    let stopped = future::race(
        async { handshake.await.map(|()| false) },
        async { let _ = stop.recv().await; Ok(true) },
    ).await?;
    if !stopped {
        let _ = events.send(Phase::Attached).await;
        let exited = future::race(
            async {
                let status = child.status().await.map_err(|e| e.to_string())?;
                Err::<(), String>(format!("Attachment disconnected: {status}"))
            },
            async { let _ = stop.recv().await; Ok(()) },
        ).await;
        exited?;
    }
    // EOF asks the helper to drop the client normally. The kill-on-drop
    // fallback never targets the agent PID.
    drop(stdin);
    let _ = future::race(
        async { let _ = child.status().await; },
        async { Timer::after(Duration::from_secs(2)).await; },
    ).await;
    Ok(())
}

impl ExternalDiscovery {
    pub(super) fn target(&self, key: &Key) -> Option<Source> {
        let snapshot = self.sources.get(&key.source)?;
        if snapshot.state != State::Ready
            || !snapshot.sessions.iter().any(|row| {
                row.instance_id == key.instance && row.process_state == ProcessState::Running
            })
        {
            return None;
        }
        let mut source = self.config.sources().ok()?.into_iter().find(|s| s.id() == key.source)?;
        if let Some(remote) = &source.remote {
            source.password = self.passwords.get(&remote.host).cloned();
        }
        Some(source)
    }

    /// A successful discovery is authoritative for that source only.
    pub(super) fn retain_discovered(&mut self, source: &str, rows: &[super::Session]) {
        self.attachments.retain(|key, _| {
            key.source != source || rows.iter().any(|row| row.instance_id == key.instance)
        });
        for (key, entry) in &mut self.chats {
            if key.source == source && !rows.iter().any(|row| {
                row.instance_id == key.instance && row.process_state == ProcessState::Running
            }) {
                entry.unavailable("External runtime is no longer running. Last known history is retained.");
            }
        }
    }

    fn accept_phase(&mut self, key: &Key, token: u64, phase: Phase) {
        if let Some(entry) = self.attachments.get_mut(key)
            && entry.token == token
        {
            entry.phase = phase;
        }
    }
}

/// Attach only to a currently discovered running instance; repeated clicks are
/// idempotent. Each attempt has an independent token across config changes.
pub(super) fn attach(key: Key, cx: &mut App) {
    let catalog = cx.global::<ExternalDiscovery>();
    if catalog.attachments.get(&key).is_some_and(|entry| {
        matches!(entry.phase, Phase::Connecting | Phase::Attached)
    }) {
        return;
    }
    let Some(source) = catalog.target(&key) else {
        return;
    };
    let (stop, stopped) = async_channel::bounded(1);
    let token = cx.update_global::<ExternalDiscovery, _>(|catalog, _| {
        catalog.attachment_token = catalog.attachment_token.checked_add(1).expect("attachment token exhausted");
        let token = catalog.attachment_token;
        catalog.attachments.insert(key.clone(), Entry {
            token,
            phase: Phase::Connecting,
            _stop: stop,
        });
        token
    });
    cx.spawn(async move |cx| {
        let (events, receiver) = async_channel::bounded(2);
        let id = key.instance.clone();
        let task = cx.background_executor().spawn(async move {
            if let Err(error) = run(source, id, stopped, &events).await {
                let _ = events.send(Phase::Failed(error)).await;
            }
        });
        while let Ok(phase) = receiver.recv().await {
            cx.update(|cx| {
                cx.update_global::<ExternalDiscovery, _>(|catalog, _| {
                    catalog.accept_phase(&key, token, phase);
                });
            });
        }
        task.await;
    }).detach();
}

pub(super) fn detach(key: &Key, cx: &mut App) {
    cx.update_global::<ExternalDiscovery, _>(|catalog, _| {
        catalog.attachments.remove(key);
    });
}

#[cfg(test)]
mod tests {
    use super::{Entry, Key, Phase, validate_hello};
    use crate::features::external_discovery::{
        ExternalDiscovery, ProcessState, Session, Snapshot, State,
        config::Config,
    };

    #[test]
    fn rejects_wrong_handshake_identity_or_version() {
        let good = r#"{"version":1,"type":"attached","instanceId":"one"}"#;
        assert!(validate_hello(good, "one").is_ok());
        assert!(validate_hello(good, "two").is_err());
        assert!(validate_hello(&good.replace(":1", ":2"), "one").is_err());
    }

    #[test]
    fn obsolete_attempt_cannot_update_replacement_or_detached_entry() {
        let mut catalog = ExternalDiscovery::default();
        let key = Key { source: "local".into(), instance: "one".into() };
        let (stop, stopped) = async_channel::bounded(1);
        catalog.attachments.insert(key.clone(), Entry {
            token: 2, phase: Phase::Connecting, _stop: stop,
        });
        catalog.accept_phase(&key, 1, Phase::Attached);
        assert_eq!(catalog.attachments[&key].phase, Phase::Connecting);
        catalog.accept_phase(&key, 2, Phase::Attached);
        assert_eq!(catalog.attachments[&key].phase, Phase::Attached);
        catalog.attachments.remove(&key);
        assert!(stopped.is_closed());
        catalog.accept_phase(&key, 2, Phase::Attached);
        assert!(catalog.attachments.is_empty());
    }
    fn row(id: &str, process_state: &str) -> Session {
        serde_json::from_value(serde_json::json!({
            "schemaVersion": 1, "protocolVersion": 1, "instanceId": id,
            "pid": 42, "sessionId": "session", "cwd": "/project", "model": null,
            "status": "idle", "processState": process_state
        }))
        .unwrap()
    }

    #[test]
    fn attachment_target_requires_ready_running_session_and_exact_source() {
        let root = std::env::current_dir().unwrap();
        let mut catalog = ExternalDiscovery {
            config: Config {
                enabled: true,
                bin: root.join("helper"),
                cli: root.join("cli.ts"),
                ..Config::default()
            },
            ..ExternalDiscovery::default()
        };
        let key = Key { source: "local".into(), instance: "one".into() };
        catalog.sources.insert("local".into(), Snapshot {
            label: "Local".into(),
            state: State::Ready,
            sessions: vec![row("one", "running")],
        });
        assert!(catalog.target(&key).is_some());
        assert!(catalog.target(&Key { source: "other".into(), ..key.clone() }).is_none());
        catalog.sources.get_mut("local").unwrap().state = State::Unavailable("offline".into());
        assert!(catalog.target(&key).is_none());
        let snapshot = catalog.sources.get_mut("local").unwrap();
        snapshot.state = State::Ready;
        snapshot.sessions[0].process_state = ProcessState::Suspended;
        assert!(catalog.target(&key).is_none());
    }

    #[test]
    fn successful_discovery_removes_only_missing_attachments_on_its_source() {
        let mut catalog = ExternalDiscovery::default();
        let mut receivers = Vec::new();
        for (source, instance) in [("local", "one"), ("local", "two"), ("remote", "one")] {
            let (stop, receiver) = async_channel::bounded(1);
            receivers.push(receiver);
            catalog.attachments.insert(
                Key { source: source.into(), instance: instance.into() },
                Entry { token: 1, phase: Phase::Attached, _stop: stop },
            );
        }
        catalog.retain_discovered("local", &[row("two", "running")]);
        assert!(receivers[0].is_closed());
        assert!(!receivers[1].is_closed());
        assert!(!receivers[2].is_closed());
        catalog.attachments.clear();
        assert!(receivers.iter().all(async_channel::Receiver::is_closed));
    }

}
