//! Matching: the rows and group headers shown for the current query and
//! category, from each source.

use std::path::PathBuf;

use gpui_kit::assets::IconName;
use gpui_kit::{App, Context};

use crate::shared::language;
use crate::shared::ui;
use gentle_core::fuzzy::{Needle, fuzzy_score, rank_files};

use super::{
    Branch, Category, Line, PaletteAction, PaletteEvent, PaletteView, Row, TabRow, WorkspaceRow,
};

impl PaletteView {
    /// Drop `folder` from the recent folders listed here and tell the
    /// workspace to forget it; the palette stays open.
    pub(super) fn forget_folder(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        self.recent.retain(|known| *known != folder);
        self.refresh_rows(cx);
        cx.emit(PaletteEvent::Run(PaletteAction::ForgetFolder(folder)));
        cx.notify();
    }

    /// Re-match the rows against the current query and category.
    pub(super) fn refresh_rows(&mut self, cx: &App) {
        let query = self.query.read(cx).value();
        if query.trim() != self.needle.text {
            self.needle = Needle::new(&query);
        }
        let typed = !self.needle.text.is_empty();
        let all = self.category == Category::All;
        let mut rows = Vec::new();
        if matches!(self.category, Category::All | Category::Workspaces) {
            rows.extend(self.workspace_rows(all, cx));
        }
        if matches!(self.category, Category::All | Category::Commands) {
            rows.extend(self.command_rows(if all { 12 } else { 80 }));
        }
        if self.category == Category::Tabs {
            rows.extend(self.tab_rows(cx));
        }
        if self.category == Category::Files || (all && typed) {
            rows.extend(self.file_rows(if all { 8 } else { 60 }, cx));
        }
        if self.category == Category::Branches || (all && typed) {
            rows.extend(self.branch_rows(if all { 5 } else { 60 }, cx));
        }
        if !rows.is_empty() && self.selected >= rows.len() {
            self.selected = rows.len() - 1;
        }
        self.lines = Self::lines(&rows);
        self.rows = rows;
    }

    /// Every tab that matches by title or workspace; unsearched, in the
    /// workspaces' order.
    fn tab_rows(&self, cx: &App) -> Vec<Row> {
        let query = self.needle.lower.as_str();
        // One buffer for every tab's "workspace title".
        let mut both = String::new();
        let mut scored: Vec<(usize, &TabRow)> = self
            .tabs
            .iter()
            .filter_map(|tab| {
                let score = fuzzy_score(query, &tab.title).or_else(|| {
                    both.clear();
                    both.push_str(&tab.workspace);
                    both.push(' ');
                    both.push_str(&tab.title);
                    fuzzy_score(query, &both)
                })?;
                Some((score, tab))
            })
            .collect();
        scored.sort_by_key(|(score, _)| *score);
        scored
            .into_iter()
            .map(|(_, tab)| Row {
                icon: tab.icon,
                title: tab.title.clone(),
                meta: if tab.detached.is_some() {
                    language::text(cx, "workspace.sidebar.detached")
                } else {
                    String::new()
                },
                detail: if tab.current {
                    format!(
                        "{} · {}",
                        tab.workspace,
                        language::text(cx, "palette.workspaces.current")
                    )
                } else {
                    tab.workspace.clone()
                },
                group: language::text(cx, "palette.group.tabs"),
                action: match &tab.detached {
                    Some(at) => PaletteAction::OpenRemoteSession(at.clone()),
                    None => PaletteAction::GoToTab(tab.id),
                },
                pending: false,
                workspace: None,
                current: tab.current,
            })
            .collect()
    }

    fn workspace_rows(&self, all: bool, cx: &App) -> Vec<Row> {
        let query = self.needle.text.as_str();
        let mut scored: Vec<(usize, usize, &WorkspaceRow)> = self
            .workspaces
            .iter()
            .enumerate()
            .filter_map(|(position, w)| {
                Some((fuzzy_score(&self.needle.lower, &w.name)?, position, w))
            })
            .collect();
        // Stable sort: equal scores (an empty query scores everything
        // the same) keep the order the rows were given — the drawn order
        // the workspace list feeds the switcher, not the saved index.
        scored.sort_by_key(|(score, _, _)| *score);
        let mut rows: Vec<Row> = scored
            .into_iter()
            .take(if all { 6 } else { usize::MAX })
            .map(|(_, _, w)| {
                let mut meta = format!(
                    "{} {}",
                    w.tabs,
                    language::text(
                        cx,
                        if w.tabs == 1 {
                            "palette.workspaces.tab"
                        } else {
                            "palette.workspaces.tabs"
                        }
                    )
                );
                if w.current {
                    meta.push_str(" · ");
                    meta.push_str(&language::text(cx, "palette.workspaces.current"));
                }
                Row {
                    icon: if w.current {
                        IconName::Check
                    } else {
                        IconName::Layers
                    },
                    title: w.name.clone(),
                    meta,
                    detail: String::new(),
                    group: language::text(cx, "palette.group.workspaces"),
                    action: PaletteAction::SwitchWorkspace(w.index),
                    pending: false,
                    workspace: Some(w.id),
                    current: w.current,
                }
            })
            .collect();
        if all {
            if !query.is_empty() {
                rows.extend(self.machine_rows(cx));
            }
            return rows;
        }
        let exists = self
            .workspaces
            .iter()
            .any(|w| w.name.eq_ignore_ascii_case(query));
        if !query.is_empty() && !exists {
            rows.insert(
                0,
                Row {
                    icon: IconName::Plus,
                    title: format!(
                        "{} \u{201c}{query}\u{201d}",
                        language::text(cx, "palette.workspaces.create.prefix")
                    ),
                    meta: String::new(),
                    detail: format!(
                        "{} {}",
                        language::text(cx, "palette.workspaces.in"),
                        ui::split_path(&self.create_root).1
                    ),
                    group: language::text(cx, "palette.group.workspaces"),
                    action: PaletteAction::CreateWorkspace {
                        name: query.to_string(),
                        root: self.create_root.clone(),
                    },
                    pending: false,
                    workspace: None,
                    current: false,
                },
            );
        }
        // The explorer opens a folder's workspace, creating it when there is
        // none: the one way to make a workspace from another folder.
        rows.push(Row {
            icon: IconName::Folder,
            title: language::text(cx, "palette.workspaces.browse"),
            meta: String::new(),
            detail: ui::with_action_keys(
                &language::text(cx, "palette.workspaces.browse_why"),
                &crate::features::workspace::OpenExplorer,
                None,
                cx,
            )
            .into(),
            group: language::text(cx, "palette.group.workspaces"),
            action: PaletteAction::OpenExplorer,
            pending: false,
            workspace: None,
            current: false,
        });
        rows.extend(self.machine_rows(cx));
        // Folders last opened or closed as workspaces, most recent first.
        rows.extend(self.recent.iter().filter_map(|folder| {
            let (parent, name) = ui::split_path(folder);
            fuzzy_score(&self.needle.lower, &name)?;
            Some(Row {
                icon: IconName::FolderClock,
                title: name,
                meta: String::new(),
                detail: parent,
                group: language::text(cx, "palette.group.recent_folders"),
                action: PaletteAction::OpenFolder(folder.clone()),
                pending: false,
                workspace: None,
                current: false,
            })
        }));
        rows
    }

