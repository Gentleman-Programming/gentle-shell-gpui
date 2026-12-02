//! External workspaces are derived, never native workspaces or filesystem paths.
use std::collections::BTreeMap;

use super::{ExternalDiscovery, Session, Snapshot, State};

/// Remote paths are opaque: never canonicalize them on the desktop host.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct WorkspaceKey {
    pub source: String,
    pub cwd: String,
}

impl WorkspaceKey {
    /// Only the local discovery source can name a desktop filesystem path.
    /// Never interpret an SSH machine's cwd as a path on this computer.
    pub(crate) fn local_project_path(&self) -> Option<std::path::PathBuf> {
        if self.source != "local" || self.cwd.chars().any(char::is_control) {
            return None;
        }
        let path = std::path::PathBuf::from(&self.cwd);
        path.is_absolute().then_some(path)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceSummary {
    pub key: WorkspaceKey,
    pub machine: String,
    pub sessions: usize,
    pub live: bool,
}

pub(super) fn groups(snapshot: &Snapshot) -> BTreeMap<&str, Vec<&Session>> {
    let mut groups = BTreeMap::<&str, Vec<&Session>>::new();
    for row in &snapshot.sessions {
        groups.entry(&row.cwd).or_default().push(row);
    }
    groups
}

impl ExternalDiscovery {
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
    fn only_the_local_source_can_resolve_a_desktop_path() {
        let path = std::env::temp_dir();
        let cwd = path.to_string_lossy().into_owned();
        assert_eq!(WorkspaceKey { source: "local".into(), cwd: cwd.clone() }.local_project_path(), Some(path));
        assert!(WorkspaceKey { source: "remote".into(), cwd }.local_project_path().is_none());
        assert!(WorkspaceKey { source: "local".into(), cwd: "relative/project".into() }.local_project_path().is_none());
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
