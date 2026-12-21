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
    /// A `sessionDir` is set but couldn't be placed (`~` while the owner's
    /// home didn't answer, a relative path in a WSL distro): where the sessions are is unknown, so none are
    /// listed, never the default store's in their place.
    unresolved: bool,
    /// The backend this home belongs to: its sessions' folders read back
    /// as this computer reaches them ([`Backend::host_path`]).
    owner: Backend,
}

impl SessionStore {
    /// The store in `agent`, a home `owner` runs agents with: its
    /// `sessionDir` reads as Pi there reads it ([`session_dir_on_host`]), a
    /// `~` asking `owner_home` for that backend user's home. Blocking.
    pub(crate) fn read(
        agent: PathBuf,
        owner: &Backend,
        owner_home: impl FnOnce() -> Option<String>,
    ) -> Self {
        let set = std::fs::read_to_string(agent.join("settings.json"))
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .and_then(|value| Some(value.get("sessionDir")?.as_str()?.to_string()))
            .filter(|dir| !dir.trim().is_empty());
        let session_dir = set.as_deref().and_then(|dir| {
            session_dir_on_host(dir, owner, owner_home, dirs::home_dir().as_deref())
        });
        Self {
            agent,
            unresolved: set.is_some() && session_dir.is_none(),
            session_dir,
            owner: owner.clone(),
        }
    }

    /// The store a folder on `backend` lists from, read by the backend its
    /// home belongs to ([`crate::features::backend::listing_home`]): that
    /// distro's own home when found, else `app` (the home the app reads and
    /// its owner, one [`crate::features::backend::app_agent_home`] snapshot)
    /// as that owner reads it. Blocking: it may ask the backend.
    pub(crate) fn for_backend(app: &(PathBuf, Backend), backend: &Backend) -> Self {
        let (agent, owner) = crate::features::backend::listing_home(backend, app);
        Self::read(agent, &owner, || {
            crate::features::backend::remote_home(&owner)
        })
    }

    /// The store in `app`'s home, the one the app reads, read by `app`'s
    /// owner, the backend it belongs to. Blocking.
    fn app(app: &(PathBuf, Backend)) -> Self {
        let (agent, owner) = app;
        Self::read(agent.clone(), owner, || {
            crate::features::backend::remote_home(owner)
        })
    }

    /// Every session file this store keeps, in every project. Blocking.
    pub(super) fn files(&self) -> Vec<PathBuf> {
        let everywhere = ProjectCwds::new(Path::new(""), &Backend::Local);
        candidate_files(self, &everywhere, Scope::All).0
    }

    /// The agent home this store is in and the backend it belongs to: where a
    /// Gentle Shell running one of its sessions publishes its snapshot, and
    /// whose processes its pids are.
    pub(crate) fn home(&self) -> (PathBuf, Backend) {
        (self.agent.clone(), self.owner.clone())
    }

    fn same_place(&self, other: &Self) -> bool {
        self.agent == other.agent
            && self.session_dir == other.session_dir
            && self.unresolved == other.unresolved
    }

    #[cfg(test)]
    pub(crate) fn session_dir(&self) -> Option<&Path> {
        self.session_dir.as_deref()
    }
}

/// `cwd`, recorded by a session in a store `owner` keeps, as this computer
/// reaches it: a WSL distro records its Linux path.
fn on_host(owner: &Backend, cwd: PathBuf) -> PathBuf {
    PathBuf::from(owner.host_path(&cwd.to_string_lossy()))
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
    if store.unresolved {
        return (Vec::new(), false);
    }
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
/// for_backend`]), with `app_home` (the home the app reads and its owner)
/// when it is the backend's own; with that store's home
/// ([`SessionStore::home`]).
pub(super) fn list_sessions(
    app_home: &(PathBuf, Backend),
    cwd: &Path,
    scope: Scope,
) -> (Vec<SessionSummary>, (PathBuf, Backend)) {
    let backend = crate::features::backend::for_tab(cwd);
    let project = ProjectCwds::new(cwd, &backend);
    let store = SessionStore::for_backend(app_home, &backend);
    (list_project_sessions(&store, &project, scope), store.home())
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
            s.cwd = on_host(&store.owner, project.on_host(s.cwd));
            s
        })
        .collect();
    sort_newest_first(&mut sessions);
    sessions
}

/// The session file with Pi's session `id`, from every project, so a session
/// Gentle Shell listed for another project can open in a new tab rooted at
/// its folder (the listing carries ids, not paths). Looked for in the store
/// `cwd`'s listing reads ([`SessionStore::for_backend`]: a WSL folder's
/// distro may keep its own), then in the homes the app reads; with the
/// home of the store it was found in ([`SessionStore::home`]). Blocking:
/// call off the UI thread.
pub(super) fn find_session(
    app_home: &(PathBuf, Backend),
    cwd: &Path,
    id: &str,
) -> Option<(SessionSummary, (PathBuf, Backend))> {
    let folder = SessionStore::for_backend(app_home, &crate::features::backend::for_tab(cwd));
    let app = SessionStore::app(app_home);
    let stores: Vec<SessionStore> = if folder.same_place(&app) {
        vec![folder]
    } else {
        vec![folder, app]
    };
    find_session_in(&stores, id).map(|(session, store)| (session, store.home()))
}

/// [`find_session`] in `stores`, in order, each store whole before the
/// next: first by file name (which names the id), then by header, so the
/// first store's copy of a session wins over a later store's (the folder's
/// own store, which Gentle Shell listed the row from, over the app's) even
/// when only a later one names it. A store is listed only when the ones
/// before it don't hold the id; with the home of the store it is found in.
pub(super) fn find_session_in<'a>(
    stores: &'a [SessionStore],
    id: &str,
) -> Option<(SessionSummary, &'a SessionStore)> {
    find_session_in_listed(stores, id, SessionStore::files)
}

/// [`find_session_in`], each store's session files listed by `list`.
pub(super) fn find_session_in_listed<'a>(
    stores: &'a [SessionStore],
    id: &str,
    mut list: impl FnMut(&SessionStore) -> Vec<PathBuf>,
) -> Option<(SessionSummary, &'a SessionStore)> {
    let found_in = |store: &'a SessionStore, files: &[PathBuf]| {
        read_summaries(files)
            .into_iter()
            .find(|s| s.id == id)
            .map(|mut s| {
                s.cwd = on_host(&store.owner, s.cwd);
                (s, store)
            })
    };
    stores.iter().find_map(|store| {
        let files = list(store);
        let (named, others): (Vec<PathBuf>, Vec<PathBuf>) = files
            .into_iter()
            .partition(|f| file_session_id(f) == Some(id));
        found_in(store, &named).or_else(|| found_in(store, &others))
    })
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