    /// The other machines this computer reaches, each with its sessions
    /// and, when connected, a new one: where the sidebar's Machines goes.
    /// This machine's sessions are among the tabs.
    fn machine_rows(&self, cx: &App) -> Vec<Row> {
        use crate::features::remote::{self, MachineState, SessionRef};
        let Some(state) = remote::get(cx) else {
            return Vec::new();
        };
        let found = |text: &str| fuzzy_score(&self.needle.lower, text).is_some();
        let mut rows = Vec::new();
        for machine in state.other_machines() {
            let name = &machine.saved.name;
            let named = found(name);
            let sessions: Vec<_> = machine
                .sessions
                .iter()
                .filter(|info| named || found(&info.title))
                .collect();
            if !named && sessions.is_empty() {
                continue;
            }
            let connected = machine.state == MachineState::Connected;
            let count = machine.sessions.len();
            let unit = language::text(
                cx,
                if count == 1 {
                    "palette.machines.session_one"
                } else {
                    "palette.machines.session_other"
                },
            );
            let on = language::text(cx, "palette.machines.on").replace("{}", name);
            rows.push(Row {
                icon: if machine.saved.is_server() {
                    IconName::Server
                } else {
                    IconName::Monitor
                },
                title: name.clone(),
                meta: if connected {
                    format!("{count} {unit}")
                } else {
                    language::text(cx, "palette.machines.not_connected")
                },
                detail: String::new(),
                group: language::text(cx, "palette.group.machines"),
                action: PaletteAction::SelectMachine(machine.saved.fingerprint.clone()),
                pending: false,
                workspace: None,
                current: false,
            });
            rows.extend(sessions.into_iter().map(|info| {
                Row {
                    icon: IconName::MessageSquare,
                    title: info.title.clone(),
                    // "waiting for you", "working", "last seen 10:42 a.m."…
                    meta: machine
                        .status(info)
                        .map(|status| status.short)
                        .unwrap_or_default(),
                    detail: on.clone(),
                    group: language::text(cx, "palette.group.machines"),
                    action: PaletteAction::OpenRemoteSession(SessionRef {
                        machine: machine.saved.fingerprint.clone(),
                        machine_name: name.clone(),
                        session: info.id.clone(),
                        title: info.title.clone(),
                    }),
                    pending: false,
                    workspace: None,
                    current: false,
                }
            }));
            if connected && named {
                rows.push(Row {
                    icon: IconName::Plus,
                    title: language::text(cx, "workspace.machines.new_session_on")
                        .replace("{}", name),
                    meta: String::new(),
                    detail: String::new(),
                    group: language::text(cx, "palette.group.machines"),
                    action: PaletteAction::NewRemoteSession(machine.saved.fingerprint.clone()),
                    pending: false,
                    workspace: None,
                    current: false,
                });
            }
        }
        rows
    }

    fn command_rows(&self, cap: usize) -> Vec<Row> {
        let query = self.needle.command.as_str();
        let mut scored: Vec<(usize, usize, &Row)> = self
            .commands
            .iter()
            .enumerate()
            .filter_map(|(i, row)| {
                let score = fuzzy_score(query, &row.title)
                    .or_else(|| fuzzy_score(query, &row.detail).map(|s| s + 500))?;
                Some((score, i, row))
            })
            .collect();
        // Keep groups together when nothing is typed.
        if !query.is_empty() {
            scored.sort_by_key(|(score, i, _)| (*score, *i));
        }
        scored
            .into_iter()
            .take(cap)
            .map(|(_, _, r)| r.clone())
            .collect()
    }

    fn file_rows(&self, cap: usize, cx: &App) -> Vec<Row> {
        let Some(files) = &self.files else {
            return Vec::new();
        };
        rank_files(files, &self.needle.lower, cap)
            .into_iter()
            .map(|i| {
                let file = &files[i];
                let path = &file.path;
                let (dir, name) = match file.name_at {
                    0 => (String::new(), path.clone()),
                    at => (path[..at - 1].to_string(), path[at..].to_string()),
                };
                Row {
                    icon: IconName::File,
                    title: name,
                    meta: String::new(),
                    detail: dir,
                    group: language::text(cx, "palette.group.files"),
                    action: PaletteAction::OpenFile(self.root.join(path)),
                    pending: false,
                    workspace: None,
                    current: false,
                }
            })
            .collect()
    }

    /// Local branches, the current one first. One checked out in another
    /// worktree names that folder and opens an agent tab there (a switch
    /// would fail); a folder that is gone says so and opens nothing.
    fn branch_rows(&self, cap: usize, cx: &App) -> Vec<Row> {
        let Some(branches) = &self.branches else {
            return Vec::new();
        };
        let mut scored: Vec<(usize, &Branch)> = branches
            .iter()
            .filter_map(|b| Some((fuzzy_score(&self.needle.lower, &b.name)?, b)))
            .collect();
        scored.sort_by_key(|(score, b)| (!b.current, *score));
        scored
            .into_iter()
            .take(cap)
            .map(|(_, b)| {
                let (icon, meta, detail, action) = match &b.worktree {
                    Some(folder) => {
                        let (prefix, leaf) = ui::split_path(folder);
                        (
                            IconName::FolderGit,
                            if b.missing {
                                language::text(cx, "palette.branch.missing")
                            } else {
                                language::text(cx, "palette.branch.in_worktree")
                            },
                            format!("{prefix}{leaf}"),
                            PaletteAction::OpenWorktree(folder.clone()),
                        )
                    }
                    None => (
                        if b.current {
                            IconName::Check
                        } else {
                            IconName::GitBranch
                        },
                        if b.current {
                            language::text(cx, "palette.branch.current")
                        } else {
                            String::new()
                        },
                        String::new(),
                        PaletteAction::SwitchBranch(b.name.clone()),
                    ),
                };
                Row {
                    icon,
                    title: b.name.clone(),
                    meta,
                    detail,
                    group: language::text(cx, "palette.group.branches"),
                    action,
                    pending: false,
                    workspace: None,
                    current: b.current,
                }
            })
            .collect()
    }

    /// Group headers and rows in display order; the scroll container's children.
    fn lines(rows: &[Row]) -> Vec<Line> {
        let mut lines = Vec::new();
        let mut group: &str = "";
        for (i, row) in rows.iter().enumerate() {
            if row.group != group {
                group = &row.group;
                lines.push(Line::Header(row.group.clone()));
            }
            lines.push(Line::Row(i));
        }
        lines
    }
}

#[cfg(test)]
mod tests {
    // Not a glob: GPUI exports a `test` attribute that would shadow `#[test]`.
    use gpui_kit::{
        Entity, InputEvent, KeyBinding, ScrollDelta, ScrollEvent, ScrollSource, Task,
        TestAppContext, TouchPhase, VisualTestContext, point, px, size,
    };

    use std::path::PathBuf;
    use std::{cell::RefCell, rc::Rc};

    use gentle_core::commands::Screen;

    use super::super::{
        Activity, Category, PaletteAction, PaletteEvent, PaletteInput, PaletteView, WorkspaceId,
        WorkspaceRow,
    };
    use crate::features::workspaces::TabLayout;

    fn workspaces(cx: &mut TestAppContext) -> (Entity<PaletteView>, &mut VisualTestContext) {
        open(cx, Category::Workspaces, Vec::new(), Vec::new())
    }

    fn open(
        cx: &mut TestAppContext,
        category: Category,
        workspaces: Vec<WorkspaceRow>,
        recent: Vec<PathBuf>,
    ) -> (Entity<PaletteView>, &mut VisualTestContext) {
        cx.update(gpui_kit::init);
        let input = PaletteInput {
            tabs: Vec::new(),
            commands: Vec::new(),
            workspaces,
            recent: Task::ready(recent),
            root: std::env::temp_dir(),
            create_root: std::env::temp_dir(),
            category,
            tab_layout: TabLayout::Horizontal,
            browser_card: None,
        };
        cx.add_window_view(|window, cx| PaletteView::new(input, window, cx))
    }

    fn search(view: &Entity<PaletteView>, query: &str, cx: &mut VisualTestContext) {
        view.update_in(cx, |this, window, cx| {
            this.query
                .update(cx, |state, cx| state.set_value(query, window, cx));
            this.refresh_rows(cx);
        });
    }

    fn groups(view: &Entity<PaletteView>, cx: &VisualTestContext) -> Vec<String> {
        view.read_with(cx, |this, _| {
            this.rows.iter().map(|row| row.group.clone()).collect()
        })
    }

