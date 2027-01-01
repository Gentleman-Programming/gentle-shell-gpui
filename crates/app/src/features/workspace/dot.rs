//! The palette and sidebar share one local editor. The native workspace snapshot
//! resumes it; the bookmark is only a check, never a path to launch.
use super::{PaneId, PaneKind, PaneTree, Tab, TabState, Workspace};
use crate::shared::themes;
use gentle_core::backend::Backend;
use gpui_kit::{App, Context, Window};
use pi_rpc::remote::relay::SessionInfo;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

type Fingerprint = [u8; 32];

pub(super) struct Binding {
    root: PathBuf,
    pane: PaneId,
    conversation: u64,
    saved: Option<Fingerprint>,
}

/// Either side can miss a file nothing was written to: the server doesn't
/// announce the first one it learns of, and a restored tab drops its own.
/// That only contradicts a conversation already written.
fn matches_session(info: &SessionInfo, root: &Path, file: Option<&Path>) -> bool {
    let listed = info.session_file.as_deref().map(Path::new);
    let unsent = match (listed, file) {
        (Some(only), None) | (None, Some(only)) => !only.exists(),
        _ => false,
    };
    !info.closed
        && info.agent.is_none()
        && info.cwd.as_deref().map(Path::new) == Some(root)
        && (listed == file || unsent)
}

// Local tabs can attach by server ID instead of resuming from the file.
// Never let a stale ID override an otherwise valid file bookmark.
fn verified_server(served: Option<&str>, root: &Path, file: Option<&Path>, cx: &App) -> bool {
    let Some(id) = served else { return true };
    crate::features::remote::this_computer(cx)
        .filter(|m| m.saved.is_this_machine() && m.sessions_known())
        .and_then(|m| m.sessions.iter().find(|s| s.id == id))
        .is_some_and(|info| matches_session(info, root, file))
}

fn fingerprint(root: &Path, file: &Path, live_id: Option<&str>) -> Option<Fingerprint> {
    use std::io::{BufRead, BufReader, Read};
    if !file.is_absolute() || !file.is_file() {
        return None;
    }
    let mut line = String::new();
    BufReader::new(std::fs::File::open(file).ok()?)
        .take(16385)
        .read_line(&mut line)
        .ok()?;
    if line.len() > 16384 {
        return None;
    }
    let header: serde_json::Value = serde_json::from_str(&line).ok()?;
    let id = header["id"].as_str()?;
    if id.trim().is_empty()
        || live_id.is_some_and(|live| live != id)
        || header["type"] != "session"
        || Path::new(header["cwd"].as_str()?) != root
    {
        return None;
    }
    let mut digest = Sha256::new();
    digest.update(b"local\0");
    digest.update(root.as_os_str().as_encoded_bytes());
    digest.update([0]);
    digest.update(file.as_os_str().as_encoded_bytes());
    digest.update([0]);
    digest.update(id.as_bytes());
    Some(digest.finalize().into())
}

pub(super) fn root_in(data: &Path) -> Option<PathBuf> {
    if !data.is_absolute() {
        return None;
    }
    // Never resolve a redirected dot-workspace as the expected location.
    Some(dunce::canonicalize(data).ok()?.join("dot-workspace"))
}

fn bookmark(root: &Path) -> PathBuf {
    root.with_file_name("dot-assistant.json")
}

fn read(root: &Path) -> Option<Option<Fingerprint>> {
    let path = bookmark(root);
    if !path.try_exists().ok()? {
        return Some(None);
    }
    serde_json::from_value(themes::read_key(&path, "fingerprint")?)
        .ok()
        .map(Some)
}

impl Workspace {
    fn dot_identity(
        &self,
        root: &Path,
        pane: PaneId,
        cx: &App,
    ) -> Option<(u64, Option<Fingerprint>)> {
        let (index, _) = self.pane_location(pane)?;
        let item = self.panes.get(&pane)?;
        let view = item.session.as_ref()?.read(cx);
        if self.spaces[index].root != root
            || item.item.kind != PaneKind::Agent
            || view.cwd() != root
            || view.is_remote()
            || view.agent().is_some()
            || view.credential_backend() != Backend::Local
        {
            return None;
        }
        let file = view
            .session_file()
            .or_else(|| view.launching_session().cloned());
        if !verified_server(view.served(), root, file.as_deref(), cx) {
            return None;
        }
        // A new agent can report a path before writing its first message.
        // Only a live binding can match without a file fingerprint.
        let key = match file {
            Some(path) if path.try_exists().ok()? => Some(fingerprint(root, &path, view.pi_id())?),
            _ => None,
        };
        Some((view.conversation(), key))
    }

