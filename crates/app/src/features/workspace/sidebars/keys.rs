//! The tab sidebar from the keyboard: "Browse tabs" highlights the shown
//! tab, the arrows move the highlight through the tabs on screen without
//! opening them, Enter opens one and Esc gives focus back. Nothing here
//! changes a saved preference (tab placement, rail, folded workspaces).

use std::cell::{Cell, RefCell};

use super::machines::Detached;
use super::*;
use crate::features::palette::TabRow;
use crate::features::remote::{OpenSession, SessionRef, StartTerminal};
use gentle_core::remote_machines::{Placement, THIS_MACHINE};

/// One actionable row of the expanded navigator, in the order it is drawn.
/// The keyboard highlight names a row by [`NavRow::key`], so a row that
/// stays on screen keeps the highlight when other rows come and go.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in super::super) enum NavRow {
    CommandCenter,
    ProjectGroup {
        name: String,
    },
    Workspace {
        index: usize,
        id: u64,
    },
    Tab {
        id: usize,
    },
    Split {
        tab: usize,
        pane: Option<PaneId>,
        index: usize,
    },
    Session {
        at: SessionRef,
    },
    RemoteFolder {
        key: String,
    },
    Machine {
        fingerprint: String,
    },
    MachineSpace {
        machine: String,
        root: String,
    },
    OpenTerminal {
        pane: PaneId,
    },
    DetachedTerminal {
        machine: String,
        terminal: String,
    },
    Bot {
        target: String,
        bot: String,
    },
    Assignment {
        target: String,
        bot: String,
        assignment: String,
    },
    ShowAll {
        target: String,
        bot: String,
    },
    NewAssignment {
        target: String,
        bot: String,
    },
    BotRetry {
        target: String,
    },
    AssignmentRetry {
        target: String,
        bot: String,
    },
}

impl NavRow {
    /// A stable identity for the row across renders.
    pub(in super::super) fn key(&self) -> String {
        match self {
            NavRow::CommandCenter => "command-center".into(),
            NavRow::ProjectGroup { name } => format!("group:{name}"),
            // The workspace's own id, not its place: a drag that reorders
            // workspaces keeps the highlight on the workspace it was on.
            NavRow::Workspace { id, .. } => format!("workspace:{id}"),
            NavRow::Tab { id } => format!("tab:{id}"),
            // A built split is its pane, which keeps its identity when an
            // earlier pane closes; an unbuilt one has only its place.
            NavRow::Split { tab, pane, index } => match pane {
                Some(pane) => format!("split:{tab}:pane:{pane}"),
                None => format!("split:{tab}:at:{index}"),
            },
            NavRow::Session { at } => format!("session:{}\u{1}{}", at.machine, at.session),
            NavRow::RemoteFolder { key } => format!("folder:{key}"),
            NavRow::Machine { fingerprint } => format!("machine:{fingerprint}"),
            NavRow::MachineSpace { machine, root } => {
                format!("machine-space:{machine}\u{1}{root}")
            }
            NavRow::OpenTerminal { pane } => format!("open-terminal:{pane}"),
            NavRow::DetachedTerminal { machine, terminal } => {
                format!("detached-terminal:{machine}\u{1}{terminal}")
            }
            NavRow::Bot { target, bot } => format!("bot:{target}:{bot}"),
            NavRow::Assignment {
                target,
                bot,
                assignment,
            } => {
                format!("assignment:{target}:{bot}:{assignment}")
            }
            NavRow::ShowAll { target, bot } => format!("all:{target}:{bot}"),
            NavRow::NewAssignment { target, bot } => format!("new:{target}:{bot}"),
            NavRow::BotRetry { target } => format!("bot-retry:{target}"),
            NavRow::AssignmentRetry { target, bot } => {
                format!("assignment-retry:{target}:{bot}")
            }
        }
    }
}

actions!(
    tab_list,
    [
        SelectNext,
        SelectPrev,
        SelectFirst,
        SelectLast,
        Open,
        Cancel
    ]
);

/// Arrows, Enter and Esc always work; j/k/gg/G only with the Vim keys on.
pub fn bind_keys(cx: &mut App) {
    let ctx = Some("GentleTabList && !Input");
    let vim = Some("GentleTabList && vim && !Input");
    cx.bind_keys([
        KeyBinding::new("up", SelectPrev, ctx),
        KeyBinding::new("down", SelectNext, ctx),
        KeyBinding::new("enter", Open, ctx),
        KeyBinding::new("escape", Cancel, ctx),
        KeyBinding::new("k", SelectPrev, vim),
        KeyBinding::new("j", SelectNext, vim),
        KeyBinding::new("g g", SelectFirst, vim),
        KeyBinding::new("shift-g", SelectLast, vim),
    ]);
}

pub(in super::super) struct TabList {
    focus: FocusHandle,
    /// The list's scroll, which its scrollbar in the sidebar tracks too.
    pub(super) scroll: ScrollHandle,
    /// While browsing: the highlighted row's key, and where focus was.
    browsing: Option<(Option<String>, Option<FocusHandle>)>,
    /// Where the highlighted row last sat, for when it disappears.
    highlight_ix: Option<usize>,
    /// The row keys as they were last settled, so a row that disappears can
    /// hand the highlight to the nearest one that is still there.
    last_rows: RefCell<Vec<String>>,
    /// Groups folded from the header while browsing: an explicit fold wins
    /// over the automatic expansion of the group holding the shown
    /// workspace, and is forgotten when browsing ends.
    folded_groups: RefCell<Vec<String>>,
    /// The highlight moved: scroll it into view when it is next laid out.
    reveal: Rc<Cell<bool>>,
    /// Each workspace's own tab list, which scrolls inside the Accordion
    /// once it is taller than its share.
    groups: RefCell<HashMap<usize, ScrollHandle>>,
    /// The horizontal tab strip's scroll.
    pub(in super::super) strip: ScrollHandle,
    /// The compact rail's scroll.
    pub(super) rail: ScrollHandle,
    /// Whether the last drawn navigator was the compact rail.
    pub(super) rail_shown: Cell<bool>,
    /// Where each tab row was last drawn, by tab id.
    rows: Rc<RefCell<HashMap<usize, Bounds<Pixels>>>>,
    /// Rows to keep in place while tabs change place, at most one per
    /// scrolling list ([`Workspace::anchor_tab_rows`]).
    anchor: Rc<RefCell<Vec<Anchor>>>,
    /// A tab was opened from the keyboard: scroll the horizontal strip to it.
    reveal_strip: Rc<Cell<bool>>,
}

/// The lists that draw tab rows and can keep one in place.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(in super::super) enum TabListKind {
    /// The horizontal strip in the title bar.
    Strip,
    /// The expanded navigator's rows.
    Accordion,
    /// The compact rail's tiles.
    Rail,
}

/// The first row in view of a scrolled list, and where it was, before
/// another tab moved: the list scrolls back under it once it is drawn.
struct Anchor {
    id: usize,
    /// Which list measured it: only a row of that list moves it back.
    kind: TabListKind,
    /// The workspace whose own Accordion list it is; `None` for a list
    /// shared by every workspace.
    group: Option<usize>,
    /// A frame was drawn since it was set: one more without its row and
    /// it is dropped, so it never scrolls a list it didn't measure.
    seen: bool,
    list: ScrollHandle,
    horizontal: bool,
    at: Pixels,
}

impl TabList {
    pub(in super::super) fn new(cx: &App) -> Self {
        Self {
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            browsing: None,
            highlight_ix: None,
            last_rows: Default::default(),
            folded_groups: Default::default(),
            reveal: Default::default(),
            groups: Default::default(),
            strip: ScrollHandle::new(),
            rail: ScrollHandle::new(),
            rail_shown: Cell::new(false),
            rows: Default::default(),
            anchor: Default::default(),
            reveal_strip: Default::default(),
        }
    }

    /// Workspace `space`'s own tab list scroll.
    pub(super) fn group_scroll(&self, space: usize) -> ScrollHandle {
        self.groups.borrow_mut().entry(space).or_default().clone()
    }

    pub(super) fn browsing(&self) -> bool {
        self.browsing.is_some()
    }

    fn highlighted_key(&self) -> Option<&str> {
        self.browsing.as_ref().and_then(|(row, _)| row.as_deref())
    }

    fn highlighted(&self) -> Option<String> {
        self.highlighted_key().map(str::to_owned)
    }
}

/// The nearest row still on screen to where the highlight last sat: the
/// rows are read outwards from that place in the order they had before, so
/// a search that hides the rows above the highlight lands beside it instead
/// of keeping the old index into a shorter list.
fn nearest_survivor(previous: &[String], at: usize, now: &[String]) -> Option<usize> {
    if previous.is_empty() || now.is_empty() {
        return None;
    }
    let at = at.min(previous.len() - 1);
    for step in 0..previous.len() {
        for candidate in [at.checked_sub(step), at.checked_add(step)]
            .into_iter()
            .flatten()
        {
            let Some(key) = previous.get(candidate) else {
                continue;
            };
            if let Some(ix) = now.iter().position(|row| row == key) {
                return Some(ix);
            }
        }
    }
    None
}