    #[gpui::test]
    fn unfiltered_switcher_keeps_sidebar_order_and_original_targets(cx: &mut TestAppContext) {
        let rows = [(0, "A"), (2, "C"), (1, "B")]
            .into_iter()
            .map(|(index, name)| WorkspaceRow {
                id: index as WorkspaceId + 1,
                index,
                name: name.into(),
                tabs: 1,
                current: index == 0,
                activity: Default::default(),
            })
            .collect();
        let (view, cx) = open(cx, Category::Workspaces, rows, Vec::new());
        assert_eq!(
            &titled(&view, cx)[..3],
            [
                ("A".into(), PaletteAction::SwitchWorkspace(0)),
                ("C".into(), PaletteAction::SwitchWorkspace(2)),
                ("B".into(), PaletteAction::SwitchWorkspace(1)),
            ]
        );
    }

    /// Issue #1235: a refreshed list without the workspace being renamed ends
    /// the rename and gives the keyboard to the search field; one that still
    /// has it leaves the field typing.
    #[gpui::test]
    fn a_rename_ends_with_its_workspace(cx: &mut TestAppContext) {
        let row = |index: usize, id: u64| WorkspaceRow {
            id,
            index,
            name: format!("w{id}"),
            tabs: 1,
            current: index == 0,
            activity: Default::default(),
        };
        let rows = vec![row(0, 10), row(1, 11), row(2, 12)];
        let (view, cx) = open(cx, Category::Workspaces, rows, Vec::new());
        let ran = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen = ran.clone();
        cx.update(|_, cx| {
            cx.subscribe(&view, move |_, event: &PaletteEvent, _| {
                if let PaletteEvent::Run(action) = event {
                    seen.borrow_mut().push(action.clone());
                }
            })
            .detach();
        });
        let draw = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        // The field open on 12, then a refresh with `rows`.
        let refresh_renaming = |rows: Vec<WorkspaceRow>, cx: &mut VisualTestContext| {
            view.update_in(cx, |this, window, cx| this.start_rename(12, window, cx));
            draw(cx);
            view.update(cx, |this, cx| this.set_workspaces(rows, cx));
            draw(cx);
        };

        refresh_renaming(vec![row(0, 10), row(1, 12)], cx);
        cx.simulate_input("New");
        cx.simulate_keystrokes("enter");
        assert_eq!(query(&view, cx), "", "the field kept the keyboard");
        assert_eq!(
            ran.borrow_mut().drain(..).collect::<Vec<_>>(),
            [PaletteAction::RenameWorkspace {
                id: 12,
                name: "New".into()
            }]
        );

        refresh_renaming(vec![row(0, 10), row(1, 11)], cx);
        cx.simulate_input("w1");
        assert_eq!(query(&view, cx), "w1", "the search field has the keyboard");
        // From Create workspace “w1” to w10.
        cx.simulate_keystrokes("down enter");
        assert_eq!(*ran.borrow(), [PaletteAction::SwitchWorkspace(0)]);
    }

    /// Recent folders follow the workspaces in their own group, most recent
    /// first, and open (or create) the workspace there; a query filters them
    /// by folder name. The open workspaces keep their rows as they were.
    #[gpui::test]
    fn recent_folders_follow_the_workspaces(cx: &mut TestAppContext) {
        let alpha = WorkspaceRow {
            id: 1,
            index: 0,
            name: "alpha".into(),
            tabs: 1,
            current: true,
            activity: Default::default(),
        };
        let notes = PathBuf::from("/x/notes-app");
        let beta = PathBuf::from("/y/beta");
        let (view, cx) = open(
            cx,
            Category::Workspaces,
            vec![alpha],
            vec![notes.clone(), beta.clone()],
        );
        assert_eq!(
            titled(&view, cx),
            [
                ("alpha".into(), PaletteAction::SwitchWorkspace(0)),
                ("Browse folders…".into(), PaletteAction::OpenExplorer),
                ("notes-app".into(), PaletteAction::OpenFolder(notes)),
                ("beta".into(), PaletteAction::OpenFolder(beta.clone())),
            ]
        );
        assert_eq!(
            groups(&view, cx),
            [
                "Workspaces",
                "Workspaces",
                "Recent folders",
                "Recent folders"
            ]
        );

        search(&view, "beta", cx);
        let rows = titled(&view, cx);
        let recent: Vec<_> = rows
            .iter()
            .filter(|(_, action)| matches!(action, PaletteAction::OpenFolder(_)))
            .collect();
        assert_eq!(
            recent,
            [&("beta".to_string(), PaletteAction::OpenFolder(beta))]
        );
        assert_eq!(rows.last().map(|(title, _)| title.as_str()), Some("beta"));
    }

    /// Issue #1075: removing a recent folder takes its row out at once and
    /// keeps the switcher open on the others.
    #[gpui::test]
    fn a_recent_folder_can_be_removed_from_the_switcher(cx: &mut TestAppContext) {
        let notes = PathBuf::from("/x/notes-app");
        let beta = PathBuf::from("/y/beta");
        let (view, cx) = open(
            cx,
            Category::Workspaces,
            Vec::new(),
            vec![notes.clone(), beta.clone()],
        );
        let ran = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen = ran.clone();
        cx.update(|_, cx| {
            cx.subscribe(&view, move |_, event: &PaletteEvent, _| {
                if let PaletteEvent::Run(action) = event {
                    seen.borrow_mut().push(action.clone());
                }
            })
            .detach();
        });
        view.update(cx, |this, cx| this.forget_folder(notes.clone(), cx));
        let recent: Vec<_> = titled(&view, cx)
            .into_iter()
            .filter(|(_, action)| matches!(action, PaletteAction::OpenFolder(_)))
            .collect();
        assert_eq!(
            recent,
            [("beta".to_string(), PaletteAction::OpenFolder(beta))]
        );
        assert_eq!(*ran.borrow(), [PaletteAction::ForgetFolder(notes)]);
    }

    /// The query the palette's search field holds.
    fn query(view: &Entity<PaletteView>, cx: &VisualTestContext) -> String {
        view.read_with(cx, |this, cx| this.query.read(cx).value().to_string())
    }

    /// Issue #1075, by keyboard: ⌘⇧⌫ (Ctrl+Shift+Backspace elsewhere) on a
    /// selected recent folder forgets it and keeps the switcher open, while
    /// Backspace and the field's own delete keys keep editing the query.
    #[gpui::test]
    fn a_selected_recent_folder_is_removed_with_the_keyboard(cx: &mut TestAppContext) {
        let notes = PathBuf::from("/x/notes-app");
        let beta = PathBuf::from("/y/beta");
        let (view, cx) = open(
            cx,
            Category::Workspaces,
            Vec::new(),
            vec![notes.clone(), beta.clone()],
        );
        let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen = events.clone();
        cx.update(|_, cx| {
            cx.subscribe(&view, move |_, event: &PaletteEvent, _| {
                seen.borrow_mut().push(match event {
                    PaletteEvent::Run(action) => Some(action.clone()),
                    PaletteEvent::RenameClosed | PaletteEvent::Close => None,
                });
            })
            .detach();
        });
        let (forget, line) = if cfg!(target_os = "macos") {
            ("cmd-shift-backspace", "cmd-backspace")
        } else {
            ("ctrl-shift-backspace", "ctrl-backspace")
        };
        let recent = |cx: &VisualTestContext| -> Vec<PathBuf> {
            titled(&view, cx)
                .into_iter()
                .filter_map(|(_, action)| match action {
                    PaletteAction::OpenFolder(folder) => Some(folder),
                    _ => None,
                })
                .collect()
        };

        // The footer shows the keys only while a recent folder is selected.
        let hinted = |cx: &mut VisualTestContext| {
            view.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
            cx.debug_bounds("palette-forget-hint").is_some()
        };
        assert!(!hinted(cx), "Browse folders… is selected");

        // Browse folders…, then notes-app: select notes-app and forget it.
        cx.simulate_keystrokes("down");
        assert!(hinted(cx), "notes-app is selected");
        cx.simulate_keystrokes(forget);
        assert_eq!(recent(cx), std::slice::from_ref(&beta));
        assert_eq!(*events.borrow(), [Some(PaletteAction::ForgetFolder(notes))]);

        // Plain Backspace edits the query with a recent folder selected.
        cx.simulate_input("bet");
        let selected = |cx: &VisualTestContext| {
            view.read_with(cx, |this, _| this.rows[this.selected].action.clone())
        };
        for _ in 0..4 {
            if selected(cx) == PaletteAction::OpenFolder(beta.clone()) {
                break;
            }
            cx.simulate_keystrokes("down");
        }
        assert_eq!(selected(cx), PaletteAction::OpenFolder(beta.clone()));
        cx.simulate_keystrokes("backspace");
        assert_eq!(query(&view, cx), "be");
        // So does the field's delete-to-start (or word) key.
        cx.simulate_keystrokes(line);
        assert_eq!(query(&view, cx), "");
        assert_eq!(recent(cx), std::slice::from_ref(&beta));
        assert_eq!(events.borrow().len(), 1, "{:?}", events.borrow());

        // On a row that is not a recent folder the shortcut does nothing.
        assert_eq!(selected(cx), PaletteAction::OpenExplorer);
        assert!(!hinted(cx), "Browse folders… is selected again");
        cx.simulate_keystrokes(forget);
        assert_eq!(recent(cx), [beta]);
        assert_eq!(events.borrow().len(), 1, "{:?}", events.borrow());
    }