    // While a resume is starting, session_file() no longer includes its pending
    // path. Keep that path only for the verified, bookmarked conversation.
    pub(super) fn dot_resume_snapshot(&self, cx: &App) -> Option<(PaneId, PathBuf)> {
        let bound = self.dot.as_ref()?;
        let key = bound.saved?;
        let view = self.panes.get(&bound.pane)?.session.as_ref()?.read(cx);
        let file = view.launching_session()?;
        if view.session_file().is_some()
            || read(&bound.root)? != Some(key)
            || self.dot_identity(&bound.root, bound.pane, cx)? != (bound.conversation, Some(key))
        {
            return None;
        }
        Some((bound.pane, file.clone()))
    }

    pub(super) fn save_dot_identity(&mut self, cx: &App) -> std::io::Result<()> {
        let Some(binding) = self.dot.as_ref().filter(|b| b.saved.is_none()) else {
            return Ok(());
        };
        let Some((conversation, Some(key))) = self.dot_identity(&binding.root, binding.pane, cx)
        else {
            return Ok(());
        };
        if conversation == binding.conversation && read(&binding.root) == Some(None) {
            let path = bookmark(&binding.root);
            themes::write_key(&path, "fingerprint", serde_json::json!(key))?;
            self.dot.as_mut().unwrap().saved = Some(key);
        }
        Ok(())
    }