impl Workspace {
    /// The tab sidebar takes the keyboard. With horizontal tabs, the rail or
    /// no room for the panel there is no list to browse: the palette lists
    /// the tabs instead.
    pub(in super::super) fn on_browse_tabs(
        &mut self,
        _: &BrowseTabs,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let scale = f32::from(window.rem_size()) / 16.;
        let width = f32::from(window.viewport_size().width) / scale;
        let layout = self
            .responsive_plan(width, scale, std::time::Instant::now(), cx)
            .layout;
        // Whatever covers the window ends browsing on the next render
        // (`sync_tab_list`), so the palette lists the tabs then too.
        let agents_session = self.overlay.is_none() && self.agents_overlay_session(cx).is_some();
        let listed = !self.covered(agents_session, window, cx)
            && self.tab_layout == TabLayout::Vertical
            && self.navigation_visible()
            && !layout.compact
            && layout.tabs.0 > 0.;
        if !listed {
            self.open_palette(Category::Tabs, window, cx);
            return;
        }
        if self.tab_list.browsing() {
            return;
        }
        let back = window.focused(cx);
        self.tab_list.browsing = Some((None, back));
        let rows = self.navigable_rows(cx);
        let shown_tab = self.tab().map(|tab| tab.id);
        let start = rows
            .iter()
            .position(|row| matches!(row, NavRow::Tab { id } if Some(*id) == shown_tab))
            .or_else(|| {
                rows.iter().position(
                    |row| matches!(row, NavRow::Workspace { index, .. } if *index == self.current),
                )
            })
            .or_else(|| (!rows.is_empty()).then_some(0));
        let key = start.map(|ix| rows[ix].key());
        self.highlight_row(key, start, cx);
        self.tab_list.focus.focus(window, cx);
    }

    /// Every actionable row of the expanded navigator, in drawn order.
    pub(super) fn navigable_rows(&self, cx: &App) -> Vec<NavRow> {
        let searching = self.searching(cx);
        let query = self.tab_search.read(cx).value().trim().to_lowercase();
        let detached = self.detached_sessions(cx);
        let mut spaces = self.sidebar_spaces(cx);
        for space in &mut spaces {
            space.tabs = self.accordion_tab_count(space.index, cx);
        }
        let mut rows = vec![NavRow::CommandCenter];
        let sections = self.sidebar_project_sections();
        for section in &sections {
            let members = self.section_members(section, searching);
            let listed = members
                .iter()
                .filter_map(|&index| {
                    let space = &spaces[index];
                    let tabs = self.accordion_tabs(index, cx);
                    let named = space.name.to_lowercase().contains(&query);
                    let sessions: Vec<&Detached> = detached
                        .iter()
                        .filter(|d| d.placement == Placement::Workspace(index))
                        .filter(|d| {
                            !searching || named || d.at.title.to_lowercase().contains(&query)
                        })
                        .collect();
                    (!searching || !tabs.is_empty() || !sessions.is_empty() || named)
                        .then_some((space, tabs, sessions))
                })
                .collect::<Vec<_>>();
            // A project group's header is drawn (and folds on click) before
            // its workspaces, so it is a row the keyboard reaches too.
            if let ProjectSection::Group { name, .. } = section
                && (!searching || !listed.is_empty())
            {
                rows.push(NavRow::ProjectGroup {
                    name: name.to_string(),
                });
            }
            for (space, tabs, sessions) in listed {
                rows.push(NavRow::Workspace {
                    index: space.index,
                    id: space.id,
                });
                let open = searching || self.sidebar_space_listed(space.index);
                if !open {
                    continue;
                }
                for tab in &tabs {
                    rows.push(NavRow::Tab { id: tab.id });
                    if tab.panes > 1 {
                        rows.extend(self.split_nav_rows(tab, cx));
                    }
                }
                for session in sessions {
                    rows.push(NavRow::Session {
                        at: session.at.clone(),
                    });
                }
            }
        }
        for d in detached
            .iter()
            .filter(|d| d.placement == Placement::Elsewhere)
            .filter(|d| query.is_empty() || d.at.title.to_lowercase().contains(&query))
        {
            rows.push(NavRow::Session { at: d.at.clone() });
        }
        rows.extend(self.bots_nav_rows(THIS_MACHINE, &query, cx));
        rows.extend(self.machines_nav_rows(cx));
        rows
    }

    /// The split pane rows under a tab, as [`Self::split_sidebar_rows`] draws them.
    fn split_nav_rows(&self, tab: &TabEntry, cx: &App) -> Vec<NavRow> {
        let state = &self.spaces[tab.space].tabs[tab.index].state;
        let panes: Vec<Option<PaneId>> = match state {
            TabState::Built { tree, .. } => tree
                .leaves()
                .into_iter()
                .filter_map(|id| self.panes.contains_key(&id).then_some(Some(id)))
                .collect(),
            TabState::Unbuilt(saved) => saved.layout.leaves().iter().map(|_| None).collect(),
        };
        let _ = cx;
        panes
            .into_iter()
            .enumerate()
            .map(|(index, pane)| NavRow::Split {
                tab: tab.id,
                pane,
                index,
            })
            .collect()
    }