    /// All keeps to the open workspaces: recent folders are a Workspaces row.
    #[gpui::test]
    fn recent_folders_stay_out_of_all(cx: &mut TestAppContext) {
        let (view, cx) = open(
            cx,
            Category::All,
            Vec::new(),
            vec![PathBuf::from("/x/notes-app")],
        );
        for query in ["", "notes"] {
            search(&view, query, cx);
            assert!(
                !titled(&view, cx)
                    .iter()
                    .any(|(_, action)| matches!(action, PaletteAction::OpenFolder(_))),
                "query {query:?}"
            );
        }
    }

    /// An inline rename keys its edit by the workspace's id: a deletion
    /// behind the switcher compacts the saved indices while the edit
    /// runs, so committing names the workspace the pencil clicked —
    /// wherever its live index moved — never the row that took the
    /// stale index the edit began with.
    #[gpui::test]
    fn an_inline_rename_follows_its_workspace_through_a_deletion_behind_it(
        cx: &mut TestAppContext,
    ) {
        let row = |id: WorkspaceId, index: usize, name: &str| WorkspaceRow {
            id,
            index,
            name: name.into(),
            tabs: 1,
            current: index == 0,
            activity: Default::default(),
        };
        let (view, cx) = open(
            cx,
            Category::Workspaces,
            vec![
                row(1, 0, "alpha"),
                row(2, 1, "beta"),
                row(3, 2, "gamma"),
                row(4, 3, "delta"),
            ],
            Vec::new(),
        );
        let emitted: Rc<RefCell<Vec<PaletteAction>>> = Rc::default();
        let seen = emitted.clone();
        cx.update(|_, cx| {
            cx.subscribe(&view, move |_, event: &PaletteEvent, _| {
                if let PaletteEvent::Run(action) = event {
                    seen.borrow_mut().push(action.clone());
                }
            })
            .detach();
        });
        // The pencil on gamma (saved index 2) starts the inline edit.
        view.update_in(cx, |view, window, cx| view.start_rename(3, window, cx));
        // Alpha is deleted behind the switcher: the survivors compact
        // to beta 0, gamma 1, delta 2 — delta now holds the stale index.
        view.update(cx, |view, cx| {
            view.set_workspaces(
                vec![row(2, 0, "beta"), row(3, 1, "gamma"), row(4, 2, "delta")],
                cx,
            );
        });
        view.update_in(cx, |view, window, cx| {
            let state = view.renaming.as_ref().unwrap().input.clone();
            state.update(cx, |state, cx| state.set_value("gamma 2", window, cx));
            view.press_enter(window, cx);
        });
        cx.run_until_parked();
        assert_eq!(
            emitted.borrow().as_slice(),
            &[PaletteAction::RenameWorkspace {
                id: 3,
                name: "gamma 2".into(),
            }],
            "the edit names gamma, by its id — not delta, which took its stale index"
        );
    }

    /// The workspace an inline rename edits can itself be deleted behind
    /// the switcher: the edit cancels — nothing is renamed, the arrows
    /// live again — instead of silently naming whatever row took the
    /// stale index, or swallowing Enter on an edit that draws nowhere.
    #[gpui::test]
    fn an_inline_rename_cancels_when_its_workspace_goes(cx: &mut TestAppContext) {
        let row = |id: WorkspaceId, index: usize, name: &str| WorkspaceRow {
            id,
            index,
            name: name.into(),
            tabs: 1,
            current: index == 0,
            activity: Default::default(),
        };
        let (view, cx) = open(
            cx,
            Category::Workspaces,
            vec![row(1, 0, "alpha"), row(2, 1, "beta"), row(3, 2, "gamma")],
            Vec::new(),
        );
        let emitted: Rc<RefCell<Vec<PaletteAction>>> = Rc::default();
        let seen = emitted.clone();
        cx.update(|_, cx| {
            cx.subscribe(&view, move |_, event: &PaletteEvent, _| {
                if let PaletteEvent::Run(action) = event {
                    seen.borrow_mut().push(action.clone());
                }
            })
            .detach();
        });
        view.update_in(cx, |view, window, cx| view.start_rename(3, window, cx));
        // Gamma is deleted behind the switcher: no row has its id.
        view.update(cx, |view, cx| {
            view.set_workspaces(vec![row(1, 0, "alpha"), row(2, 1, "beta")], cx);
        });
        assert!(
            view.read_with(cx, |view, _| view.renaming.is_none()),
            "the edit cancels with its workspace"
        );
        // The cancelled edit's field held the keyboard and its drop
        // blurred the window: the search field takes the keyboard back
        // on the next render, and Enter — through the real keyboard, not
        // a method call — runs the highlighted row, as it does without
        // an edit.
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(
            emitted
                .borrow()
                .iter()
                .all(|action| !matches!(action, PaletteAction::RenameWorkspace { .. })),
            "no workspace is renamed"
        );
        assert_eq!(
            emitted.borrow().as_slice(),
            &[PaletteAction::SwitchWorkspace(0)],
            "Enter runs the highlighted row, as it does without an edit"
        );
    }

    /// A rename from elsewhere (the CLI's `gsd workspace rename`) can take
    /// the edited workspace out of the rows the search draws — the new
    /// name no longer matches the query: an edit that draws nowhere
    /// cancels instead of waiting to overwrite the rename with the
    /// value its invisible field still holds, and the keyboard goes
    /// back to the search field through the same focus-aware path.
    #[gpui::test]
    fn an_external_rename_that_hides_the_edited_row_cancels_the_edit(cx: &mut TestAppContext) {
        let row = |id: WorkspaceId, index: usize, name: &str| WorkspaceRow {
            id,
            index,
            name: name.into(),
            tabs: 1,
            current: index == 0,
            activity: Default::default(),
        };
        let (view, cx) = open(
            cx,
            Category::Workspaces,
            vec![row(1, 0, "alpha"), row(2, 1, "beta"), row(3, 2, "gamma")],
            Vec::new(),
        );
        let emitted: Rc<RefCell<Vec<PaletteAction>>> = Rc::default();
        let seen = emitted.clone();
        cx.update(|_, cx| {
            cx.subscribe(&view, move |_, event: &PaletteEvent, _| {
                if let PaletteEvent::Run(action) = event {
                    seen.borrow_mut().push(action.clone());
                }
            })
            .detach();
        });
        // The search leaves beta alone among the rows; its pencil starts
        // the inline edit.
        search(&view, "beta", cx);
        view.update_in(cx, |view, window, cx| view.start_rename(2, window, cx));
        // The CLI renames beta to delta behind the switcher: the row
        // disappears from the filtered rows.
        view.update(cx, |view, cx| {
            view.workspace_renamed(2, "delta".into(), cx);
        });
        assert!(
            view.read_with(cx, |view, _| view.renaming.is_none()),
            "the edit cancels when its workspace leaves the drawn rows"
        );
        // Enter — through the real keyboard — runs the highlighted row
        // (the search's create row now), not a rename that would
        // overwrite the CLI's with the field's stale value.
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(
            emitted.borrow().as_slice(),
            &[PaletteAction::CreateWorkspace {
                name: "beta".into(),
                root: std::env::temp_dir(),
            }],
            "the cancelled edit leaves the keyboard in the search field, and Enter runs its row"
        );
    }