    pub(super) fn open_dot_in(
        &mut self,
        data: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<()> {
        let root = root_in(data)?;
        // The app directory may not have existed when the navigator was built.
        self.tab_list.dot_root = Some(root.clone());
        if crate::features::backend::for_tab(&root) != Backend::Local {
            return None;
        }
        let expected = read(&root)?;
        let mut matching = self
            .spaces
            .iter()
            .enumerate()
            .filter(|(_, s)| s.root == root);
        let existing = matching.next().map(|(index, _)| index);
        if matching.next().is_some() {
            return None;
        }
        if (existing.is_some() || expected.is_some() || self.dot.is_some())
            && (!root.is_dir() || dunce::canonicalize(&root).ok()? != root)
        {
            return None;
        }
        // Its tab was closed: find the conversation again.
        if (self.dot.as_ref()).is_some_and(|bound| self.pane_location(bound.pane).is_none()) {
            self.dot = None;
        }
        if let Some(bound) = &self.dot {
            let (id, actual) = self.dot_identity(&root, bound.pane, cx)?;
            if bound.root != root
                || bound.conversation != id
                || bound.saved != expected
                || expected.is_some() && actual != expected
            {
                return None;
            }
            self.reveal_pane(bound.pane, window, cx);
            return Some(());
        }
        let pane = match (existing, expected) {
            (None, None) => {
                std::fs::create_dir_all(&root).ok()?;
                if dunce::canonicalize(&root).ok()? != root {
                    return None;
                }
                let index = self.add_workspace(Some("Gentle Dot".into()), root.clone(), cx);
                self.new_dot_tab(index, window, cx)?
            }
            (Some(index), None) => match self.unmarked_dot_tab(index, &root, cx)? {
                Some(tab) => self.built_dot_tab(index, tab, window, cx)?,
                None => self.new_dot_tab(index, window, cx)?,
            },
            (existing, Some(key)) => {
                // Never pick the active or newest tab. Require a unique match
                // before building a dormant tab or changing the selection.
                let tabs = existing.map(|index| self.spaces[index].tabs.as_slice());
                let tabs = tabs.unwrap_or_default();
                let mut matching = (0..tabs.len())
                    .filter(|&tab| self.dot_tab_key(&tabs[tab], &root, cx) == Some(Some(key)));
                let tab = matching.next();
                if matching.next().is_some() {
                    return None;
                }
                match existing.zip(tab) {
                    Some((index, tab)) => self.built_dot_tab(index, tab, window, cx)?,
                    None => self.resume_dot(existing, &root, key, window, cx)?,
                }
            }
        };
        let (conversation, actual) = self.dot_identity(&root, pane, cx)?;
        if expected.is_some() && actual != expected {
            return None;
        }
        self.reveal_pane(pane, window, cx);
        self.dot = Some(Binding {
            root,
            pane,
            conversation,
            saved: expected,
        });
        self.schedule_save(cx);
        Some(())
    }

    /// What `tab` is as Dot's: `None` when it can't be Dot's or its server
    /// doesn't confirm it, `Some(None)` for an agent with nothing sent.
    fn dot_tab_key(&self, tab: &Tab, root: &Path, cx: &App) -> Option<Option<Fingerprint>> {
        match &tab.state {
            TabState::Unbuilt(saved) => {
                let PaneTree::Leaf(pane) = &saved.layout else {
                    return None;
                };
                let file = pane.session.as_deref();
                if pane.kind != PaneKind::Agent
                    || pane.agent.is_some()
                    || pane.cwd != root
                    || !verified_server(pane.served.as_deref(), root, file, cx)
                {
                    return None;
                }
                match file.filter(|file| file.exists()) {
                    Some(file) => fingerprint(root, file, None).map(Some),
                    None => Some(None),
                }
            }
            TabState::Built {
                tree: PaneTree::Leaf(pane),
                ..
            } => self.dot_identity(root, *pane, cx).map(|(_, key)| key),
            TabState::Built { .. } => None,
        }
    }

    /// Without a bookmark, Dot's reserved workspace still says which tab is
    /// its own: the only one with a saved conversation, else the first with
    /// nothing sent. `Some(None)` when a new tab leaves nothing behind, and
    /// `None` when a conversation is there but not certain.
    fn unmarked_dot_tab(&self, index: usize, root: &Path, cx: &App) -> Option<Option<usize>> {
        let tabs = &self.spaces[index].tabs;
        let talks = |tab: &Tab| match &tab.state {
            TabState::Unbuilt(saved) => (saved.layout.leaves().iter())
                .any(|pane| pane.session.as_ref().is_some_and(|file| file.exists())),
            TabState::Built { .. } => tab.leaves().iter().any(|id| {
                let pane = self.panes.get(id);
                pane.and_then(|pane| pane.session.as_ref())
                    .is_some_and(|session| {
                        let view = session.read(cx);
                        let file = view.session_file();
                        file.or_else(|| view.launching_session().cloned())
                            .is_some_and(|file| file.exists())
                    })
            }),
        };
        let mut talking = (0..tabs.len()).filter(|&tab| talks(&tabs[tab]));
        match (talking.next(), talking.next()) {
            (Some(tab), None) => self.dot_tab_key(&tabs[tab], root, cx).map(|_| Some(tab)),
            (None, _) => {
                Some((0..tabs.len()).find(|&t| self.dot_tab_key(&tabs[t], root, cx).is_some()))
            }
            _ => None,
        }
    }

    fn built_dot_tab(
        &mut self,
        index: usize,
        tab: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<PaneId> {
        self.ensure_tab_built(index, tab, window, cx);
        self.spaces[index].tabs.get(tab)?.focused()
    }

    fn new_dot_tab(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<PaneId> {
        self.open_workspace_tab(index, PaneKind::Agent, window, cx);
        self.spaces[index].tabs.last()?.focused()
    }

    /// The bookmarked conversation in a new tab, after its own was closed.
    /// Only the saved session with that fingerprint will do.
    fn resume_dot(
        &mut self,
        existing: Option<usize>,
        root: &Path,
        key: Fingerprint,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<PaneId> {
        // A tab has it, but its server hasn't confirmed it: never open it twice.
        let open = self.open_conversations(cx);
        if (open.iter()).any(|tab| fingerprint(root, &tab.file, None) == Some(key)) {
            return None;
        }
        let agent = pi_rpc::resolve_homes().agent;
        let (sessions, _) = crate::features::sessions::project_sessions(&agent, root);
        let session = sessions.into_iter().find(|session| {
            session.agent.is_none() && fingerprint(root, &session.path, None) == Some(key)
        })?;
        let index = existing
            .unwrap_or_else(|| self.add_workspace(Some("Gentle Dot".into()), root.into(), cx));
        self.open_continued_session(index, session, window, cx);
        self.spaces[index].tabs.last()?.focused()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pi_rpc::remote::relay::Agent;

    #[test]
    fn only_the_listed_dot_conversation_can_be_reattached() {
        let root = Path::new(r"C:\data\dot-workspace");
        let file = Path::new(r"C:\sessions\one.jsonl");
        let mut listed = SessionInfo::named("local", "Dot");
        listed.cwd = Some(root.display().to_string());
        listed.session_file = Some(file.display().to_string());
        assert!(matches_session(&listed, root, Some(file)));
        assert!(!matches_session(
            &listed,
            root,
            Some(Path::new(r"C:\sessions\other.jsonl"))
        ));
        // Not announced yet: fine until the conversation is written.
        listed.session_file = None;
        assert!(matches_session(&listed, root, Some(file)));
        let scratch = crate::TestDir::new();
        let written = scratch.0.join("written.jsonl");
        std::fs::write(&written, "{}").unwrap();
        assert!(!matches_session(&listed, root, Some(&written)));
        // The same the other way around: a restored tab without its file.
        listed.session_file = Some(file.display().to_string());
        assert!(matches_session(&listed, root, None));
        listed.session_file = Some(written.display().to_string());
        assert!(!matches_session(&listed, root, None));
        listed.session_file = Some(file.display().to_string());
        listed.agent = Some(Agent::Claude);
        assert!(!matches_session(&listed, root, Some(file)));
        listed.agent = None;
        listed.cwd = Some(r"C:\project".into());
        assert!(!matches_session(&listed, root, Some(file)));
    }

    /// This machine's server, listing one session. The relay fixture needs a
    /// connection, but no server process: keep what it returns alive.
    fn serve(listed: SessionInfo, cx: &mut App) -> std::net::TcpStream {
        use crate::features::remote;
        use pi_rpc::remote::{Connection, Stream, plain};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let client = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (peer, _) = listener.accept().unwrap();
        let connection = Connection::plain(Stream::Tcp(client), "relay".into()).unwrap();
        remote::load(None, None, false, cx);
        remote::serve_machine(
            remote::SavedMachine::this_machine(),
            connection,
            &plain::hello(),
            vec![listed],
            cx,
        );
        peer
    }

    #[gpui::test]
    fn dot_only_resumes_the_verified_saved_session(cx: &mut gpui_kit::TestAppContext) {
        use super::super::{SavedPane, SavedTab, tab_panel::tests::with_workspace};
        let scratch = crate::TestDir::new();
        let data = dunce::canonicalize(&scratch.0).unwrap();
        let root = data.join("dot-workspace");
        std::fs::create_dir(&root).unwrap();
        let file = data.join("conversation.jsonl");
        let header = serde_json::json!({"type":"session", "id":"one", "cwd":root});
        std::fs::write(&file, format!("{header}\n")).unwrap();
        let key = fingerprint(&root, &file, None).unwrap();
        themes::write_key(&bookmark(&root), "fingerprint", serde_json::json!(key)).unwrap();
        with_workspace(cx, Vec::new(), 0, move |ws, window, cx| {
            let other = ws.workspace_at(data.clone(), cx);
            ws.open_workspace_tab(other, PaneKind::Agent, window, cx);
            let before = ws.focused_pane().unwrap();
            let index = ws.add_workspace(None, root.clone(), cx);
            ws.spaces[index].tabs.push(Tab {
                id: 9001,
                pinned: false,
                state: TabState::Unbuilt(SavedTab {
                    stamps: Default::default(),
                    pinned: false,
                    focused: 0,
                    layout: PaneTree::Leaf(SavedPane {
                        kind: PaneKind::Agent,
                        cwd: root.clone(),
                        path: None,
                        session: Some(file.clone()),
                        title: None,
                        served: Some("local-dot".into()),
                        agent: None,
                    }),
                }),
            });
            assert!(ws.open_dot_in(&data, window, cx).is_none());
            assert_eq!(ws.focused_pane(), Some(before));
            assert!(!ws.spaces[index].tabs[0].is_built());
            let mut listed = SessionInfo::named("local-dot", "Dot");
            listed.cwd = Some(root.display().to_string());
            listed.session_file = Some(file.display().to_string());
            let _peer = serve(listed, cx);
            // A tab saved for another agent is never Dot, whatever file it names.
            let run_by = |ws: &mut Workspace, agent| {
                let TabState::Unbuilt(saved) = &mut ws.spaces[index].tabs[0].state else {
                    panic!("the tab was built");
                };
                let PaneTree::Leaf(pane) = &mut saved.layout else {
                    panic!("the tab was split");
                };
                pane.agent = agent;
            };
            run_by(ws, Some(Agent::Claude));
            assert!(ws.open_dot_in(&data, window, cx).is_none());
            assert_eq!(ws.focused_pane(), Some(before));
            run_by(ws, None);
            ws.open_dot_in(&data, window, cx).unwrap();
            let active = ws.focused_pane().unwrap();
            assert_ne!(active, before);
            assert_eq!(ws.dot_identity(&root, active, cx).unwrap().1, Some(key));
            // Activation took the pending path; the asynchronous launch hasn't finished.
            let agent = ws.pane_agent(active, cx).unwrap();
            assert_eq!(agent.read(cx).session_file(), None);
            assert_eq!(agent.read(cx).launching_session(), Some(&file));
            ws.switch_workspace(other, window, cx);
            let snapshot = ws.snapshot(cx);
            let saved = snapshot.workspaces[index].tabs[0].layout.leaf(0).unwrap();
            assert_eq!(saved.session.as_ref(), Some(&file));
            assert_eq!(saved.served.as_deref(), Some("local-dot"));
            std::fs::remove_file(file).unwrap();
            let snapshot = ws.snapshot(cx);
            assert!(
                snapshot.workspaces[index].tabs[0]
                    .layout
                    .leaf(0)
                    .unwrap()
                    .session
                    .is_none()
            );
            assert!(ws.open_dot_in(&data, window, cx).is_none());
            assert_eq!(ws.focused_pane(), Some(before));
        });
    }

    #[gpui::test]
    fn dot_opens_again_after_a_restart_with_nothing_sent(cx: &mut gpui_kit::TestAppContext) {
        use super::super::{SavedPane, SavedTab, tab_panel::tests::with_workspace};
        let scratch = crate::TestDir::new();
        let data = dunce::canonicalize(&scratch.0).unwrap();
        let root = data.join("dot-workspace");
        std::fs::create_dir(&root).unwrap();
        with_workspace(cx, Vec::new(), 0, move |ws, window, cx| {
            let index = ws.add_workspace(None, root.clone(), cx);
            let saved = |id, file: PathBuf| Tab {
                id,
                pinned: false,
                state: TabState::Unbuilt(SavedTab {
                    stamps: Default::default(),
                    pinned: false,
                    focused: 0,
                    layout: PaneTree::Leaf(SavedPane {
                        kind: PaneKind::Agent,
                        cwd: root.clone(),
                        path: None,
                        session: Some(file),
                        title: None,
                        served: None,
                        agent: None,
                    }),
                }),
            };
            // Pi named the file, but nothing was ever written to it.
            let unsent = saved(9001, data.join("unsent.jsonl"));
            ws.spaces[index].tabs.push(unsent);
            ws.open_dot_in(&data, window, cx).unwrap();
            let first = ws.focused_pane().unwrap();
            assert_eq!(ws.dot_identity(&root, first, cx).unwrap().1, None);
            ws.open_dot_in(&data, window, cx).unwrap();
            assert_eq!(ws.focused_pane(), Some(first));
            assert_eq!(
                ws.spaces[index].tabs.len(),
                1,
                "the saved tab is the one used"
            );

            // Closing its tab before sending anything starts another.
            let (_, tab) = ws.pane_location(first).unwrap();
            ws.remove_built_tab(index, tab, cx);
            ws.open_dot_in(&data, window, cx).unwrap();
            let second = ws.focused_pane().unwrap();
            assert_ne!(second, first);

            // Two conversations and no bookmark: neither is certain.
            let (_, tab) = ws.pane_location(second).unwrap();
            ws.remove_built_tab(index, tab, cx);
            for (id, name) in [(9002, "one"), (9003, "two")] {
                let file = data.join(format!("{name}.jsonl"));
                let header = serde_json::json!({"type":"session", "id":name, "cwd":root});
                std::fs::write(&file, format!("{header}\n")).unwrap();
                ws.spaces[index].tabs.push(saved(id, file));
            }
            assert!(ws.open_dot_in(&data, window, cx).is_none());
            // With one left, it is Dot's.
            ws.spaces[index].tabs.pop();
            ws.open_dot_in(&data, window, cx).unwrap();
            let only = ws.focused_pane().unwrap();
            let one = fingerprint(&root, &data.join("one.jsonl"), None);
            assert!(one.is_some());
            assert_eq!(ws.dot_identity(&root, only, cx).unwrap().1, one);
        });
    }

    #[gpui::test]
    fn dot_returns_to_its_served_tab_after_a_restart_with_nothing_sent(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use super::super::{SavedPane, SavedTab, tab_panel::tests::with_workspace};
        let scratch = crate::TestDir::new();
        let data = dunce::canonicalize(&scratch.0).unwrap();
        let root = data.join("dot-workspace");
        std::fs::create_dir(&root).unwrap();
        with_workspace(cx, Vec::new(), 0, move |ws, window, cx| {
            // Pi named the file, but nothing was ever written to it.
            let file = data.join("unsent.jsonl");
            let mut listed = SessionInfo::named("local-dot", "Dot");
            listed.cwd = Some(root.display().to_string());
            listed.session_file = Some(file.display().to_string());
            let _peer = serve(listed, cx);
            let index = ws.add_workspace(None, root.clone(), cx);
            ws.spaces[index].tabs.push(Tab {
                id: 9001,
                pinned: false,
                state: TabState::Unbuilt(SavedTab {
                    stamps: Default::default(),
                    pinned: false,
                    focused: 0,
                    layout: PaneTree::Leaf(SavedPane {
                        kind: PaneKind::Agent,
                        cwd: root.clone(),
                        path: None,
                        session: Some(file),
                        title: None,
                        served: Some("local-dot".into()),
                        agent: None,
                    }),
                }),
            });
            ws.open_dot_in(&data, window, cx).unwrap();
            let first = ws.focused_pane().unwrap();
            assert_eq!(ws.dot_identity(&root, first, cx).unwrap().1, None);
            ws.open_dot_in(&data, window, cx).unwrap();
            assert_eq!(ws.focused_pane(), Some(first));
            assert_eq!(ws.spaces[index].tabs.len(), 1);
        });
    }

    #[gpui::test]
    fn dot_finds_its_bookmarked_conversation_after_its_tab_closed(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use super::super::{tab_panel::tests::with_workspace, view::tests::isolated};
        if isolated(
            "features::workspace::dot::tests::dot_finds_its_bookmarked_conversation_after_its_tab_closed",
        ) {
            return;
        }
        let data = crate::shared::data_dir::app().unwrap();
        std::fs::create_dir_all(data.join("dot-workspace")).unwrap();
        let data = dunce::canonicalize(data).unwrap();
        let root = data.join("dot-workspace");
        let sessions = pi_rpc::resolve_homes().agent.join("sessions");
        let sessions = sessions.join(gentle_core::sessions::session_dir_name(&root));
        std::fs::create_dir_all(&sessions).unwrap();
        let sessions = dunce::canonicalize(sessions).unwrap();
        let write = |id: &str| {
            let file = sessions.join(format!("2026-12-31T00-00-00-000Z_{id}.jsonl"));
            let header = serde_json::json!({
                "type":"session", "version":3, "id":id,
                "timestamp":"2026-12-31T00:00:00.000Z", "cwd":root,
            });
            std::fs::write(&file, format!("{header}\n")).unwrap();
            file
        };
        let file = write("one");
        write("two");
        let key = fingerprint(&root, &file, None).unwrap();
        themes::write_key(&bookmark(&root), "fingerprint", serde_json::json!(key)).unwrap();
        with_workspace(cx, Vec::new(), 0, move |ws, window, cx| {
            let project = ws.workspace_at(data.join("project"), cx);
            // Its workspace was closed with its last tab.
            ws.open_dot_in(&data, window, cx).unwrap();
            let first = ws.focused_pane().unwrap();
            assert_eq!(ws.dot_identity(&root, first, cx).unwrap().1, Some(key));
            assert_eq!(ws.spaces.len(), 2);
            // Its workspace stayed without tabs.
            let (index, tab) = ws.pane_location(first).unwrap();
            assert_ne!(index, project);
            ws.remove_built_tab(index, tab, cx);
            ws.open_dot_in(&data, window, cx).unwrap();
            let second = ws.focused_pane().unwrap();
            assert_ne!(second, first);
            assert_eq!(ws.dot_identity(&root, second, cx).unwrap().1, Some(key));
            assert_eq!(ws.spaces[index].tabs.len(), 1);
            assert_eq!(ws.spaces.len(), 2);
        });
    }

    #[test]
    fn dot_replacement_at_the_same_path_is_not_the_bookmarked_session() {
        let scratch = crate::TestDir::new();
        let root = scratch.0.clone();
        let file = root.join("session.jsonl");
        let write = |cwd: &Path, id: &str| {
            let line = serde_json::json!({"type":"session", "id":id, "cwd":cwd});
            std::fs::write(&file, format!("{line}\n")).unwrap();
        };
        write(&root, "one");
        let first = fingerprint(&root, &file, None);
        assert!(fingerprint(&root, &file, Some("two")).is_none());
        write(&root, "two");
        let changed = fingerprint(&root, &file, None);
        write(root.parent().unwrap(), "one");
        let other = fingerprint(&root, &file, None);
        assert!(first.is_some());
        assert!(other.is_none());
        assert_ne!(first, changed);
        assert_ne!(first, other);
    }
}
