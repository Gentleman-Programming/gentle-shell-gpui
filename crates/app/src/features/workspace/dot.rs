//! The palette and sidebar share one local editor. The native workspace snapshot
//! resumes it; the bookmark is only a check, never a path to launch.
use super::{PaneId, PaneKind, PaneTree, TabState, Workspace};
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

fn matches_session(info: &SessionInfo, root: &Path, file: Option<&Path>) -> bool {
    !info.closed
        && info.agent.is_none()
        && info.cwd.as_deref().map(Path::new) == Some(root)
        && info.session_file.as_deref().map(Path::new) == file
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
        let existing = matching.next();
        if matching.next().is_some() {
            return None;
        }
        if (existing.is_some() || expected.is_some() || self.dot.is_some())
            && (!root.is_dir() || dunce::canonicalize(&root).ok()? != root)
        {
            return None;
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
                self.open_workspace_tab(index, PaneKind::Agent, window, cx);
                self.spaces[index].tabs.first()?.focused()?
            }
            (Some((index, space)), Some(key)) => {
                // Never pick the active or newest tab. Require a unique match
                // before building a dormant tab or changing the selection.
                let mut candidates =
                    space
                        .tabs
                        .iter()
                        .enumerate()
                        .filter_map(|(i, tab)| match &tab.state {
                            TabState::Unbuilt(saved) => {
                                let PaneTree::Leaf(p) = &saved.layout else {
                                    return None;
                                };
                                let file = p.session.as_ref()?;
                                (p.kind == PaneKind::Agent
                                    && p.agent.is_none()
                                    && p.cwd == root
                                    && verified_server(p.served.as_deref(), &root, Some(file), cx)
                                    && fingerprint(&root, file, None) == Some(key))
                                .then_some(i)
                            }
                            TabState::Built {
                                tree: PaneTree::Leaf(id),
                                ..
                            } => {
                                let (_, actual) = self.dot_identity(&root, *id, cx)?;
                                (actual == expected).then_some(i)
                            }
                            _ => None,
                        });
                let tab = candidates.next()?;
                if candidates.next().is_some() {
                    return None;
                }
                self.ensure_tab_built(index, tab, window, cx);
                self.spaces[index].tabs.get(tab)?.focused()?
            }
            _ => return None,
        };
        let (conversation, actual) = self.dot_identity(&root, pane, cx)?;
        if expected.is_some() && actual != expected {
            return None;
        }
        if expected.is_some() {
            self.reveal_pane(pane, window, cx);
        }
        self.dot = Some(Binding {
            root,
            pane,
            conversation,
            saved: expected,
        });
        Some(())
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
        listed.agent = Some(Agent::Claude);
        assert!(!matches_session(&listed, root, Some(file)));
        listed.agent = None;
        listed.cwd = Some(r"C:\project".into());
        assert!(!matches_session(&listed, root, Some(file)));
    }

    #[gpui::test]
    fn dot_only_resumes_the_verified_saved_session(cx: &mut gpui_kit::TestAppContext) {
        use super::super::{SavedPane, SavedTab, Tab, tab_panel::tests::with_workspace};
        use crate::features::remote;
        use pi_rpc::remote::{Connection, Stream, plain};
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
            // The Windows relay fixture needs a connection, but no server process.
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let client = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            let (_peer, _) = listener.accept().unwrap();
            let connection = Connection::plain(Stream::Tcp(client), "relay".into()).unwrap();
            let mut listed = SessionInfo::named("local-dot", "Dot");
            listed.cwd = Some(root.display().to_string());
            listed.session_file = Some(file.display().to_string());
            remote::load(None, None, false, cx);
            remote::serve_machine(
                remote::SavedMachine::this_machine(),
                connection,
                &plain::hello(),
                vec![listed],
                cx,
            );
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