    fn titled(view: &Entity<PaletteView>, cx: &VisualTestContext) -> Vec<(String, PaletteAction)> {
        view.read_with(cx, |this, _| {
            this.rows
                .iter()
                .map(|row| (row.title.clone(), row.action.clone()))
                .collect()
        })
    }

    /// The create row's action is bound to the folder it shows: both come
    /// from the switcher's open-time root, so a current-workspace change
    /// behind the switcher (deleting the current one switches to another)
    /// can't leave the row naming one folder while Enter creates in
    /// another.
    #[gpui::test]
    fn the_create_rows_action_carries_the_folder_it_shows(cx: &mut TestAppContext) {
        let row = |id: WorkspaceId, index: usize, name: &str| WorkspaceRow {
            id,
            index,
            name: name.into(),
            tabs: 1,
            current: index == 0,
            activity: Default::default(),
        };
        // The focused pane's folder (a worktree) differs from the
        // workspace root the files and branches list.
        cx.update(gpui_kit::init);
        let input = PaletteInput {
            tabs: Vec::new(),
            commands: Vec::new(),
            workspaces: vec![row(1, 0, "alpha")],
            recent: Task::ready(Vec::new()),
            root: PathBuf::from("/x/root"),
            create_root: PathBuf::from("/x/proj"),
            category: Category::Workspaces,
            tab_layout: TabLayout::Horizontal,
            browser_card: None,
        };
        let (view, cx) = cx.add_window_view(|window, cx| PaletteView::new(input, window, cx));
        search(&view, "beta", cx);
        view.read_with(cx, |this, cx| {
            let create = &this.rows[0];
            assert_eq!(
                create.detail,
                format!(
                    "{} proj",
                    crate::shared::language::text(cx, "palette.workspaces.in")
                ),
                "the create row names the create root, not the workspace root"
            );
            assert_eq!(
                create.action,
                PaletteAction::CreateWorkspace {
                    name: "beta".into(),
                    root: PathBuf::from("/x/proj"),
                },
                "the action creates in the folder the row shows"
            );
        });
    }

    /// The workspace rows keep the order they were given — the drawn order
    /// the workspace list feeds the switcher — for an empty query and for
    /// matches that score equally, instead of falling back to the saved
    /// index.
    #[gpui::test]
    fn workspace_rows_keep_the_order_they_were_given(cx: &mut TestAppContext) {
        let row = |index: usize, name: &str| WorkspaceRow {
            id: index as WorkspaceId + 1,
            index,
            name: name.into(),
            tabs: 1,
            current: index == 1,
            activity: Default::default(),
        };
        // Drawn order: the workspace saved at index 2 first, then 0, then 1.
        let (view, cx) = open(
            cx,
            Category::Workspaces,
            vec![row(2, "oak"), row(0, "tar"), row(1, "beta")],
            Vec::new(),
        );
        let switch = |cx: &VisualTestContext| {
            titled(&view, cx)
                .into_iter()
                .filter(|(_, action)| matches!(action, PaletteAction::SwitchWorkspace(_)))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            switch(cx),
            [
                ("oak".into(), PaletteAction::SwitchWorkspace(2)),
                ("tar".into(), PaletteAction::SwitchWorkspace(0)),
                ("beta".into(), PaletteAction::SwitchWorkspace(1)),
            ]
        );
        // "a" sits at the same place in "oak" and "tar": the tie keeps
        // the drawn order between them; "beta"'s is later, so it stays last.
        search(&view, "a", cx);
        assert_eq!(
            switch(cx),
            [
                ("oak".into(), PaletteAction::SwitchWorkspace(2)),
                ("tar".into(), PaletteAction::SwitchWorkspace(0)),
                ("beta".into(), PaletteAction::SwitchWorkspace(1)),
            ]
        );
    }

    /// With the switcher open, a background reorder (an agent finishing
    /// elsewhere) must not move the highlight to another workspace: the
    /// rows keep the order the switcher opened with, only their details
    /// updating; workspaces that came append at the end, ones that are
    /// gone drop.
    #[gpui::test]
    fn an_open_switcher_keeps_its_highlight_through_a_reorder(cx: &mut TestAppContext) {
        let row = |index: usize, name: &str, tabs: usize| WorkspaceRow {
            id: index as WorkspaceId + 1,
            index,
            name: name.into(),
            tabs,
            current: index == 0,
            activity: Default::default(),
        };
        let (view, cx) = open(
            cx,
            Category::Workspaces,
            vec![row(0, "alpha", 1), row(1, "beta", 1), row(2, "gamma", 1)],
            Vec::new(),
        );
        cx.simulate_keystrokes("down down");
        view.update(cx, |this, _| assert_eq!(this.selected, 2));
        // An agent in gamma finishes behind the switcher: the fresh order
        // puts gamma first, and its tab count changed.
        view.update(cx, |this, cx| {
            this.set_workspaces(
                vec![row(2, "gamma", 3), row(0, "alpha", 1), row(1, "beta", 1)],
                cx,
            );
            let workspaces: Vec<(usize, String)> = this
                .rows
                .iter()
                .filter_map(|row| match row.action {
                    PaletteAction::SwitchWorkspace(index) => Some((index, row.meta.clone())),
                    _ => None,
                })
                .collect();
            assert_eq!(
                workspaces,
                [
                    (0, "1 tab \u{b7} current".into()),
                    (1, "1 tab".into()),
                    (2, "3 tabs".into()),
                ],
                "the rows keep the order the switcher opened with, their details updating"
            );
            // The highlight stayed on gamma; Enter opens the workspace the
            // arrows picked, wherever the fresh order would put it.
            assert_eq!(this.rows[this.selected].workspace, Some(3));
            assert_eq!(
                this.rows[this.selected].action,
                PaletteAction::SwitchWorkspace(2)
            );
            // Gamma closed and delta opened behind the switcher: alpha and
            // beta keep their places, delta appends at the end.
            this.set_workspaces(
                vec![row(1, "beta", 1), row(0, "alpha", 1), row(3, "delta", 1)],
                cx,
            );
            let switched: Vec<usize> = this
                .rows
                .iter()
                .filter_map(|row| match row.action {
                    PaletteAction::SwitchWorkspace(index) => Some(index),
                    _ => None,
                })
                .collect();
            assert_eq!(switched, [0, 1, 3]);
        });
    }

    /// A workspace closing behind the switcher compacts the saved
    /// indices, so the index a row saved is not its identity: the merge
    /// follows the workspace's id — unique, stable across the
    /// compaction — so the survivors keep their places, their indices
    /// refreshing, and the highlight stays on the workspace the arrows
    /// picked.
    #[gpui::test]
    fn a_workspace_closing_behind_the_switcher_keeps_the_rows(cx: &mut TestAppContext) {
        let row = |id: WorkspaceId, index: usize, name: &str| WorkspaceRow {
            id,
            index,
            name: name.into(),
            tabs: 1,
            current: index == 0,
            activity: Default::default(),
        };
        // The switcher drew gamma (id 3, saved 2) first, then alpha (1,
        // 0, current) and beta (2, 1); the highlight sits on gamma.
        let (view, cx) = open(
            cx,
            Category::Workspaces,
            vec![row(3, 2, "gamma"), row(1, 0, "alpha"), row(2, 1, "beta")],
            Vec::new(),
        );
        view.update(cx, |this, cx| {
            assert_eq!(this.selected, 0);
            // Alpha's last tab exits: it closes behind the switcher and
            // the saved indices compact — beta is 0 now, gamma 1 — while
            // each survivor keeps its id.
            this.set_workspaces(vec![row(3, 1, "gamma"), row(2, 0, "beta")], cx);
            let switched: Vec<(usize, &str)> = this
                .rows
                .iter()
                .filter_map(|row| match row.action {
                    PaletteAction::SwitchWorkspace(index) => Some((index, row.title.as_str())),
                    _ => None,
                })
                .collect();
            assert_eq!(
                switched,
                [(1, "gamma"), (0, "beta")],
                "the survivors keep their places, their indices refreshing"
            );
            assert_eq!(this.rows[this.selected].workspace, Some(3));
            assert_eq!(
                this.rows[this.selected].action,
                PaletteAction::SwitchWorkspace(1),
                "the highlight stays on gamma"
            );
        });
    }