    /// The workspaces a sidebar section draws. A folded group still draws
    /// the shown workspace while its tabs are browsed, so the highlight can
    /// start on the visible tab.
    pub(super) fn section_members<'a>(
        &self,
        section: &'a ProjectSection<'_>,
        searching: bool,
    ) -> &'a [usize] {
        let browsing_current = self.tab_list.browsing()
            && !self.folded_while_browsing(section)
            && section.visible_members(&[], true).contains(&self.current);
        section.visible_members(
            &self.collapsed_project_groups,
            searching || browsing_current,
        )
    }

    /// Whether the person folded this group from its header while browsing:
    /// that fold hides its members, even the shown workspace's.
    fn folded_while_browsing(&self, section: &ProjectSection<'_>) -> bool {
        match section {
            ProjectSection::Group { name, .. } => self
                .tab_list
                .folded_groups
                .borrow()
                .iter()
                .any(|folded| folded == name),
            ProjectSection::Workspace(_) => false,
        }
    }

    /// Whether a workspace's tabs are drawn: it is open, or it is the shown
    /// one, folded, while its tabs are browsed.
    pub(super) fn sidebar_space_listed(&self, index: usize) -> bool {
        self.sidebar_space_open(index) || (self.tab_list.browsing() && index == self.current)
    }

    fn highlight_row(&mut self, key: Option<String>, ix: Option<usize>, cx: &mut Context<Self>) {
        if let Some((row, _)) = &mut self.tab_list.browsing {
            *row = key;
            self.tab_list.highlight_ix = ix;
            self.tab_list.reveal.set(true);
            cx.notify();
        }
    }

    /// Every navigable row can be highlighted, so `step` gets the highlighted
    /// position and the last one, and clamps at the ends.
    fn move_highlight(
        &mut self,
        step: impl Fn(Option<usize>, usize) -> usize,
        cx: &mut Context<Self>,
    ) {
        let rows = self.navigable_rows(cx);
        let at = self.tab_list.highlighted();
        let at = at
            .as_deref()
            .and_then(|key| rows.iter().position(|row| row.key() == key));
        let next = rows.len().checked_sub(1).map(|last| {
            let ix = step(at, last);
            (rows[ix].key(), ix)
        });
        match next {
            Some((key, ix)) => self.highlight_row(Some(key), Some(ix), cx),
            None => self.highlight_row(None, None, cx),
        }
    }

    /// When the highlighted row disappears (a fold, a search), keep the
    /// keyboard on the nearest row left, else the shown tab or workspace.
    fn settle_highlight(&mut self, cx: &App) {
        if self.tab_list.browsing.is_none() {
            return;
        }
        let Some(current) = self.tab_list.highlighted() else {
            return;
        };
        let rows = self.navigable_rows(cx);
        let keys: Vec<String> = rows.iter().map(NavRow::key).collect();
        if let Some(ix) = keys.iter().position(|key| *key == current) {
            self.tab_list.highlight_ix = Some(ix);
            *self.tab_list.last_rows.borrow_mut() = keys;
            return;
        }
        let next_ix = self
            .tab_list
            .highlight_ix
            .and_then(|at| nearest_survivor(&self.tab_list.last_rows.borrow(), at, &keys))
            .or_else(|| {
                let shown = self.tab().map(|tab| tab.id);
                rows.iter()
                    .position(|row| matches!(row, NavRow::Tab { id } if Some(*id) == shown))
                    .or_else(|| {
                        rows.iter().position(|row| {
                            matches!(row, NavRow::Workspace { index, .. } if *index == self.current)
                        })
                    })
                    .or_else(|| (!rows.is_empty()).then_some(0))
            });
        let next = next_ix.and_then(|ix| keys.get(ix).cloned());
        if let Some((row, _)) = &mut self.tab_list.browsing {
            *row = next;
            self.tab_list.highlight_ix = next_ix;
            self.tab_list.reveal.set(true);
        }
        *self.tab_list.last_rows.borrow_mut() = keys;
    }

    fn open_highlighted(&mut self, _: &Open, window: &mut Window, cx: &mut Context<Self>) {
        let Some(key) = self.tab_list.highlighted() else {
            return;
        };
        let Some(row) = self
            .navigable_rows(cx)
            .into_iter()
            .find(|row| row.key() == key)
        else {
            self.settle_highlight(cx);
            return;
        };
        match row {
            NavRow::CommandCenter => {
                // Browsing ends first: show_command_center remembers where
                // focus came from, and it should be the pane, not this list.
                self.cancel_browsing(&Cancel, window, cx);
                self.show_command_center(window, cx);
            }
            NavRow::ProjectGroup { name } => {
                // Enter folds and unfolds the group, as a click on its header
                // does; a search keeps every group open whatever its fold. A
                // fold made here holds while browsing, over the group the
                // shown workspace would otherwise keep open.
                if !self.searching(cx) {
                    self.toggle_sidebar_project(&name, cx);
                    let folded = self.collapsed_project_groups.contains(&name);
                    let mut explicit = self.tab_list.folded_groups.borrow_mut();
                    explicit.retain(|entry| *entry != name);
                    if folded {
                        explicit.push(name);
                    }
                }
            }
            NavRow::Workspace { index, .. } => self.select_workspace(index, window, cx),
            NavRow::Tab { id } => {
                self.tab_list.browsing = None;
                self.tab_list.highlight_ix = None;
                self.tab_list.folded_groups.borrow_mut().clear();
                self.go_to_tab(id, window, cx);
            }
            NavRow::Split { tab, pane, index } => {
                self.activate_split_row(tab, index, pane, window, cx);
            }
            NavRow::Session { at } => {
                self.on_open_remote_session(&OpenSession(at), window, cx);
            }
            NavRow::RemoteFolder { key } => {
                if !self.searching(cx) {
                    if !self.remote_closed.remove(&key) {
                        self.remote_closed.insert(key);
                    }
                    cx.notify();
                }
            }
            NavRow::Machine { fingerprint } => {
                // Enter folds and unfolds the machine, as its chevron does; a
                // search keeps every machine open whatever its fold.
                if !self.searching(cx) {
                    let open = !self.machine_spaces.folded.contains(&fingerprint);
                    self.fold_machines(std::slice::from_ref(&fingerprint), open, cx);
                }
            }
            NavRow::MachineSpace { machine, root } => {
                self.activate_machine_space_row(&machine, &root, cx);
            }
            NavRow::OpenTerminal { pane } => {
                self.activate_open_terminal_row(pane, window, cx);
            }
            NavRow::DetachedTerminal { machine, terminal } => {
                self.open_relay_terminal(
                    &machine,
                    StartTerminal::Attach(terminal),
                    None,
                    window,
                    cx,
                );
            }
            NavRow::Bot { target, bot } => {
                self.toggle_bot(&(target, bot), cx);
            }
            NavRow::Assignment {
                target,
                bot,
                assignment,
            } => {
                self.activate_assignment(&(target, bot), &assignment, window, cx);
            }
            NavRow::ShowAll { target, bot } => {
                self.bots.show_all.insert((target, bot));
                cx.notify();
            }
            NavRow::BotRetry { target } => {
                crate::features::remote::refresh_bots(&target, cx);
            }
            NavRow::AssignmentRetry { target, bot } => {
                crate::features::remote::refresh_assignments(&target, &bot, cx);
            }
            NavRow::NewAssignment { target, bot } => {
                let key = (target, bot);
                let can = crate::features::bots::machine(&key.0, cx)
                    .is_some_and(|m| m.assignments_online());
                if can {
                    self.open_composer(&key, window, cx);
                }
            }
        }
        if self.tab_list.browsing() {
            self.settle_highlight(cx);
        }
    }

    /// Show a tab of any workspace. Nothing happens when it closed meanwhile.
    pub(in super::super) fn go_to_tab(
        &mut self,
        id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let found = self.spaces.iter().enumerate().find_map(|(space, s)| {
            let index = s.tabs.iter().position(|tab| tab.id == id)?;
            Some((space, index))
        });
        let Some((space, index)) = found else {
            return;
        };
        if space == self.current {
            self.activate(index, window, cx);
        } else {
            // Its active tab first, so only that one is built.
            self.spaces[space].active = index;
            self.switch_workspace(space, window, cx);
        }
    }

    /// Every workspace's tabs, for the palette, then this machine's
    /// sessions no tab holds, under the workspace the sidebar lists them in.
    pub(in super::super) fn palette_tabs(&self, cx: &App) -> Vec<TabRow> {
        let tabs = self
            .workspace_sidebar_order()
            .into_iter()
            .flat_map(|space| self.sidebar_tabs(space, cx))
            .map(|tab| TabRow {
                id: tab.id,
                title: tab.title.to_string(),
                workspace: self.spaces[tab.space].name.clone(),
                icon: tab.kind.icon(),
                current: tab.shown,
                detached: None,
            });
        let detached = self.detached_sessions(cx).into_iter().map(|d| TabRow {
            id: 0,
            title: d.at.title.clone(),
            workspace: match d.placement {
                gentle_core::remote_machines::Placement::Workspace(index) => {
                    self.spaces[index].name.clone()
                }
                _ => language::text(cx, "workspace.sidebar.other_folders"),
            },
            icon: IconName::Unlink,
            current: false,
            detached: Some(d.at),
        });
        tabs.chain(detached).collect()
    }

    fn cancel_browsing(&mut self, _: &Cancel, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((_, back)) = self.tab_list.browsing.take() {
            self.tab_list.highlight_ix = None;
            self.tab_list.folded_groups.borrow_mut().clear();
            match back {
                Some(back) => back.focus(window, cx),
                None => self.focus_active(window, cx),
            }
            cx.notify();
        }
    }

    /// Browsing lasts while the list is drawn and holds the keyboard (the
    /// leader borrows it). Called on every render.
    pub(in super::super) fn sync_tab_list(
        &mut self,
        drawn: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.tab_list.browsing() || (drawn && self.leader.is_some()) {
            return;
        }
        if !self.tab_list.focus.is_focused(window) {
            self.tab_list.browsing = None;
            self.tab_list.highlight_ix = None;
            self.tab_list.folded_groups.borrow_mut().clear();
        } else if !drawn {
            self.cancel_browsing(&Cancel, window, cx);
        } else {
            self.settle_highlight(cx);
        }
    }

    /// The list's keyboard, only while browsing: a click on it at any other
    /// time must not take focus from the pane.
    pub(super) fn tab_list_keys(
        &self,
        list: Stateful<Div>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let list = list.track_scroll(&self.tab_list.scroll);
        if !self.tab_list.browsing() {
            return list;
        }
        list.track_focus(&self.tab_list.focus)
            .key_context(if crate::shared::vim_keys::enabled(cx) {
                "GentleTabList vim"
            } else {
                "GentleTabList"
            })
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| {
                this.move_highlight(|at, last| at.map_or(0, |ix| (ix + 1).min(last)), cx)
            }))
            .on_action(cx.listener(|this, _: &SelectPrev, _, cx| {
                this.move_highlight(|at, last| at.map_or(last, |ix| ix.saturating_sub(1)), cx)
            }))
            .on_action(
                cx.listener(|this, _: &SelectFirst, _, cx| this.move_highlight(|_, _| 0, cx)),
            )
            .on_action(
                cx.listener(|this, _: &SelectLast, _, cx| this.move_highlight(|_, last| last, cx)),
            )
            .on_action(cx.listener(Self::open_highlighted))
            .on_action(cx.listener(Self::cancel_browsing))
    }

    pub(in super::super) fn is_nav_highlighted(&self, key: &str) -> bool {
        self.tab_list.highlighted_key() == Some(key)
    }

    pub(super) fn is_tab_highlighted(&self, id: usize) -> bool {
        self.is_nav_highlighted(&NavRow::Tab { id }.key())
    }

    /// An invisible layer over the highlighted row that scrolls the list just
    /// enough to show it, once per move (the wheel stays free after that).
    /// Measures a tab row (or horizontal tab) where it is drawn and, when it
    /// is the anchor, scrolls its list so it stays where it was.
    pub(in super::super) fn track_tab_row(&self, id: usize, kind: TabListKind) -> impl IntoElement {
        let (rows, anchor) = (self.tab_list.rows.clone(), self.tab_list.anchor.clone());
        canvas(
            move |bounds, window, _| {
                rows.borrow_mut().insert(id, bounds);
                let mut anchors = anchor.borrow_mut();
                let Some(at) = anchors.iter().position(|k| k.id == id && k.kind == kind) else {
                    return;
                };
                let kept = anchors.remove(at);
                let by = if kept.horizontal {
                    kept.at - bounds.origin.x
                } else {
                    kept.at - bounds.origin.y
                };
                if by == px(0.) {
                    return;
                }
                let mut offset = kept.list.offset();
                if kept.horizontal {
                    offset.x += by;
                } else {
                    offset.y += by;
                }
                kept.list.set_offset(offset);
                window.on_next_frame(|window, _| window.refresh());
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
    }

    /// Called at the start of every frame: an anchor whose row wasn't drawn
    /// in the frame after it was set is dropped.
    pub(in super::super) fn expire_tab_anchor(&self) {
        let mut anchors = self.tab_list.anchor.borrow_mut();
        anchors.retain(|kept| !kept.seen);
        anchors.iter_mut().for_each(|kept| kept.seen = true);
    }

    /// The next frame scrolls the horizontal strip to the shown tab.
    pub(in super::super) fn reveal_shown_tab(&self) {
        self.tab_list.reveal_strip.set(true);
    }

    /// An invisible layer over the shown horizontal tab that scrolls the
    /// strip to it after a keyboard move.
    pub(in super::super) fn reveal_strip_tab(&self) -> impl IntoElement {
        let (strip, reveal) = (
            self.tab_list.strip.clone(),
            self.tab_list.reveal_strip.clone(),
        );
        canvas(
            move |tab, window, _| {
                let view = strip.bounds();
                if !reveal.take() || view.size.width <= px(0.) {
                    return;
                }
                let by = if tab.left() < view.left() {
                    view.left() - tab.left()
                } else if tab.right() > view.right() {
                    view.right() - tab.right()
                } else {
                    return;
                };
                let mut offset = strip.offset();
                offset.x += by;
                strip.set_offset(offset);
                window.on_next_frame(|window, _| window.refresh());
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
    }

    /// Tab `moved` of workspace `space` is about to change place: when the
    /// list showing it is scrolled, remember its first other row in view so
    /// the rows being read don't jump. At the start of the list nothing is
    /// kept: the tab coming to the front is meant to be seen.
    pub(in super::super) fn anchor_tab_rows(&self, space: usize, moved: usize, cx: &App) {
        let (list, kind, group) = match self.tab_layout {
            TabLayout::Horizontal if space == self.current => {
                (self.tab_list.strip.clone(), TabListKind::Strip, None)
            }
            // A folded workspace draws no rows to keep.
            TabLayout::Vertical if !self.sidebar_space_listed(space) => return,
            // The rail as drawn, also when the window compacted it.
            TabLayout::Vertical if self.tab_list.rail_shown.get() => {
                (self.tab_list.rail.clone(), TabListKind::Rail, None)
            }
            // A long workspace scrolls on its own unless a search lists all.
            TabLayout::Vertical if self.spaces.len() > 1 && !self.searching(cx) => (
                self.tab_list.group_scroll(space),
                TabListKind::Accordion,
                Some(space),
            ),
            TabLayout::Vertical => (self.tab_list.scroll.clone(), TabListKind::Accordion, None),
            _ => return,
        };
        let horizontal = kind == TabListKind::Strip;
        let offset = list.offset();
        if (if horizontal { offset.x } else { offset.y }) == px(0.) {
            return;
        }
        let start = |b: &Bounds<Pixels>| if horizontal { b.origin.x } else { b.origin.y };
        let view = list.bounds();
        let rows = self.tab_list.rows.borrow();
        let first = self.spaces[space]
            .tabs
            .iter()
            .filter(|tab| tab.id != moved)
            .filter_map(|tab| Some((tab.id, *rows.get(&tab.id)?)))
            .filter(|(_, row)| row.intersects(&view))
            .min_by(|a, b| {
                start(&a.1)
                    .partial_cmp(&start(&b.1))
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
        let mut anchors = self.tab_list.anchor.borrow_mut();
        anchors.retain(|kept| (kept.kind, kept.group) != (kind, group));
        anchors.extend(first.map(|(id, row)| Anchor {
            id,
            seen: false,
            kind,
            group,
            list,
            horizontal,
            at: start(&row),
        }));
    }

    /// The highlighted row of workspace `space` first scrolls into its own
    /// tab list, then the whole list scrolls to that.
    pub(in super::super) fn reveal_highlight(&self, space: Option<usize>) -> impl IntoElement {
        let (scroll, reveal) = (self.tab_list.scroll.clone(), self.tab_list.reveal.clone());
        let group = space.map(|space| self.tab_list.group_scroll(space));
        canvas(
            move |mut row, window, _| {
                if !reveal.take() {
                    return;
                }
                let mut moved = false;
                if let Some(group) = &group
                    && let Some(by) = reveal_by(row, group.bounds())
                {
                    let mut offset = group.offset();
                    offset.y += by;
                    group.set_offset(offset);
                    row.origin.y += by;
                    moved = true;
                }
                if let Some(by) = reveal_by(row, scroll.bounds()) {
                    let mut offset = scroll.offset();
                    offset.y += by;
                    scroll.set_offset(offset);
                    row.origin.y += by;
                    moved = true;
                }
                if moved {
                    window.on_next_frame(|window, _| window.refresh());
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
    }
}

/// How far a list showing `list` must scroll to show all of `row`; `None`
/// when it already does.
pub(super) fn reveal_by(row: Bounds<Pixels>, list: Bounds<Pixels>) -> Option<Pixels> {
    if row.top() < list.top() {
        Some(list.top() - row.top())
    } else if row.bottom() > list.bottom() {
        Some(list.bottom() - row.bottom())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::view::tests::workspace_window;
    use super::super::machines::launcher_tests::{next_record, redraw_until};
    use super::*;
    use crate::features::palette::PaletteView;
    use crate::features::remote::{self, SavedMachine};
    // `super::*` brings gpui's `test` too.
    use core::prelude::v1::test;
    use gentle_core::remote_machines::SshAddress;
    use gpui_kit::{TestAppContext, VisualTestContext};
    use pi_rpc::remote::Connection;
    use pi_rpc::remote::relay::{self as wire, BotDefinition, BotSpec, SessionInfo};
    use serde_json::{Value, json};

    /// A pane that holds the keyboard, as the real ones do.
    struct Pane(FocusHandle);

    impl Render for Pane {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().track_focus(&self.0)
        }
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cx.run_until_parked();
    }

    /// Workspace A with tabs 11 and 12, B with 21 and 22 (none built until
    /// shown), vertical tabs, both groups open; tab 11 shown and focused.
    fn fixture(cx: &mut TestAppContext) -> (Entity<Workspace>, VisualTestContext) {
        let (workspace, mut cx) = workspace_window(cx);
        cx.update(|window, cx| {
            cx.set_reduce_motion(true);
            crate::features::files::init(cx);
            remote::load(None, None, false, cx);
            bind_keys(cx);
            cx.bind_keys([
                KeyBinding::new("ctrl-alt-w", BrowseTabs, None),
                KeyBinding::new("escape", CloseOverlay, Some("GentleWorkspace")),
            ]);
            cx.set_global(PaneFactories {
                terminal: Some(Rc::new(|_, _, cx| {
                    let focus = cx.focus_handle();
                    PaneItem {
                        kind: PaneKind::Terminal,
                        view: cx.new(|_| Pane(focus.clone())).into(),
                        focus,
                        title: Rc::new(|_| "Terminal".into()),
                        unsaved: None,
                    }
                })),
                ..Default::default()
            });
            window.activate_window();
            workspace.update(cx, |ws, cx| {
                for (space, ids) in [(0, [11, 12]), (1, [21, 22])] {
                    ws.spaces[space].sidebar_expanded = true;
                    ws.spaces[space].tabs = ids.map(saved).into();
                }
                // Opened in reverse: the list shows them in the order above.
                for (opened, id) in [(4, 11), (3, 12), (2, 21), (1, 22)] {
                    ws.restore_tab_stamps(
                        id,
                        gentle_core::workspaces::TabStamps { opened, active: 0 },
                    );
                }
                ws.next_id = 100;
                ws.save_task = Some(Task::ready(()));
                ws.set_tab_layout(TabLayout::Vertical, cx);
                ws.activate(0, window, cx);
            });
        });
        draw(&mut cx);
        (workspace, cx)
    }

    fn saved(id: usize) -> Tab {
        Tab {
            id,
            pinned: false,
            state: TabState::Unbuilt(SavedTab {
                stamps: Default::default(),
                layout: crate::shared::pane::PaneTree::Leaf(SavedPane {
                    kind: PaneKind::Terminal,
                    cwd: std::env::temp_dir(),
                    path: None,
                    session: None,
                    title: None,
                    served: None,
                }),
                pinned: false,
                focused: 0,
            }),
        }
    }

    fn order(ws: &Entity<Workspace>, space: usize, cx: &mut VisualTestContext) -> Vec<usize> {
        ws.read_with(cx, |ws, cx| {
            ws.sidebar_tabs(space, cx).iter().map(|t| t.id).collect()
        })
    }

    /// Activity in a tab of another workspace moves only that tab to the
    /// front of its own workspace: the shown workspace and tab, the
    /// keyboard focus and the folds stay. Ordering by opening ignores it.
    #[::gpui::test]
    fn background_activity_moves_only_that_tab(cx: &mut TestAppContext) {
        let (ws, mut cx) = fixture(cx);
        let cx = &mut cx;
        assert_eq!(order(&ws, 0, cx), vec![11, 12]);
        assert_eq!(order(&ws, 1, cx), vec![21, 22]);
        let focus = cx.update(|window, cx| window.focused(cx));
        ws.update(cx, |ws, cx| ws.touch_tab(22, cx));
        draw(cx);
        assert_eq!(order(&ws, 1, cx), vec![22, 21]);
        assert_eq!(order(&ws, 0, cx), vec![11, 12]);
        assert_eq!(shown(&ws, cx), 11);
        ws.read_with(cx, |ws, _| {
            assert_eq!(ws.current, 0);
            assert!(ws.spaces[1].sidebar_expanded);
            // The saved list keeps its own order; only drawing follows.
            let ids: Vec<usize> = ws.spaces[1].tabs.iter().map(|t| t.id).collect();
            assert_eq!(ids, vec![21, 22]);
        });
        assert_eq!(cx.update(|window, cx| window.focused(cx)), focus);

        cx.update(|_, cx| {
            cx.set_global(super::super::super::tab_order::Choice(
                gentle_core::workspaces::TabOrder::Opened,
            ))
        });
        draw(cx);
        assert_eq!(order(&ws, 1, cx), vec![21, 22]);
    }

    /// Pinned tabs stay first, in their own order, whatever the activity.
    #[::gpui::test]
    fn pinned_tabs_stay_first(cx: &mut TestAppContext) {
        let (ws, mut cx) = fixture(cx);
        let cx = &mut cx;
        ws.update(cx, |ws, cx| {
            ws.spaces[0].tabs[1].pinned = true;
            ws.touch_tab(11, cx);
        });
        draw(cx);
        assert_eq!(order(&ws, 0, cx), vec![12, 11]);
    }

    /// The first row in view of workspace `space`'s own list, and where.
    fn first_in_view(
        ws: &Entity<Workspace>,
        space: usize,
        list: &ScrollHandle,
        cx: &mut VisualTestContext,
    ) -> (usize, Pixels) {
        ws.read_with(cx, |ws, _| {
            let view = list.bounds();
            let rows = ws.tab_list.rows.borrow();
            ws.spaces[space]
                .tabs
                .iter()
                .filter_map(|tab| Some((tab.id, *rows.get(&tab.id)?)))
                .filter(|(_, row)| row.intersects(&view))
                .map(|(id, row)| (id, row.origin.y))
                .min_by(|a, b| a.1.partial_cmp(&b.1).unwrap())
                .unwrap()
        })
    }

    /// A reply finishing in a tab further down a scrolled list doesn't move
    /// the rows being read, though that tab goes to the front.
    #[::gpui::test]
    fn activity_keeps_the_rows_in_view_in_place(cx: &mut TestAppContext) {
        let (ws, mut cx) = fixture(cx);
        let cx = &mut cx;
        ws.update(cx, |ws, _| {
            for id in 30..80 {
                ws.spaces[1].tabs.push(saved(id));
            }
        });
        draw(cx);
        let list = ws.read_with(cx, |ws, _| ws.tab_list.group_scroll(1));
        list.set_offset(point(px(0.), px(-200.)));
        draw(cx);
        let (id, before) = first_in_view(&ws, 1, &list, cx);
        // Tab 21 is far below, out of view.
        ws.update(cx, |ws, cx| ws.touch_tab(21, cx));
        draw(cx);
        draw(cx);
        assert_eq!(order(&ws, 1, cx)[0], 21);
        let (still, after) = first_in_view(&ws, 1, &list, cx);
        assert_eq!(still, id);
        assert!((after - before).abs() < px(0.5), "{before:?} -> {after:?}");
    }

    /// Go to tab 1 and Next follow the drawn order, not the saved one.
    #[::gpui::test]
    fn tab_keys_follow_the_drawn_order(cx: &mut TestAppContext) {
        let (ws, mut cx) = fixture(cx);
        let cx = &mut cx;
        ws.update(cx, |ws, _| ws.spaces[0].tabs.push(saved(13)));
        draw(cx);
        ws.update(cx, |ws, cx| ws.touch_tab(12, cx));
        draw(cx);
        // Drawn: 12 (latest activity), 13 (opened just now), 11.
        assert_eq!(order(&ws, 0, cx), vec![12, 13, 11]);
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| ws.on_activate_tab1(&ActivateTab1, window, cx))
        });
        draw(cx);
        assert_eq!(shown(&ws, cx), 12);
        cx.update(|window, cx| ws.update(cx, |ws, cx| ws.on_next_tab(&NextTab, window, cx)));
        draw(cx);
        assert_eq!(shown(&ws, cx), 13);
        cx.update(|window, cx| ws.update(cx, |ws, cx| ws.on_next_tab(&NextTab, window, cx)));
        draw(cx);
        assert_eq!(shown(&ws, cx), 11);
        cx.update(|window, cx| ws.update(cx, |ws, cx| ws.on_prev_tab(&PrevTab, window, cx)));
        draw(cx);
        assert_eq!(shown(&ws, cx), 13);
    }

    /// Tab browsing walks the workspaces as the Accordion draws them: a
    /// group's members together under its header, none of them while the
    /// group is folded.
    #[::gpui::test]
    fn tab_browsing_follows_project_groups(cx: &mut TestAppContext) {
        let (ws, mut cx) = fixture(cx);
        let cx = &mut cx;
        ws.update(cx, |ws, _| {
            let mut grouped = Space::new("A2".into(), std::env::temp_dir());
            grouped.tabs = vec![saved(31)];
            grouped.project_group = Some("A".into());
            ws.spaces.push(grouped);
            ws.spaces[0].project_group = Some("A".into());
        });
        draw(cx);
        let listed = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| {
            ws.read_with(cx, |ws, cx| {
                ws.navigable_rows(cx)
                    .into_iter()
                    .filter_map(|row| match row {
                        NavRow::Tab { id } => Some(id),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            })
        };
        // Stored A1, solo, A2; drawn A1, A2 under group A, then solo.
        assert_eq!(listed(&ws, cx), vec![11, 12, 31, 21, 22]);
        ws.update(cx, |ws, cx| ws.toggle_sidebar_project("A", cx));
        draw(cx);
        assert_eq!(listed(&ws, cx), vec![21, 22]);
    }

    /// Activity in a folded workspace keeps no row: nothing can scroll its
    /// list later when it opens again somewhere else.
    #[::gpui::test]
    fn folded_group_activity_cannot_arm_a_scroll_anchor(cx: &mut TestAppContext) {
        let (ws, mut cx) = fixture(cx);
        let cx = &mut cx;
        ws.update(cx, |ws, _| {
            ws.spaces[1].tabs.extend((30..80).map(saved));
        });
        draw(cx);
        let list = ws.read_with(cx, |ws, _| ws.tab_list.group_scroll(1));
        list.set_offset(point(px(0.), px(-200.)));
        draw(cx);
        ws.update(cx, |ws, cx| ws.toggle_sidebar_space(1, cx));
        draw(cx);
        ws.update(cx, |ws, cx| ws.touch_tab(21, cx));
        ws.read_with(cx, |ws, _| {
            assert!(!ws.spaces[1].sidebar_expanded);
            assert!(ws.tab_list.anchor.borrow().is_empty());
        });
    }

    /// An anchor whose row is not drawn in the next frame is dropped.
    #[::gpui::test]
    fn an_undrawn_anchor_expires(cx: &mut TestAppContext) {
        let (ws, mut cx) = fixture(cx);
        let cx = &mut cx;
        ws.update(cx, |ws, _| {
            ws.tab_list.anchor.borrow_mut().push(Anchor {
                id: 999,
                kind: TabListKind::Accordion,
                group: None,
                seen: false,
                list: ScrollHandle::new(),
                horizontal: false,
                at: px(0.),
            });
        });
        draw(cx);
        ws.update(cx, |_, cx| cx.notify());
        draw(cx);
        ws.read_with(cx, |ws, _| assert!(ws.tab_list.anchor.borrow().is_empty()));
    }

    /// Go to tab 8 with fewer tabs shows the last drawn tab, as before.
    #[::gpui::test]
    fn missing_numbered_position_clamps_to_last_drawn_tab(cx: &mut TestAppContext) {
        let (ws, mut cx) = fixture(cx);
        let cx = &mut cx;
        ws.update(cx, |ws, cx| ws.touch_tab(12, cx));
        draw(cx);
        assert_eq!(order(&ws, 0, cx), vec![12, 11]);
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| ws.on_activate_tab8(&ActivateTab8, window, cx))
        });
        draw(cx);
        assert_eq!(shown(&ws, cx), 11);
    }

    /// An anchor is only taken back by a row of the list that measured it:
    /// the same tab drawn in another list (the rail after the window
    /// compacted) leaves it alone, and it then expires.
    #[::gpui::test]
    fn another_list_never_takes_the_anchor(cx: &mut TestAppContext) {
        let (ws, mut cx) = fixture(cx);
        let cx = &mut cx;
        let list = ScrollHandle::new();
        list.set_offset(point(px(0.), px(-40.)));
        ws.update(cx, |ws, _| {
            ws.tab_list.anchor.borrow_mut().push(Anchor {
                id: 11,
                kind: TabListKind::Rail,
                group: None,
                seen: false,
                list: list.clone(),
                horizontal: false,
                at: px(5000.),
            });
        });
        draw(cx);
        ws.update(cx, |_, cx| cx.notify());
        draw(cx);
        assert_eq!(list.offset().y, px(-40.));
        ws.read_with(cx, |ws, _| assert!(ws.tab_list.anchor.borrow().is_empty()));
    }

    /// The rail the window compacted to keeps the reader in place, though
    /// the saved preference is the expanded navigator.
    #[::gpui::test]
    fn an_automatically_compacted_rail_is_anchored(cx: &mut TestAppContext) {
        let (ws, mut cx) = fixture(cx);
        let cx = &mut cx;
        ws.update(cx, |ws, _| ws.spaces[1].tabs.extend((30..80).map(saved)));
        cx.simulate_resize(size(px(480.), px(800.)));
        draw(cx);
        ws.read_with(cx, |ws, _| {
            assert!(!ws.sidebar_compact);
            assert!(
                ws.tab_list.rail_shown.get(),
                "the window compacted the navigator"
            );
        });
        let rail = ws.read_with(cx, |ws, _| ws.tab_list.rail.clone());
        rail.set_offset(point(px(0.), px(-200.)));
        draw(cx);
        let before = rail.offset().y;
        assert!(before < px(0.));
        ws.update(cx, |ws, cx| ws.touch_tab(21, cx));
        draw(cx);
        draw(cx);
        assert_eq!(order(&ws, 1, cx)[0], 21);
        // A tile was inserted above the reader: the rail scrolled with it.
        assert!(
            rail.offset().y < before,
            "{before:?} -> {:?}",
            rail.offset().y
        );
    }

    /// Replies in two scrolled workspaces before the next frame keep the
    /// rows being read in place in both, as each list has its own anchor.
    #[::gpui::test]
    fn two_scrolled_groups_keep_their_rows(cx: &mut TestAppContext) {
        let (ws, mut cx) = fixture(cx);
        let cx = &mut cx;
        ws.update(cx, |ws, _| {
            ws.spaces[0].tabs.extend((130..180).map(saved));
            ws.spaces[1].tabs.extend((30..80).map(saved));
        });
        draw(cx);
        let lists = ws.read_with(cx, |ws, _| [0, 1].map(|s| ws.tab_list.group_scroll(s)));
        lists
            .iter()
            .for_each(|l| l.set_offset(point(px(0.), px(-200.))));
        draw(cx);
        let before = [0, 1].map(|s| first_in_view(&ws, s, &lists[s], cx));
        ws.update(cx, |ws, cx| {
            ws.touch_tab(11, cx);
            ws.touch_tab(21, cx);
        });
        draw(cx);
        draw(cx);
        let after = [0, 1].map(|s| first_in_view(&ws, s, &lists[s], cx));
        for s in 0..2 {
            assert_eq!(after[s].0, before[s].0);
            assert!(
                (after[s].1 - before[s].1).abs() < px(0.5),
                "{before:?} -> {after:?}"
            );
        }
    }

    /// While a search lists every match, the whole list scrolls, and that
    /// is the one that keeps the reader in place.
    #[::gpui::test]
    fn a_search_anchors_the_list_that_scrolls(cx: &mut TestAppContext) {
        let (ws, mut cx) = fixture(cx);
        let cx = &mut cx;
        ws.update(cx, |ws, _| ws.spaces[1].tabs.extend((30..80).map(saved)));
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.tab_search
                    .update(cx, |input, cx| input.set_value("terminal", window, cx))
            })
        });
        draw(cx);
        let list = ws.read_with(cx, |ws, _| ws.tab_list.scroll.clone());
        list.set_offset(point(px(0.), px(-400.)));
        draw(cx);
        let (id, before) = first_in_view(&ws, 1, &list, cx);
        ws.update(cx, |ws, cx| ws.touch_tab(21, cx));
        draw(cx);
        draw(cx);
        let (still, after) = first_in_view(&ws, 1, &list, cx);
        assert_eq!(still, id);
        assert!((after - before).abs() < px(0.5), "{before:?} -> {after:?}");
    }

    /// Stepping from the keyboard to a tab past the end of a narrow strip
    /// scrolls the strip to it.
    #[::gpui::test]
    fn keyboard_steps_reveal_the_tab_in_the_strip(cx: &mut TestAppContext) {
        let (ws, mut cx) = fixture(cx);
        let cx = &mut cx;
        ws.update(cx, |ws, cx| {
            ws.spaces[0].tabs.extend((130..180).map(saved));
            ws.set_tab_layout(TabLayout::Horizontal, cx);
        });
        cx.simulate_resize(size(px(700.), px(600.)));
        draw(cx);
        // From the first drawn tab, Previous wraps to the last one.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| ws.on_activate_tab1(&ActivateTab1, window, cx))
        });
        draw(cx);
        cx.update(|window, cx| ws.update(cx, |ws, cx| ws.on_prev_tab(&PrevTab, window, cx)));
        draw(cx);
        draw(cx);
        ws.read_with(cx, |ws, _| {
            let shown = ws.tab().unwrap().id;
            let tab = ws.tab_list.rows.borrow()[&shown];
            let view = ws.tab_list.strip.bounds();
            assert!(ws.tab_list.strip.offset().x < px(0.));
            assert!(tab.left() >= view.left() && tab.right() <= view.right() + px(0.5));
        });
    }

    fn press(cx: &mut VisualTestContext, keys: &str) {
        cx.simulate_keystrokes(keys);
        draw(cx);
    }

    fn shown(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> usize {
        ws.read_with(cx, |ws, _| ws.tab().unwrap().id)
    }

    fn highlighted(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
        ws.read_with(cx, |ws, _| ws.tab_list.highlighted())
    }

    const STUDIO: &str = "ssh://me@studio";
    const BOT: &str = "0000000000000001";

    fn ipc() -> (Connection, Connection) {
        // TCP, not a Unix socket: the tests in this module compile and run
        // on Windows too, where only `Stream::Tcp` exists.
        super::machines::launcher_tests::relay_pair()
    }

    /// `saved` connected with `hello`, over a fresh relay connection.
    fn attach(cx: &mut VisualTestContext, saved: &SavedMachine, hello: &Value) -> Connection {
        let (placeholder, _peer) = ipc();
        let (desktop, relay) = ipc();
        cx.update(|_, cx| {
            remote::serve_machine(saved.clone(), placeholder, hello, Vec::new(), cx);
            remote::reconnect(&saved.fingerprint, Some(desktop), hello, cx);
        });
        relay
    }

    /// Answer `target`'s bot list with `bots`.
    fn listed_bots(
        cx: &mut VisualTestContext,
        relay: &Connection,
        target: &str,
        bots: &[BotDefinition],
    ) {
        let request = loop {
            let record = next_record(cx, relay);
            if record["type"] == "bot_list" {
                break record;
            }
        };
        relay
            .send(&wire::bots(request["id"].as_str().unwrap(), bots))
            .unwrap();
        redraw_until(cx, |cx| {
            cx.update(|_, cx| {
                crate::features::bots::machine(target, cx)
                    .is_some_and(|machine| machine.bots.listed.is_some())
            })
        });
    }

    fn bot_definition(id: &str, name: &str, cwd: &str) -> BotDefinition {
        BotDefinition {
            id: id.into(),
            spec: BotSpec {
                name: name.into(),
                instructions: "Review the notes".into(),
                cwd: cwd.into(),
            },
        }
    }

    fn tab_row(id: usize) -> Option<String> {
        Some(NavRow::Tab { id }.key())
    }

    fn workspace_row(
        ws: &Entity<Workspace>,
        cx: &mut VisualTestContext,
        index: usize,
    ) -> Option<String> {
        let id = ws.read_with(cx, |ws, _| ws.spaces[index].id);
        Some(NavRow::Workspace { index, id }.key())
    }

    fn command_center_row() -> Option<String> {
        Some(NavRow::CommandCenter.key())
    }

    /// Arrows cross workspaces without opening or building a tab, Esc gives
    /// focus back, Enter opens only the highlighted tab.
    #[::gpui::test]
    fn arrows_highlight_escape_returns_and_enter_opens(cx: &mut TestAppContext) {
        let (ws, mut cx) = fixture(cx);
        let cx = &mut cx;
        let before = cx.update(|window, cx| window.focused(cx));
        press(cx, "ctrl-alt-w");
        assert_eq!(highlighted(&ws, cx), tab_row(11));
        press(cx, "up");
        assert_eq!(highlighted(&ws, cx), workspace_row(&ws, cx, 0));
        press(cx, "up");
        assert_eq!(highlighted(&ws, cx), command_center_row());
        press(cx, "down down down down down");
        assert_eq!(highlighted(&ws, cx), tab_row(21));
        assert_eq!(shown(&ws, cx), 11);
        ws.read_with(cx, |ws, _| assert!(!ws.spaces[1].tabs[0].is_built()));
        press(cx, "escape");
        assert_eq!(highlighted(&ws, cx), None);
        assert_eq!(cx.update(|window, cx| window.focused(cx)), before);

        press(cx, "ctrl-alt-w down down down enter");
        assert_eq!(shown(&ws, cx), 21);
        ws.read_with(cx, |ws, _| {
            assert_eq!(ws.current, 1);
            assert!(!ws.tab_list.browsing());
            assert!(!ws.spaces[1].tabs[1].is_built());
        });
        cx.update(|window, cx| assert!(!ws.read(cx).tab_list.focus.is_focused(window)));
        press(cx, "ctrl-alt-w down enter");
        assert_eq!(shown(&ws, cx), 22);
    }

    /// Down walks every actionable row kind in drawn order, including bots
    /// and another machine's rows, and Enter does what a click does on each.
    #[::gpui::test]
    fn walk_every_row_kind_and_enter_activates(cx: &mut TestAppContext) {
        let (ws, mut cx) = fixture(cx);
        let cx = &mut cx;
        cx.executor().allow_parking();
        let local = attach(
            cx,
            &SavedMachine::this_machine(),
            &json!({
                "botDefinitions": true,
                "botAssignments": true,
                "botAssignmentRuns": true,
            }),
        );
        listed_bots(
            cx,
            &local,
            THIS_MACHINE,
            &[bot_definition(BOT, "Notes", "/srv")],
        );
        let studio = SavedMachine::over_ssh(&SshAddress::parse(STUDIO).unwrap());
        let (placeholder, _peer) = ipc();
        let inside = SessionInfo {
            cwd: Some("/srv/app".into()),
            ..SessionInfo::named("inside", "Inside")
        };
        cx.update(|_, cx| {
            remote::serve_machine(studio.clone(), placeholder, &json!({}), vec![inside], cx);
        });
        ws.update(cx, |ws, cx| {
            ws.add_machine_space(&studio.fingerprint, "/srv/app", cx)
        });
        redraw_until(cx, |cx| {
            cx.debug_bounds("machine-workspace-0-0").is_some()
                && cx.debug_bounds("sidebar-remote-session-0-w0-0").is_some()
                && cx
                    .debug_bounds(Box::leak(
                        format!("bot-{THIS_MACHINE}-{BOT}").into_boxed_str(),
                    ))
                    .is_some()
        });

        let bot_key = Some(
            NavRow::Bot {
                target: THIS_MACHINE.into(),
                bot: BOT.into(),
            }
            .key(),
        );
        let machine_key = Some(
            NavRow::Machine {
                fingerprint: studio.fingerprint.clone(),
            }
            .key(),
        );
        let space_key = Some(
            NavRow::MachineSpace {
                machine: studio.fingerprint.clone(),
                root: "/srv/app".into(),
            }
            .key(),
        );
        let at = SessionRef {
            machine: studio.fingerprint.clone(),
            machine_name: studio.name.clone(),
            session: "inside".into(),
            title: "Inside".into(),
        };
        let session_key = Some(NavRow::Session { at }.key());
        let ids: Vec<u64> = ws.read_with(cx, |ws, _| ws.spaces.iter().map(|s| s.id).collect());
        let expected = vec![
            NavRow::CommandCenter.key(),
            NavRow::Workspace {
                index: 0,
                id: ids[0],
            }
            .key(),
            NavRow::Tab { id: 11 }.key(),
            NavRow::Tab { id: 12 }.key(),
            NavRow::Workspace {
                index: 1,
                id: ids[1],
            }
            .key(),
            NavRow::Tab { id: 21 }.key(),
            NavRow::Tab { id: 22 }.key(),
            NavRow::Bot {
                target: THIS_MACHINE.into(),
                bot: BOT.into(),
            }
            .key(),
            NavRow::Machine {
                fingerprint: studio.fingerprint.clone(),
            }
            .key(),
            space_key.clone().unwrap(),
            session_key.clone().unwrap(),
        ];
        ws.read_with(cx, |ws, cx| {
            let rows: Vec<String> = ws.navigable_rows(cx).iter().map(NavRow::key).collect();
            assert_eq!(rows, expected);
        });

        // Workspace row: Enter selects that workspace.
        press(cx, "ctrl-alt-w up");
        assert_eq!(highlighted(&ws, cx), workspace_row(&ws, cx, 0));
        press(cx, "down down down");
        assert_eq!(highlighted(&ws, cx), workspace_row(&ws, cx, 1));
        press(cx, "enter");
        ws.read_with(cx, |ws, _| {
            assert_eq!(ws.current, 1);
            assert!(!ws.tab_list.browsing());
        });

        // Tab row: Enter opens the tab across the list.
        press(cx, "ctrl-alt-w down");
        assert_eq!(highlighted(&ws, cx), tab_row(22));
        press(cx, "enter");
        assert_eq!(shown(&ws, cx), 22);
        ws.read_with(cx, |ws, _| assert!(!ws.tab_list.browsing()));

        // Bot row: Enter expands and collapses it, keeping the highlight.
        press(cx, "ctrl-alt-w down");
        assert_eq!(highlighted(&ws, cx), bot_key);
        press(cx, "enter");
        ws.read_with(cx, |ws, _| {
            assert!(
                ws.bots
                    .expanded
                    .contains(&(THIS_MACHINE.to_string(), BOT.to_string()))
            );
        });
        assert_eq!(highlighted(&ws, cx), bot_key);
        press(cx, "enter");
        ws.read_with(cx, |ws, _| {
            assert!(
                !ws.bots
                    .expanded
                    .contains(&(THIS_MACHINE.to_string(), BOT.to_string()))
            );
        });

        // Machine row: Enter folds and unfolds it, as its chevron does.
        press(cx, "down");
        assert_eq!(highlighted(&ws, cx), machine_key);
        press(cx, "enter");
        ws.read_with(cx, |ws, cx| {
            assert!(ws.machine_spaces.folded.contains(&studio.fingerprint));
            assert!(
                !ws.navigable_rows(cx)
                    .iter()
                    .any(|row| matches!(row, NavRow::MachineSpace { .. }))
            );
        });
        assert_eq!(highlighted(&ws, cx), machine_key, "the row stays under it");
        press(cx, "enter");
        ws.read_with(cx, |ws, cx| {
            assert!(!ws.machine_spaces.folded.contains(&studio.fingerprint));
            assert!(
                ws.navigable_rows(cx)
                    .iter()
                    .any(|row| matches!(row, NavRow::MachineSpace { .. }))
            );
        });

        // Machine workspace: Enter folds and unfolds its sessions.
        press(cx, "down");
        assert_eq!(highlighted(&ws, cx), space_key);
        press(cx, "enter");
        ws.read_with(cx, |ws, cx| {
            assert!(
                !ws.machine_spaces
                    .find(&studio.fingerprint, "/srv/app")
                    .unwrap()
                    .sidebar_expanded
            );
            assert!(
                !ws.navigable_rows(cx)
                    .iter()
                    .any(|row| matches!(row, NavRow::Session { .. }))
            );
        });
        assert_eq!(highlighted(&ws, cx), space_key);
        press(cx, "enter");
        ws.read_with(cx, |ws, _| {
            assert!(
                ws.machine_spaces
                    .find(&studio.fingerprint, "/srv/app")
                    .unwrap()
                    .sidebar_expanded
            );
        });

        // Machine session: Enter opens its tab.
        press(cx, "down");
        assert_eq!(highlighted(&ws, cx), session_key);
        press(cx, "enter");
        ws.read_with(cx, |ws, cx| {
            assert!(
                ws.remote_session_pane(&studio.fingerprint, "inside", cx)
                    .is_some()
            );
        });
    }

    /// A search that hides the highlighted row keeps the keyboard on the
    /// nearest row left rather than dropping the highlight.
    #[::gpui::test]
    fn highlight_falls_back_when_its_row_disappears(cx: &mut TestAppContext) {
        let (ws, mut cx) = fixture(cx);
        let cx = &mut cx;
        press(cx, "ctrl-alt-w down");
        assert_eq!(highlighted(&ws, cx), tab_row(12));
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.tab_search
                    .update(cx, |input, cx| input.set_value("no such tab", window, cx))
            })
        });
        draw(cx);
        assert_eq!(highlighted(&ws, cx), command_center_row());
        ws.read_with(cx, |ws, _| assert!(ws.tab_list.browsing()));
    }

    /// j and k move only with the Vim keys on.
    #[::gpui::test]
    fn vim_keys_are_opt_in(cx: &mut TestAppContext) {
        let (ws, mut cx) = fixture(cx);
        let cx = &mut cx;
        press(cx, "ctrl-alt-w j");
        assert_eq!(highlighted(&ws, cx), tab_row(11));
        cx.update(|_, cx| crate::shared::vim_keys::set_for_test(true, cx));
        ws.update(cx, |_, cx| cx.notify());
        draw(cx);
        press(cx, "j");
        assert_eq!(highlighted(&ws, cx), tab_row(12));
        press(cx, "shift-g");
        assert_eq!(highlighted(&ws, cx), tab_row(22));
        press(cx, "k");
        assert_eq!(highlighted(&ws, cx), tab_row(21));
        press(cx, "g g");
        assert_eq!(highlighted(&ws, cx), command_center_row());
    }

    /// The shown workspace, folded, opens only while browsing; a folded one
    /// beside it is skipped.
    #[::gpui::test]
    fn folded_workspaces_keep_their_saved_state(cx: &mut TestAppContext) {
        let (ws, mut cx) = fixture(cx);
        let cx = &mut cx;
        ws.update(cx, |ws, _| {
            ws.spaces
                .iter_mut()
                .for_each(|s| s.sidebar_expanded = false)
        });
        press(cx, "ctrl-alt-w down");
        assert_eq!(highlighted(&ws, cx), tab_row(12));
        ws.read_with(cx, |ws, cx| {
            assert!(ws.sidebar_space_listed(0));
            assert!(!ws.sidebar_space_listed(1));
            let tabs: Vec<usize> = ws
                .navigable_rows(cx)
                .into_iter()
                .filter_map(|row| match row {
                    NavRow::Tab { id } => Some(id),
                    _ => None,
                })
                .collect();
            assert_eq!(tabs, vec![11, 12]);
        });
        press(cx, "escape");
        ws.read_with(cx, |ws, _| {
            assert!(!ws.sidebar_space_listed(0));
            assert!(ws.spaces.iter().all(|s| !s.sidebar_expanded));
        });
    }

    /// The shown workspace inside a folded group opens only while browsing,
    /// so the highlight starts on its shown tab and Enter stays there.
    #[::gpui::test]
    fn browsing_starts_on_the_shown_tab_in_a_folded_group(cx: &mut TestAppContext) {
        let (ws, mut cx) = fixture(cx);
        let cx = &mut cx;
        ws.update(cx, |ws, _| {
            for space in &mut ws.spaces {
                space.project_group = Some("G".into());
                space.sidebar_expanded = false;
            }
            ws.collapsed_project_groups = vec!["G".into()];
        });
        press(cx, "ctrl-alt-w");
        assert_eq!(highlighted(&ws, cx), tab_row(11));
        press(cx, "enter");
        ws.read_with(cx, |ws, _| assert_eq!(ws.current, 0));
        assert_eq!(shown(&ws, cx), 11);
    }

    /// The switcher and the palette's tabs list workspaces as the sidebar
    /// draws them, even when the saved order has a group's members apart.
    #[::gpui::test]
    fn palette_lists_follow_the_drawn_order(cx: &mut TestAppContext) {
        let (ws, mut cx) = fixture(cx);
        let cx = &mut cx;
        ws.update(cx, |ws, _| {
            let mut third = Space::new("C".into(), std::env::temp_dir());
            third.tabs = [31].map(saved).into();
            ws.spaces.push(third);
            // Saved A(G), B, C(G): drawn A, C, B.
            ws.spaces[0].project_group = Some("G".into());
            ws.spaces[2].project_group = Some("G".into());
        });
        ws.read_with(cx, |ws, cx| {
            let names: Vec<_> = ws.workspace_rows(cx).into_iter().map(|r| r.name).collect();
            assert_eq!(names, ["A", "C", "B"]);
            let tabs: Vec<_> = ws.palette_tabs(cx).into_iter().map(|t| t.id).collect();
            assert_eq!(tabs, [11, 12, 31, 21, 22]);
        });
    }

    /// With no list on screen the palette lists the tabs and the layout
    /// stays as the user left it.
    #[::gpui::test]
    fn without_the_list_the_palette_lists_the_tabs(cx: &mut TestAppContext) {
        let (ws, mut cx) = fixture(cx);
        let cx = &mut cx;
        let picker = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| {
            press(cx, "ctrl-alt-w");
            ws.read_with(cx, |ws, cx| {
                assert!(!ws.tab_list.browsing());
                let Some((Overlay::Palette(view), _)) = &ws.overlay else {
                    panic!("the palette opens");
                };
                let view: &PaletteView = view.read(cx);
                assert!(view.category() == Category::Tabs);
            });
            cx.update(|window, cx| ws.update(cx, |ws, cx| ws.close_overlay(window, cx)));
            draw(cx);
        };
        ws.update(cx, |ws, cx| ws.set_sidebar_compact(true, cx));
        draw(cx);
        picker(&ws, cx);
        ws.read_with(cx, |ws, _| assert!(ws.sidebar_compact));
        ws.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Horizontal, cx));
        draw(cx);
        picker(&ws, cx);
        ws.read_with(cx, |ws, _| assert!(ws.tab_layout == TabLayout::Horizontal));
    }

    /// Over a screen the list cannot take the keyboard (the next render
    /// would end browsing): the palette lists the tabs instead.
    #[::gpui::test]
    fn a_covered_window_lists_the_tabs_in_the_palette(cx: &mut TestAppContext) {
        let (ws, mut cx) = fixture(cx);
        let cx = &mut cx;
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| ws.open_palette(Category::Commands, window, cx))
        });
        draw(cx);
        cx.update(|window, cx| ws.update(cx, |ws, cx| ws.on_browse_tabs(&BrowseTabs, window, cx)));
        draw(cx);
        ws.read_with(cx, |ws, cx| {
            assert!(!ws.tab_list.browsing());
            let Some((Overlay::Palette(view), _)) = &ws.overlay else {
                panic!("the palette stays open");
            };
            let view: &PaletteView = view.read(cx);
            assert!(view.category() == Category::Tabs);
        });
    }

    /// The panel going away while browsing gives the keyboard back.
    #[::gpui::test]
    fn losing_the_list_gives_focus_back(cx: &mut TestAppContext) {
        let (ws, mut cx) = fixture(cx);
        let cx = &mut cx;
        let before = cx.update(|window, cx| window.focused(cx));
        press(cx, "ctrl-alt-w");
        assert!(ws.read_with(cx, |ws, _| ws.tab_list.browsing()));
        ws.update(cx, |ws, cx| ws.set_sidebar_compact(true, cx));
        draw(cx);
        assert!(!ws.read_with(cx, |ws, _| ws.tab_list.browsing()));
        assert_eq!(cx.update(|window, cx| window.focused(cx)), before);
    }

    /// A window too narrow for the panel compacts it without touching the
    /// saved choice; at every interface size that means the palette.
    #[::gpui::test]
    fn automatic_compaction_counts_as_no_list(cx: &mut TestAppContext) {
        let (ws, mut cx) = fixture(cx);
        let cx = &mut cx;
        for scale in [0.8, 1., 1.5] {
            // The window takes its rem from the theme on every render.
            cx.update(|_, cx| {
                gpui_kit::component::Theme::global_mut(cx).font_size = px(16. * scale)
            });
            for (width, listed) in [(1600., true), (480., false)] {
                cx.simulate_resize(size(px(width * scale), px(800.)));
                draw(cx);
                cx.update(|window, _| assert_eq!(window.rem_size(), px(16. * scale)));
                press(cx, "ctrl-alt-w");
                ws.read_with(cx, |ws, _| {
                    assert_eq!(ws.tab_list.browsing(), listed, "{width} at {scale}");
                    assert_eq!(ws.overlay.is_some(), !listed, "{width} at {scale}");
                    assert!(!ws.sidebar_compact);
                });
                if listed {
                    press(cx, "escape");
                } else {
                    cx.update(|window, cx| ws.update(cx, |ws, cx| ws.close_overlay(window, cx)));
                    draw(cx);
                }
            }
        }
    }

    /// The leader borrows focus before it runs `w`; Esc still goes back to
    /// the pane, not to the guide.
    #[::gpui::test]
    fn the_leader_key_browses_and_escape_returns_to_the_pane(cx: &mut TestAppContext) {
        let (ws, mut cx) = fixture(cx);
        let cx = &mut cx;
        cx.update(|_, cx| {
            cx.bind_keys([KeyBinding::new("ctrl-space w", BrowseTabs, None)]);
            let selection = ws.update(cx, |_, cx| {
                super::super::super::leader::watch_leader_keys(cx.weak_entity(), cx)
            });
            selection.detach();
        });
        let before = cx.update(|window, cx| window.focused(cx));
        press(cx, "ctrl-space");
        assert!(ws.read_with(cx, |ws, _| ws.leader.is_some()));
        press(cx, "w");
        press(cx, "down");
        assert_eq!(highlighted(&ws, cx), tab_row(12));
        press(cx, "escape");
        assert_eq!(cx.update(|window, cx| window.focused(cx)), before);
    }

    /// Enter in the picker shows that tab, building only it, across
    /// workspaces and within one; Esc leaves everything as it was.
    #[::gpui::test]
    fn the_picker_shows_the_chosen_tab(cx: &mut TestAppContext) {
        let (ws, mut cx) = fixture(cx);
        let cx = &mut cx;
        ws.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Horizontal, cx));
        draw(cx);
        let before = cx.update(|window, cx| window.focused(cx));
        press(cx, "ctrl-alt-w down down");
        press(cx, "escape");
        assert_eq!(shown(&ws, cx), 11);
        assert!(ws.read_with(cx, |ws, _| ws.overlay.is_none()));
        assert_eq!(cx.update(|window, cx| window.focused(cx)), before);

        press(cx, "ctrl-alt-w");
        press(cx, "down down down enter");
        assert_eq!(shown(&ws, cx), 22);
        ws.read_with(cx, |ws, _| {
            assert!(ws.overlay.is_none());
            assert!(ws.tab_layout == TabLayout::Horizontal);
            assert!(!ws.spaces[1].tabs[0].is_built());
        });
        press(cx, "ctrl-alt-w");
        press(cx, "down down enter");
        assert_eq!(shown(&ws, cx), 21);
        // Reordered while the picker is open: the id still names the tab.
        press(cx, "ctrl-alt-w");
        ws.update(cx, |ws, _| ws.spaces[0].tabs.swap(0, 1));
        press(cx, "enter");
        assert_eq!(shown(&ws, cx), 11);
        // Closed while it is open: nothing moves.
        cx.update(|window, cx| ws.update(cx, |ws, cx| ws.go_to_tab(999, window, cx)));
        assert_eq!(shown(&ws, cx), 11);
    }

    /// Rows are named by identity, not by place: a workspace drag keeps the
    /// highlight on the same workspace, and a pane that closes in the
    /// background does not move it to the split that takes its index.
    #[::gpui::test]
    fn rows_keep_their_highlight_when_their_place_changes(cx: &mut TestAppContext) {
        let (ws, mut cx) = fixture(cx);
        let cx = &mut cx;
        press(cx, "ctrl-alt-w up");
        let (a, b) = ws.read_with(cx, |ws, _| (ws.spaces[0].id, ws.spaces[1].id));
        assert_eq!(
            highlighted(&ws, cx),
            Some(NavRow::Workspace { index: 0, id: a }.key())
        );
        // A and B swap places while browsing: the highlight goes with A.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| ws.apply_workspace_order(&[1, 0], window, cx))
        });
        draw(cx);
        assert_eq!(
            highlighted(&ws, cx),
            Some(NavRow::Workspace { index: 1, id: a }.key())
        );
        press(cx, "enter");
        ws.read_with(cx, |ws, _| {
            assert_eq!(ws.current, 1);
            assert_eq!(ws.spaces[ws.current].id, a);
            assert_ne!(ws.spaces[ws.current].id, b);
        });
    }

    /// A project group's header is a row like any other: the arrows reach it
    /// and Enter folds and unfolds it, as a click on the header does.
    #[::gpui::test]
    fn the_group_header_is_reached_and_folds_with_enter(cx: &mut TestAppContext) {
        let (ws, mut cx) = fixture(cx);
        let cx = &mut cx;
        ws.update(cx, |ws, _| ws.spaces[0].project_group = Some("G".into()));
        let header = Some(NavRow::ProjectGroup { name: "G".into() }.key());
        press(cx, "ctrl-alt-w");
        assert_eq!(
            ws.read_with(cx, |ws, cx| {
                ws.navigable_rows(cx)
                    .iter()
                    .map(NavRow::key)
                    .collect::<Vec<_>>()
            })
            .iter()
            .position(|key| *key == header.clone().unwrap()),
            Some(1),
            "the header is drawn before its workspaces"
        );
        press(cx, "up up");
        assert_eq!(highlighted(&ws, cx), header);
        press(cx, "enter");
        ws.read_with(cx, |ws, _| {
            assert_eq!(ws.collapsed_project_groups, vec!["G".to_string()])
        });
        // The explicit fold hides the group's members, its shown workspace
        // included, while the header keeps the highlight.
        let members = ws.read_with(cx, |ws, cx| {
            ws.navigable_rows(cx)
                .iter()
                .map(NavRow::key)
                .collect::<Vec<_>>()
        });
        assert!(
            !members.contains(&NavRow::Tab { id: 11 }.key()),
            "{members:?}"
        );
        assert_eq!(highlighted(&ws, cx), header, "the header stays under it");
        press(cx, "enter");
        ws.read_with(cx, |ws, cx| {
            assert!(ws.collapsed_project_groups.is_empty());
            assert!(
                ws.navigable_rows(cx)
                    .iter()
                    .any(|row| matches!(row, NavRow::Tab { id } if *id == 11))
            );
        });
        assert_eq!(highlighted(&ws, cx), header);
    }

    /// Enter on Command center ends browsing first, so Command center
    /// remembers the pane it came from and going back gives focus to it.
    #[::gpui::test]
    fn command_center_from_the_list_gives_focus_back_to_the_pane(cx: &mut TestAppContext) {
        let (ws, mut cx) = fixture(cx);
        let cx = &mut cx;
        draw(cx);
        let before = cx.update(|window, cx| window.focused(cx));
        press(cx, "ctrl-alt-w up up");
        assert_eq!(highlighted(&ws, cx), command_center_row());
        press(cx, "enter");
        ws.read_with(cx, |ws, _| {
            assert!(ws.home.is_some(), "Command center is shown");
            assert!(!ws.tab_list.browsing());
        });
        cx.update(|window, cx| ws.update(cx, |ws, cx| ws.toggle_command_center(window, cx)));
        assert_eq!(cx.update(|window, cx| window.focused(cx)), before);
    }

    #[test]
    fn a_built_split_is_named_by_its_pane() {
        let pane = 4;
        // The same pane after an earlier one closes sits at another index.
        assert_eq!(
            NavRow::Split {
                tab: 7,
                pane: Some(pane),
                index: 1
            }
            .key(),
            NavRow::Split {
                tab: 7,
                pane: Some(pane),
                index: 0
            }
            .key()
        );
        // An unbuilt tab has only its place to go by.
        assert_ne!(
            NavRow::Split {
                tab: 7,
                pane: None,
                index: 0
            }
            .key(),
            NavRow::Split {
                tab: 7,
                pane: None,
                index: 1
            }
            .key()
        );
    }

    #[test]
    fn a_row_that_disappears_hands_the_highlight_to_the_nearest_survivor() {
        let previous: Vec<String> = ["A", "B", "C", "D", "E", "F", "G"]
            .iter()
            .map(|key| key.to_string())
            .collect();
        let keys = |list: &[&str]| list.iter().map(|key| key.to_string()).collect::<Vec<_>>();
        // D was highlighted and a search hid A, B and D: C is right next to
        // it, while the old index (3) would have jumped to G.
        assert_eq!(
            nearest_survivor(&previous, 3, &keys(&["C", "E", "F", "G"])),
            Some(0)
        );
        // G was highlighted and disappeared: F, its neighbour, keeps it.
        assert_eq!(nearest_survivor(&previous, 6, &keys(&["C", "E"])), Some(1));
        assert_eq!(nearest_survivor(&[], 0, &keys(&["C"])), None);
        assert_eq!(nearest_survivor(&previous, 0, &[]), None);
    }
}
