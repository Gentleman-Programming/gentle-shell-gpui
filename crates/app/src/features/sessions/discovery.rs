//! Finding session files on disk (per-cwd folders or a flat `sessionDir`) and
//! summarizing them in parallel, newest first.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use gentle_core::backend::Backend;
use gentle_core::sessions::{
    ProjectCwds, SessionSummary, file_session_id, session_dir_on_host, sort_newest_first,
};
use serde_json::Value;

use super::Scope;
use super::summary::cached_summary;

/// Where a backend's agents keep their sessions, as this computer reads
/// them: the agent home, and `settings.json`'s `sessionDir` when it sets one.
pub(crate) struct SessionStore {
    agent: PathBuf,
    session_dir: Option<PathBuf>,
}

impl SessionStore {
    /// The store in `agent`, a home `backend` runs agents with: its
    /// `sessionDir` reads as Pi there reads it ([`session_dir_on_host`]), a
    /// `~` asking `backend_home` for the backend user's home. Blocking.
    pub(crate) fn read(
        agent: PathBuf,
        backend: &Backend,
        backend_home: impl FnOnce() -> Option<String>,
    ) -> Self {
        let session_dir = std::fs::read_to_string(agent.join("settings.json"))
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .and_then(|value| {
                let dir = value.get("sessionDir")?.as_str()?.to_string();
                session_dir_on_host(&dir, backend, backend_home, dirs::home_dir().as_deref())
            });
        Self { agent, session_dir }
    }

    /// The store a folder on `backend` lists from: that backend's own agent
    /// home when the app reads another's ([`crate::features::backend::
    /// agent_home_for`], a WSL distro the app isn't pointed at), else
    /// `agent`, the homes the app reads. Blocking: it may ask the backend.
    pub(crate) fn for_backend(agent: &Path, backend: &Backend) -> Self {
        let agent = crate::features::backend::agent_home_for(backend)
            .unwrap_or_else(|| agent.to_path_buf());
        Self::read(agent, backend, || {
            crate::features::backend::remote_home(backend)
        })
    }

    #[cfg(test)]
    pub(crate) fn session_dir(&self) -> Option<&Path> {
        self.session_dir.as_deref()
    }
}

fn jsonl_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "jsonl") && p.is_file())
        .collect()
}

/// Session files to inspect for `scope`, plus whether headers must match
/// `project`.
fn candidate_files(
    store: &SessionStore,
    project: &ProjectCwds,
    scope: Scope,
) -> (Vec<PathBuf>, bool) {
    if let Some(custom) = &store.session_dir {
        return (jsonl_files(custom), scope == Scope::Project);
    }
    let root = store.agent.join("sessions");
    match scope {
        Scope::Project => {
            let files = project
                .dir_names()
                .iter()
                .flat_map(|name| jsonl_files(&root.join(name)))
                .collect();
            (files, false)
        }
        Scope::All => {
            let Ok(entries) = std::fs::read_dir(&root) else {
                return (Vec::new(), false);
            };
            let files = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .flat_map(|d| jsonl_files(&d))
                .collect();
            (files, false)
        }
    }
}

/// Sessions for `scope`, newest first, for the folder `cwd` as this computer
/// spells it: its agents' backend may spell it otherwise (a WSL distro reached
/// through `\\wsl.localhost`), and Pi records its sessions with that path.
/// Blocking: call off the UI thread.
/// The sessions are read from that backend's store ([`SessionStore::
/// for_backend`]), with `agent_home` (the homes the app reads) when it is
/// the backend's own.
pub(super) fn list_sessions(agent_home: &Path, cwd: &Path, scope: Scope) -> Vec<SessionSummary> {
    let backend = crate::features::backend::for_tab(cwd);
    let project = ProjectCwds::new(cwd, &backend);
    let store = SessionStore::for_backend(agent_home, &backend);
    list_project_sessions(&store, &project, scope)
}

/// [`list_sessions`] for a folder whose backend spelling is known: a session
/// recorded with that spelling reads back as this computer's folder, the one
/// tabs open in (and resume from, `--session` converting it again).
pub(super) fn list_project_sessions(
    store: &SessionStore,
    project: &ProjectCwds,
    scope: Scope,
) -> Vec<SessionSummary> {
    let (files, filter_cwd) = candidate_files(store, project, scope);
    let mut sessions: Vec<SessionSummary> = read_summaries(&files)
        .into_iter()
        .filter(|s| !filter_cwd || project.holds(&s.cwd))
        .map(|mut s| {
            s.cwd = project.on_host(s.cwd);
            s
        })
        .collect();
    sort_newest_first(&mut sessions);
    sessions
}

/// The session file with Pi's session `id`, from every project, so a session
/// Gentle Shell listed for another project can open in a new tab rooted at
/// its folder (the listing carries ids, not paths). The file name names the
/// id; headers are read only when no name does. Blocking: call off the UI
/// thread.
pub(super) fn find_session(agent_home: &Path, id: &str) -> Option<SessionSummary> {
    // As before: the homes the app reads, `sessionDir` as this computer reads it.
    let store = SessionStore::read(agent_home.to_path_buf(), &Backend::Local, || None);
    let everywhere = ProjectCwds::new(Path::new(""), &Backend::Local);
    let (files, _) = candidate_files(&store, &everywhere, Scope::All);
    let named: Vec<PathBuf> = files
        .iter()
        .filter(|f| file_session_id(f) == Some(id))
        .cloned()
        .collect();
    let found = |files: &[PathBuf]| read_summaries(files).into_iter().find(|s| s.id == id);
    found(&named).or_else(|| found(&files))
}

/// Parse `files` on a few threads; unreadable or non-session files are dropped.
fn read_summaries(files: &[PathBuf]) -> Vec<SessionSummary> {
    let workers = std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .min(8)
        .min(files.len());
    if workers <= 1 {
        return files.iter().filter_map(|f| cached_summary(f)).collect();
    }
    let next = AtomicUsize::new(0);
    let out = Mutex::new(Vec::with_capacity(files.len()));
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(file) = files.get(i) else { break };
                    if let Some(summary) = cached_summary(file) {
                        out.lock().unwrap_or_else(|e| e.into_inner()).push(summary);
                    }
                }
            });
        }
    });
    out.into_inner().unwrap_or_else(|e| e.into_inner())
}