    /// Renaming in the switcher to a name another workspace has commits a
    /// unique one (`beta` → `alpha` becomes `alpha 2`), and each row is
    /// keyed by its workspace's id: the merge consumes each refreshed
    /// workspace once, so no two shown rows can claim one workspace, and
    /// the renamed row takes the name the workspace actually committed,
    /// keeping its place instead of dropping and appending as new.
    #[gpui::test]
    fn a_rename_colliding_with_another_workspace_keeps_one_row_each(cx: &mut TestAppContext) {
        let row = |index: usize, name: &str| WorkspaceRow {
            id: index as WorkspaceId + 1,
            index,
            name: name.into(),
            tabs: 1,
            current: index == 0,
            activity: Default::default(),
        };
        let (view, cx) = open(
            cx,
            Category::Workspaces,
            vec![row(0, "alpha"), row(1, "beta"), row(2, "gamma")],
            Vec::new(),
        );
        view.update_in(cx, |this, window, cx| {
            // Rename beta to "alpha": another workspace already has the
            // name, so the workspace commits "alpha 2".
            this.start_rename(2, window, cx);
            let state = this.renaming.as_ref().unwrap().input.clone();
            state.update(cx, |state, cx| state.set_value("alpha", window, cx));
            this.press_enter(window, cx);
            // What the workspace does with the committed name, before the
            // next background refresh: the row is named by the
            // workspace's id, not by the name it held.
            this.workspace_renamed(2, "alpha 2".into(), cx);
            // The committed name is already in the row, keeping its
            // place and the highlight, before any background refresh
            // carries it — the switcher heard the commit itself.
            let rows: Vec<(usize, String)> = this
                .rows
                .iter()
                .filter_map(|row| match row.action {
                    PaletteAction::SwitchWorkspace(index) => Some((index, row.title.clone())),
                    _ => None,
                })
                .collect();
            assert_eq!(
                rows,
                [
                    (0, "alpha".into()),
                    (1, "alpha 2".into()),
                    (2, "gamma".into()),
                ],
                "the committed name reached the row at once"
            );
            // The background refresh, with the committed names.
            this.set_workspaces(
                vec![row(0, "alpha"), row(1, "alpha 2"), row(2, "gamma")],
                cx,
            );
            let rows: Vec<(usize, String)> = this
                .rows
                .iter()
                .filter_map(|row| match row.action {
                    PaletteAction::SwitchWorkspace(index) => Some((index, row.title.clone())),
                    _ => None,
                })
                .collect();
            assert_eq!(
                rows,
                [
                    (0, "alpha".into()),
                    (1, "alpha 2".into()),
                    (2, "gamma".into()),
                ],
                "one row per workspace, the renamed one keeping its place"
            );
        });
    }

    /// A rename behind a search keeps the highlight on the workspace it
    /// was on: the new name may no longer match the query, so the rows
    /// after it shift up — a position kept as a number would land on
    /// another workspace and Enter would open it.
    #[gpui::test]
    fn a_rename_behind_a_search_keeps_the_highlighted_workspace(cx: &mut TestAppContext) {
        let row = |index: usize, name: &str| WorkspaceRow {
            id: index as WorkspaceId + 1,
            index,
            name: name.into(),
            tabs: 1,
            current: index == 0,
            activity: Default::default(),
        };
        let (view, cx) = open(
            cx,
            Category::Workspaces,
            vec![row(0, "oak"), row(1, "tar"), row(2, "beta")],
            Vec::new(),
        );
        // The search matches all three; the arrows highlight tar.
        search(&view, "a", cx);
        view.update(cx, |this, cx| {
            let at = this
                .rows
                .iter()
                .position(|row| row.title == "tar")
                .expect("tar matches the search");
            this.selected = at;
            // The CLI renames oak behind the switcher: its new name no
            // longer matches, so the rows after it shift up.
            this.workspace_renamed(1, "zz".into(), cx);
            assert_eq!(this.rows[this.selected].title, "tar");
            assert_eq!(
                this.rows[this.selected].action,
                PaletteAction::SwitchWorkspace(1),
                "the highlight stays on the workspace the arrows picked"
            );
        });
    }

    /// A refresh that drops a row (a workspace deleted behind the
    /// switcher) keeps the highlight on the workspace it was on: the rows
    /// after the gap shift up, so a position kept as a number would land
    /// on another workspace and Enter would open it.
    #[gpui::test]
    fn a_refresh_dropping_a_row_keeps_the_highlighted_workspace(cx: &mut TestAppContext) {
        let row = |id: WorkspaceId, index: usize, name: &str| WorkspaceRow {
            id,
            index,
            name: name.into(),
            tabs: 1,
            current: index == 0,
            activity: Default::default(),
        };
        let (view, cx) = open(
            cx,
            Category::Workspaces,
            vec![row(1, 0, "alpha"), row(2, 1, "beta"), row(3, 2, "gamma")],
            Vec::new(),
        );
        view.update(cx, |this, cx| {
            // The highlight sits on beta.
            this.selected = 1;
            // Alpha is deleted behind the switcher: its row drops and
            // the saved indices compact, the survivors keeping their ids.
            this.set_workspaces(vec![row(2, 0, "beta"), row(3, 1, "gamma")], cx);
            assert_eq!(this.rows[this.selected].title, "beta");
            assert_eq!(
                this.rows[this.selected].action,
                PaletteAction::SwitchWorkspace(0),
                "the highlight stays on the workspace the arrows picked"
            );
        });
    }

    /// A refresh that adds a workspace row (one created behind the
    /// switcher) keeps the highlight on the command the arrows picked:
    /// the rows after the workspaces shift down, so a position kept as
    /// a number would land on the new workspace and Enter would open
    /// it. Non-workspace rows are followed by their action — what a
    /// refresh that only shifts rows never changes.
    #[gpui::test]
    fn an_inserted_workspace_row_keeps_the_highlighted_command(cx: &mut TestAppContext) {
        let row = |id: WorkspaceId, index: usize, name: &str| WorkspaceRow {
            id,
            index,
            name: name.into(),
            tabs: 1,
            current: index == 0,
            activity: Default::default(),
        };
        let (view, cx) = open(
            cx,
            Category::All,
            vec![row(1, 0, "alpha"), row(2, 1, "beta")],
            Vec::new(),
        );
        let emitted: Rc<RefCell<Vec<PaletteAction>>> = Rc::default();
        let seen = emitted.clone();
        cx.update(|_, cx| {
            cx.subscribe(&view, move |_, event: &PaletteEvent, _| {
                if let PaletteEvent::Run(action) = event {
                    seen.borrow_mut().push(action.clone());
                }
            })
            .detach();
        });
        // The highlight sits on the first command after the workspaces.
        view.update(cx, |this, _| {
            this.selected = 2;
            assert!(this.rows[this.selected].workspace.is_none());
        });
        // A workspace is created behind the switcher: its row is
        // inserted before the commands, shifting them down.
        view.update(cx, |this, cx| {
            this.set_workspaces(
                vec![row(1, 0, "alpha"), row(2, 1, "beta"), row(3, 2, "gamma")],
                cx,
            );
        });
        view.update_in(cx, |this, window, cx| this.press_enter(window, cx));
        assert_eq!(
            emitted.borrow().as_slice(),
            &[PaletteAction::Agents],
            "Enter runs the command the arrows picked, not the new workspace"
        );
    }

