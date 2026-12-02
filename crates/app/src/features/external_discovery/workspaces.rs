//! External workspaces are derived, never native workspaces or filesystem paths.
use std::collections::BTreeMap;

use super::{ExternalDiscovery, Session, Snapshot, State};

/// Remote paths are opaque: never canonicalize them on the desktop host.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct WorkspaceKey {
    pub source: String,
    pub cwd: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceSummary {
    pub key: WorkspaceKey,
    pub machine: String,
    pub sessions: usize,
    pub live: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionSummary {
    pub instance: String,
    pub title: String,
    pub working: bool,
    pub available: bool,
}

pub fn open_workspace_session(workspace: &WorkspaceKey, instance: &str, cx: &mut gpui_kit::App) {
    let key = super::attachment::Key { source: workspace.source.clone(), instance: instance.to_owned() };
    let Some(catalog) = cx.try_global::<ExternalDiscovery>() else { return; };
    let Some(snapshot) = catalog.sources.get(&workspace.source) else { return; };
    if snapshot.state != State::Ready || !snapshot.sessions.iter().any(|row|
        row.cwd == workspace.cwd && row.instance_id == instance && row.process_state == super::ProcessState::Running
    ) { return; }
    let automatic = if workspace.source == "local" { catalog.config.automatic_local } else {
        catalog.config.remotes.iter().any(|remote| remote.id == workspace.source && remote.cli.is_empty())
    };
    // Automatic sources are opened through the native workspace action.
    // This legacy fallback never creates an unowned transcript reader.
    if !automatic { super::attachment::attach(key, cx); }
}

pub(super) fn groups(snapshot: &Snapshot) -> BTreeMap<&str, Vec<&Session>> {
    let mut groups = BTreeMap::<&str, Vec<&Session>>::new();
    for row in &snapshot.sessions {
        groups.entry(&row.cwd).or_default().push(row);
    }
    groups
}

impl ExternalDiscovery {
    pub fn workspace_sessions(&self, key: &WorkspaceKey) -> Vec<SessionSummary> {
        let Some(snapshot) = self.sources.get(&key.source) else { return Vec::new(); };
        snapshot.sessions.iter().filter(|row| row.cwd == key.cwd).map(|row| {
            let available = snapshot.state == State::Ready && row.process_state == super::ProcessState::Running;
            SessionSummary {
                instance: row.instance_id.clone(),
                title: row.model.clone().unwrap_or_else(|| "Agent".into()),
                working: available && row.status == super::AgentStatus::Working,
                available,
            }
        }).collect()
    }

    pub fn workspaces(&self) -> Vec<WorkspaceSummary> {
        self.sources
            .iter()
            .flat_map(|(source, snapshot)| {
                groups(snapshot)
                    .into_iter()
                    .map(move |(cwd, sessions)| WorkspaceSummary {
                        key: WorkspaceKey {
                            source: source.clone(),
                            cwd: cwd.to_owned(),
                        },
                        machine: snapshot.label.clone(),
                        sessions: sessions.len(),
                        live: snapshot.state == State::Ready,
                    })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(id: &str, cwd: &str) -> Session {
        serde_json::from_value(serde_json::json!({
            "schemaVersion": 1, "protocolVersion": 1,
            "instanceId": id, "pid": 42, "sessionId": "persisted",
            "cwd": cwd, "model": null, "status": "idle", "processState": "running"
        }))
        .unwrap()
    }

    #[test]
    fn group_identity_includes_the_machine_and_exact_remote_path() {
        let mut catalog = ExternalDiscovery::default();
        let rows = vec![
            session("a", "/same"),
            session("b", "/same"),
            session("c", "/other"),
        ];
        for source in ["local", "remote"] {
            catalog.sources.insert(
                source.into(),
                Snapshot {
                    label: source.into(),
                    state: State::Ready,
                    sessions: rows.clone(),
                },
            );
        }
        let groups = catalog.workspaces();
        assert_eq!(groups.len(), 4);
        let same: Vec<_> = groups
            .iter()
            .filter(|group| group.key.cwd == "/same")
            .collect();
        assert_eq!(same.len(), 2);
        assert_ne!(same[0].key, same[1].key);
        assert!(same.iter().all(|group| group.sessions == 2 && group.live));
    }

    #[test]
    fn failure_keeps_group_stale_and_success_replaces_it() {
        let mut catalog = ExternalDiscovery::default();
        let mut snapshot = Snapshot::default();
        snapshot.finish(Ok(vec![session("a", "/old")]));
        snapshot.finish(Err("offline".into()));
        catalog.sources.insert("remote".into(), snapshot);
        let groups = catalog.workspaces();
        assert_eq!(groups.len(), 1);
        assert!(!groups[0].live);
        let snapshot = catalog.sources.get_mut("remote").unwrap();
        snapshot.finish(Ok(vec![session("a", "/new")]));
        let groups = catalog.workspaces();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].key.cwd, "/new");
        assert!(groups[0].live);
        catalog
            .sources
            .get_mut("remote")
            .unwrap()
            .finish(Ok(vec![]));
        assert!(catalog.workspaces().is_empty());
    }
}
