//! UI-independent discovery state for the desktop workspace picker.
//! Never starts an agent or connects to a session.
use std::collections::BTreeMap;

use crate::{ProcessState, Session};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct RuntimeKey {
    /// Stable caller-assigned source ID, not a display name or a path.
    pub source: String,
    pub instance_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct WorkspaceKey {
    pub source: String,
    /// Host-native path; do not normalize remote paths on the client.
    pub cwd: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiscoveryState {
    Loading,
    Ready,
    Unavailable(String),
}

#[derive(Clone, Debug)]
pub struct SourceSnapshot {
    pub state: DiscoveryState,
    pub sessions: Vec<Session>,
    generation: u64,
}

#[derive(Debug)]
pub struct RefreshToken {
    source: String,
    generation: u64,
}

/// Keep the last successful result visible on a failed refresh, but do not
/// allow attaching to stale rows. Only the current request can change a source.
#[derive(Default, Debug)]
pub struct DiscoveryCatalog {
    sources: BTreeMap<String, SourceSnapshot>,
    generation: u64,
}

impl DiscoveryCatalog {
    pub fn begin_refresh(&mut self, source: impl Into<String>) -> RefreshToken {
        let source = source.into();
        self.generation = self
            .generation
            .checked_add(1)
            .expect("discovery generation exhausted");
        let generation = self.generation;
        let snapshot = self
            .sources
            .entry(source.clone())
            .or_insert_with(|| SourceSnapshot {
                state: DiscoveryState::Loading,
                sessions: Vec::new(),
                generation,
            });
        snapshot.state = DiscoveryState::Loading;
        snapshot.generation = generation;
        RefreshToken { source, generation }
    }

    /// Apply the result of Bridge::list. Returns false for superseded requests.
    pub fn complete_refresh(
        &mut self,
        token: RefreshToken,
        result: crate::Result<Vec<Session>>,
    ) -> bool {
        let Some(snapshot) = self.sources.get_mut(&token.source) else {
            return false;
        };
        if snapshot.generation != token.generation {
            return false;
        }
        match result {
            Ok(sessions) => {
                snapshot.sessions = sessions;
                snapshot.state = DiscoveryState::Ready;
            }
            Err(error) => {
                snapshot.state = DiscoveryState::Unavailable(error.to_string());
            }
        }
        true
    }

    pub fn remove_source(&mut self, source: &str) {
        self.sources.remove(source);
    }

    pub fn sources(&self) -> &BTreeMap<String, SourceSnapshot> {
        &self.sources
    }

    /// Group sessions by source and host-native working directory.
    /// A source may still have stale rows when unavailable.
    pub fn workspaces(&self) -> BTreeMap<WorkspaceKey, Vec<&Session>> {
        let mut groups: BTreeMap<WorkspaceKey, Vec<&Session>> = BTreeMap::new();
        for (source, snapshot) in &self.sources {
            for session in &snapshot.sessions {
                groups
                    .entry(WorkspaceKey {
                        source: source.clone(),
                        cwd: session.cwd.clone(),
                    })
                    .or_default()
                    .push(session);
            }
        }
        for sessions in groups.values_mut() {
            sessions.sort_by(|a, b| a.instance_id.cmp(&b.instance_id));
        }
        groups
    }

    /// Discovery is not an authorization or liveness guarantee. The caller
    /// still has to perform Bridge::connect and verify its handshake.
    pub fn attachable(&self, key: &RuntimeKey) -> Option<&Session> {
        let snapshot = self.sources.get(&key.source)?;
        if snapshot.state != DiscoveryState::Ready {
            return None;
        }
        snapshot.sessions.iter().find(|session| {
            session.process_state == ProcessState::Running
                && session.instance_id.eq_ignore_ascii_case(&key.instance_id)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Error, Status, Transport};

    const A: &str = "00000000-0000-4000-8000-000000000001";
    const B: &str = "00000000-0000-4000-8000-000000000002";

    fn session(id: &str, cwd: &str) -> Session {
        Session {
            schema_version: 1,
            protocol_version: 1,
            instance_id: id.into(),
            pid: 1,
            process_identity: "test".into(),
            session_id: "persisted-session".into(),
            cwd: cwd.into(),
            model: None,
            status: Status::Idle,
            started_at: "2026-12-01T00:00:00Z".into(),
            updated_at: "2026-12-01T00:00:00Z".into(),
            transport: Some(Transport::Unix),
            process_state: ProcessState::Running,
        }
    }

    fn key(source: &str, id: &str) -> RuntimeKey {
        RuntimeKey {
            source: source.into(),
            instance_id: id.into(),
        }
    }

    #[test]
    fn groups_by_source_and_path_without_merging_runtime_instances() {
        let mut catalog = DiscoveryCatalog::default();
        let local = catalog.begin_refresh("local");
        assert!(
            catalog.complete_refresh(local, Ok(vec![session(A, "/repo"), session(B, "/repo")]))
        );
        let remote = catalog.begin_refresh("ssh");
        assert!(catalog.complete_refresh(remote, Ok(vec![session(A, "/repo")])));
        let groups = catalog.workspaces();
        assert_eq!(groups.len(), 2);
        assert_eq!(groups.values().map(Vec::len).sum::<usize>(), 3);
        assert!(catalog.attachable(&key("ssh", A)).is_some());
    }

    #[test]
    fn refresh_failure_preserves_rows_but_disables_attach() {
        let mut catalog = DiscoveryCatalog::default();
        let first = catalog.begin_refresh("local");
        catalog.complete_refresh(first, Ok(vec![session(A, "/repo")]));
        let next = catalog.begin_refresh("local");
        assert!(catalog.attachable(&key("local", A)).is_none());
        catalog.complete_refresh(next, Err(Error::Timeout));
        assert_eq!(catalog.workspaces().len(), 1);
        assert!(catalog.attachable(&key("local", A)).is_none());
        let retry = catalog.begin_refresh("local");
        catalog.complete_refresh(retry, Ok(vec![]));
        assert!(catalog.workspaces().is_empty());
        assert_eq!(catalog.sources()["local"].state, DiscoveryState::Ready);
    }

    #[test]
    fn late_results_cannot_overwrite_newer_or_readded_sources() {
        let mut catalog = DiscoveryCatalog::default();
        let old = catalog.begin_refresh("local");
        let new = catalog.begin_refresh("local");
        catalog.complete_refresh(new, Ok(vec![session(B, "/new")]));
        assert!(!catalog.complete_refresh(old, Ok(vec![session(A, "/old")])));
        let pending = catalog.begin_refresh("local");
        catalog.remove_source("local");
        let replacement = catalog.begin_refresh("local");
        assert!(!catalog.complete_refresh(pending, Ok(vec![session(A, "/old")])));
        catalog.complete_refresh(replacement, Ok(vec![session(B, "/new")]));
        assert!(catalog.attachable(&key("local", B)).is_some());
        assert!(catalog.attachable(&key("local", A)).is_none());
    }

    #[test]
    fn suspended_runtime_cannot_be_attached() {
        let mut catalog = DiscoveryCatalog::default();
        let mut suspended = session(A, "/repo");
        suspended.process_state = ProcessState::Suspended;
        let token = catalog.begin_refresh("local");
        catalog.complete_refresh(token, Ok(vec![suspended]));
        assert_eq!(catalog.workspaces().len(), 1);
        assert!(catalog.attachable(&key("local", A)).is_none());
    }
}