    /// The other non-workspace rows — the browse row, a recent folder —
    /// are kept by their action through a refresh that inserts a
    /// workspace row above them, for the same reason as the commands.
    #[gpui::test]
    fn an_inserted_workspace_row_keeps_the_browse_and_recent_rows(cx: &mut TestAppContext) {
        let row = |id: WorkspaceId, index: usize, name: &str| WorkspaceRow {
            id,
            index,
            name: name.into(),
            tabs: 1,
            current: index == 0,
            activity: Default::default(),
        };
        let notes = PathBuf::from("/x/notes-app");
        let (view, cx) = open(
            cx,
            Category::Workspaces,
            vec![row(1, 0, "alpha"), row(2, 1, "beta")],
            vec![notes.clone()],
        );
        let emitted: Rc<RefCell<Vec<PaletteAction>>> = Rc::default();
        let seen = emitted.clone();
        cx.update(|_, cx| {
            cx.subscribe(&view, move |_, event: &PaletteEvent, _| {
                if let PaletteEvent::Run(action) = event {
                    seen.borrow_mut().push(action.clone());
                }
            })
            .detach();
        });
        // The highlight sits on Browse folders…, under the workspaces.
        view.update(cx, |this, _| {
            this.selected = this
                .rows
                .iter()
                .position(|row| row.action == PaletteAction::OpenExplorer)
                .expect("the browse row draws");
        });
        view.update(cx, |this, cx| {
            this.set_workspaces(
                vec![row(1, 0, "alpha"), row(2, 1, "beta"), row(3, 2, "gamma")],
                cx,
            );
        });
        view.update_in(cx, |this, window, cx| this.press_enter(window, cx));
        assert_eq!(
            emitted.borrow().as_slice(),
            &[PaletteAction::OpenExplorer],
            "Enter runs the browse row the arrows picked"
        );
        // And then on a recent folder.
        view.update(cx, |this, _| {
            this.selected = this
                .rows
                .iter()
                .position(|row| row.action == PaletteAction::OpenFolder(notes.clone()))
                .expect("the recent folder draws");
        });
        view.update(cx, |this, cx| {
            this.set_workspaces(
                vec![
                    row(1, 0, "alpha"),
                    row(2, 1, "beta"),
                    row(3, 2, "gamma"),
                    row(4, 3, "delta"),
                ],
                cx,
            );
        });
        view.update_in(cx, |this, window, cx| this.press_enter(window, cx));
        assert_eq!(
            emitted.borrow().as_slice(),
            &[
                PaletteAction::OpenExplorer,
                PaletteAction::OpenFolder(notes)
            ],
            "Enter runs the recent folder the arrows picked"
        );
    }

    /// A refresh that moves the highlighted row (a rename that matches
    /// the query better) scrolls the highlight back into view, as the
    /// arrows do: without it the highlight can sit scrolled out of
    /// view, its row having moved to the top of the list.
    #[gpui::test]
    fn a_refresh_that_moves_the_highlighted_row_scrolls_it_into_view(cx: &mut TestAppContext) {
        let row = |id: WorkspaceId, index: usize, name: &str| WorkspaceRow {
            id,
            index,
            name: name.into(),
            tabs: 1,
            current: index == 0,
            activity: Default::default(),
        };
        let (view, cx) = open(
            cx,
            Category::Workspaces,
            (0..14)
                .map(|ix| row(ix as WorkspaceId + 1, ix, &format!("xb{ix}")))
                .collect(),
            Vec::new(),
        );
        let draw = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            cx.run_until_parked();
        };
        // "b" matches every workspace (and inserts the create row);
        // the arrows walk to the last workspace, scrolling the list
        // down to it.
        search(&view, "b", cx);
        draw(cx);
        let at_last = |cx: &VisualTestContext| {
            view.read_with(cx, |this, _| this.rows[this.selected].title == "xb13")
        };
        for _ in 0..20 {
            if at_last(cx) {
                break;
            }
            cx.simulate_keystrokes("down");
            draw(cx);
        }
        assert!(at_last(cx), "the arrows reached the last workspace");
        let scrolled = view.read_with(cx, |this, _| this.scroll.offset().y);
        assert!(scrolled < px(0.), "the list scrolled down to the highlight");
        // The CLI renames xb13 to "b": a better match, so its row moves
        // to the top — and the highlight follows it there.
        view.update(cx, |this, cx| this.workspace_renamed(14, "b".into(), cx));
        draw(cx);
        view.update(cx, |this, _| {
            assert_eq!(this.selected, 0);
            assert_eq!(this.rows[this.selected].title, "b");
        });
        assert_eq!(
            view.read_with(cx, |this, _| this.scroll.offset().y),
            px(0.),
            "the restored highlight is scrolled back into view"
        );
    }

    /// The details of the rows that run `action`.
    fn details(
        view: &Entity<PaletteView>,
        cx: &VisualTestContext,
        action: &PaletteAction,
    ) -> Vec<String> {
        view.read_with(cx, |this, _| {
            this.rows
                .iter()
                .filter(|row| row.action == *action)
                .map(|row| row.detail.clone())
                .collect()
        })
    }

    /// Making a workspace from a folder is the folder explorer (⌘O), the
    /// same as Browse folders: one row opens it, typed query or not, and
    /// none opens the system's folder dialog. A typed name still offers a
    /// workspace by that name in the current folder.
    #[gpui::test]
    fn a_workspace_from_a_folder_opens_the_explorer(cx: &mut TestAppContext) {
        let (view, cx) = workspaces(cx);
        for query in ["", "notes"] {
            view.update_in(cx, |this, window, cx| {
                this.query
                    .update(cx, |state, cx| state.set_value(query, window, cx));
                this.refresh_rows(cx);
            });
            let rows = titled(&view, cx);
            let explorer: Vec<_> = rows
                .iter()
                .filter(|(_, action)| *action == PaletteAction::OpenExplorer)
                .map(|(title, _)| title.as_str())
                .collect();
            assert_eq!(explorer, ["Browse folders…"], "query {query:?}");
            assert!(
                !rows
                    .iter()
                    .any(|(title, _)| title == "Create workspace from folder…"),
                "query {query:?}: {rows:?}"
            );
            let named = rows
                .iter()
                .any(|(title, _)| title == "Create workspace \u{201c}notes\u{201d}");
            assert_eq!(named, !query.is_empty(), "query {query:?}");
        }
    }

    /// Browse folders names the explorer's keys bound right now, none while
    /// nothing runs it.
    #[gpui::test]
    fn browse_folders_names_the_explorers_live_keys(cx: &mut TestAppContext) {
        let (view, cx) = workspaces(cx);
        let detail = "Open or create a workspace in any folder";
        assert_eq!(details(&view, cx, &PaletteAction::OpenExplorer), [detail]);
        cx.update(|_, cx| {
            cx.bind_keys([KeyBinding::new(
                "ctrl-alt-o",
                crate::features::workspace::OpenExplorer,
                None,
            )])
        });
        view.update(cx, |this, cx| this.refresh_rows(cx));
        let keys = if cfg!(target_os = "macos") {
            "⌃⌥O"
        } else {
            "Ctrl+Alt+O"
        };
        assert_eq!(
            details(&view, cx, &PaletteAction::OpenExplorer),
            [format!("{detail} ({keys})")]
        );
    }

    /// A background refresh that leaves the highlighted row where the
    /// rebuild draws it must not touch the list's scroll: a list the
    /// wheel scrolled away from the highlight stays where the user
    /// left it, instead of snapping back on every agent activity — the
    /// highlight is only scrolled back into view when its row moved
    /// (the rename test above), as the arrows do.
    #[gpui::test]
    fn a_refresh_that_keeps_the_highlighted_row_leaves_the_scroll_alone(cx: &mut TestAppContext) {
        let row = |ix: usize, working: usize| WorkspaceRow {
            id: ix as WorkspaceId + 1,
            index: ix,
            name: format!("xb{ix}"),
            tabs: 1,
            current: ix == 0,
            activity: Activity {
                working,
                needs_you: 0,
                done: 0,
            },
        };
        let (view, cx) = open(
            cx,
            Category::Workspaces,
            (0..14).map(|ix| row(ix, 0)).collect(),
            Vec::new(),
        );
        cx.simulate_resize(size(px(1024.), px(768.)));
        let draw = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            cx.run_until_parked();
        };
        draw(cx);
        // "b" matches every workspace (and inserts the create row);
        // the arrows walk to the last workspace, scrolling the list
        // down to it.
        search(&view, "b", cx);
        draw(cx);
        let at_last = |cx: &VisualTestContext| {
            view.read_with(cx, |this, _| this.rows[this.selected].title == "xb13")
        };
        for _ in 0..20 {
            if at_last(cx) {
                break;
            }
            cx.simulate_keystrokes("down");
            draw(cx);
        }
        assert!(at_last(cx), "the arrows reached the last workspace");
        // The wheel scrolls the list back up, away from the highlight.
        let before = view.read_with(cx, |this, _| this.scroll.offset().y);
        assert!(
            before < px(0.),
            "the list is scrolled down to the highlight"
        );
        cx.update(|window, cx| {
            window.dispatch_event(
                ScrollEvent {
                    position: point(px(512.), px(384.)),
                    delta: ScrollDelta::Pixels(point(px(0.), px(240.))),
                    modifiers: Default::default(),
                    touch_phase: TouchPhase::Moved,
                    source: ScrollSource::Pointer,
                }
                .to_platform_input(),
                cx,
            );
        });
        cx.run_until_parked();
        draw(cx);
        let wheeled = view.read_with(cx, |this, _| this.scroll.offset().y);
        assert!(
            wheeled > before,
            "the wheel scrolled the list up, away from the highlight"
        );
        // An agent in the highlighted workspace starts behind the
        // switcher: the refresh changes the row's activity badge, not
        // its place in the list.
        view.update(cx, |this, cx| {
            this.set_workspaces(
                (0..14)
                    .map(|ix| row(ix, if ix == 13 { 1 } else { 0 }))
                    .collect(),
                cx,
            );
        });
        draw(cx);
        view.update(cx, |this, _| {
            assert_eq!(
                this.rows[this.selected].title, "xb13",
                "the highlight kept its workspace"
            );
        });
        assert_eq!(
            view.read_with(cx, |this, _| this.scroll.offset().y),
            wheeled,
            "the refresh left the wheel's scroll alone"
        );
    }

    /// A workspace deleted above the last row shrinks the list, and the
    /// rebuild clamps the highlight to the new last row
    /// ([`PaletteView::refresh_rows`]) before the restore runs — the
    /// very row the highlight sits on, which moved up a place with the
    /// deletion, resolves at that clamped index: the row did move, so
    /// the restore must scroll it back into view as any moved row is
    /// ([`PaletteView::restore_picked`]), instead of trusting the
    /// clamped position and leaving the highlight off-screen.
    #[gpui::test]
    fn a_refresh_that_clamps_the_highlighted_row_scrolls_it_back_into_view(
        cx: &mut TestAppContext,
    ) {
        let row = |ix: usize| WorkspaceRow {
            id: ix as WorkspaceId + 1,
            index: ix,
            name: format!("xb{ix}"),
            tabs: 1,
            current: ix == 0,
            activity: Activity {
                working: 0,
                needs_you: 0,
                done: 0,
            },
        };
        let (view, cx) = open(
            cx,
            Category::Workspaces,
            (0..14).map(row).collect(),
            Vec::new(),
        );
        cx.simulate_resize(size(px(1024.), px(768.)));
        let draw = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            cx.run_until_parked();
        };
        draw(cx);
        // "b" matches every workspace (and inserts the create row);
        // the arrows walk to the last row: Browse folders, under the
        // last workspace.
        search(&view, "b", cx);
        draw(cx);
        let at_browse = |cx: &VisualTestContext| {
            view.read_with(cx, |this, _| {
                this.rows[this.selected].action == PaletteAction::OpenExplorer
            })
        };
        for _ in 0..20 {
            if at_browse(cx) {
                break;
            }
            cx.simulate_keystrokes("down");
            draw(cx);
        }
        assert!(at_browse(cx), "the arrows reached the last row");
        let before = view.read_with(cx, |this, _| this.scroll.offset().y);
        assert!(
            before < px(0.),
            "the list is scrolled down to the highlight"
        );
        // The wheel scrolls the list back up, away from the highlight.
        cx.update(|window, cx| {
            window.dispatch_event(
                ScrollEvent {
                    position: point(px(512.), px(384.)),
                    delta: ScrollDelta::Pixels(point(px(0.), px(240.))),
                    modifiers: Default::default(),
                    touch_phase: TouchPhase::Moved,
                    source: ScrollSource::Pointer,
                }
                .to_platform_input(),
                cx,
            );
        });
        cx.run_until_parked();
        draw(cx);
        let wheeled = view.read_with(cx, |this, _| this.scroll.offset().y);
        assert!(
            wheeled > before,
            "the wheel scrolled the list up, away from the highlight"
        );
        // xb5, above the highlighted last row, is deleted behind the
        // switcher: the rows shrink by one and the rebuild clamps the
        // highlight to the new last row — the same Browse row, one
        // place up.
        view.update(cx, |this, cx| {
            this.set_workspaces((0..14).filter(|ix| *ix != 5).map(row).collect(), cx);
        });
        draw(cx);
        view.update(cx, |this, _| {
            assert_eq!(
                this.rows[this.selected].action,
                PaletteAction::OpenExplorer,
                "the highlight kept its row"
            );
            assert_eq!(
                this.selected,
                this.rows.len() - 1,
                "the highlight sits on the new last row"
            );
        });
        assert!(
            view.read_with(cx, |this, _| this.scroll.offset().y) < wheeled,
            "the clamped highlight scrolled back into view"
        );
    }

    /// Actions repeat among the switcher's rows — `/gentle:mode` and
    /// `/gentle:yolo` both open the permission screen, and the app's
    /// own rows count their twins too — so a background refresh must
    /// keep the highlight on the twin row the arrows picked instead of
    /// throwing it back to the first row sharing the action.
    #[gpui::test]
    fn a_refresh_keeps_the_highlight_on_the_twin_row_it_picked(cx: &mut TestAppContext) {
        let slash = |name: &str| gentle_core::commands::SlashCommand {
            name: name.into(),
            description: "Picker".into(),
            terminal: true,
            pending: false,
            source: None,
        };
        cx.update(gpui_kit::init);
        let input = PaletteInput {
            tabs: Vec::new(),
            commands: vec![slash("gentle:mode"), slash("gentle:yolo")],
            workspaces: Vec::new(),
            recent: Task::ready(Vec::new()),
            root: std::env::temp_dir(),
            create_root: std::env::temp_dir(),
            category: Category::Commands,
            tab_layout: TabLayout::Horizontal,
            browser_card: None,
        };
        let (view, cx) = cx.add_window_view(|window, cx| PaletteView::new(input, window, cx));
        search(&view, "gentle:", cx);
        let at = |title: &str, cx: &VisualTestContext| {
            view.read_with(cx, |this, _| {
                this.rows.iter().position(|row| row.title == title)
            })
            .unwrap_or_else(|| panic!("{title} is drawn"))
        };
        let (mode, yolo) = (at("/gentle:mode", cx), at("/gentle:yolo", cx));
        view.update(cx, |this, _| {
            // The premise: two rows, one action.
            assert_eq!(
                this.rows[mode].action,
                PaletteAction::Screen(Screen::Permission)
            );
            assert_eq!(this.rows[yolo].action, this.rows[mode].action);
            assert!(mode < yolo);
            this.selected = yolo;
        });
        // A background refresh (an agent's chrome changed) rebuilds the
        // rows without moving them.
        view.update(cx, |this, cx| this.set_workspaces(Vec::new(), cx));
        view.update(cx, |this, _| {
            assert_eq!(
                this.selected, yolo,
                "the highlight stayed on the twin row it picked"
            );
            assert_eq!(this.rows[this.selected].title, "/gentle:yolo");
        });
    }
}
