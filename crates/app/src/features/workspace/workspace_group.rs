//! The Group by setting ([`WorkspaceGroupBy`], `workspaceGroupBy` in the
//! app's `settings.json`): None, today's list, or Status, up to three
//! sections — Needs you, Working, Idle — holding this computer's
//! workspaces. Inside a section the rows follow the workspace order
//! ([`gentle_core::workspaces::WorkspaceOrder`]): under Last activity
//! the same activity stamp orders them newest first, otherwise the
//! drawn order holds. A section header folds its section; the folded
//! sections are saved in the app's `settings.json` too
//! (`workspaceGroupFolded`). While the pointer is over the sidebar the
//! sections freeze by identity
//! ([`gentle_core::workspace_groups::FrozenSections`], over
//! `gentle_core::workspaces::FrozenOrder`): each section keeps the
//! workspaces it froze with, by their ids — which a rename never
//! changes and no other workspace shares, however the names repeat —
//! as the drawn order does, under every order, Manual included,
//! because an agent's state moves a row between sections on its own.

use gentle_core::remote_machines::Tone;
use gentle_core::workspace_groups::{self, FrozenSpace, GroupStatus, WorkspaceGroupBy};

use super::sidebars::Detached;
use super::tab_panel::NavigatorPresentation;
use super::*;
use crate::shared::themes;

/// The drawn section each row of a keyboard run's captured walk sat
/// in, as (row, section) pairs in the walk's own order — the rows
/// beside the sections they drew in, the pair a Next / Previous run
/// holds with the walk it captured
/// ([`Workspace::step_workspace`]): an unchanged row set does not
/// promise an unchanged grouped order, a row's agents changing
/// state moves it between sections, while a visit's stamps, which
/// only re-sort a section's rows, leave the pairs untouched.
pub(crate) type CapturedSections = Vec<(usize, GroupStatus)>;

/// The group-by choice in force.
pub(super) struct Choice(pub(super) WorkspaceGroupBy);

impl Global for Choice {}

/// The sections the user folded.
pub(super) struct Folded(pub(super) Vec<workspace_groups::GroupStatus>);

impl Global for Folded {}

/// Read the saved group-by choice and the saved folded sections.
pub fn init(cx: &mut App) {
    let key = |name: &str| themes::store_path().and_then(|path| themes::read_key(&path, name));
    let group = key(WorkspaceGroupBy::SETTINGS_KEY)
        .map(|value| WorkspaceGroupBy::from_json(&value))
        .unwrap_or_default();
    cx.set_global(Choice(group));
    let folded = key(workspace_groups::FOLDED_KEY)
        .map(|value| workspace_groups::folded_from_json(&value))
        .unwrap_or_default();
    cx.set_global(Folded(folded));
}

pub fn choice(cx: &App) -> WorkspaceGroupBy {
    cx.try_global::<Choice>()
        .map_or_else(WorkspaceGroupBy::default, |choice| choice.0)
}

/// Choose and save, written at once like the other choices.
pub fn set_choice(group: WorkspaceGroupBy, cx: &mut App) {
    cx.set_global(Choice(group));
    let Some(path) = themes::store_path() else {
        return;
    };
    if let Err(err) = themes::write_key(&path, WorkspaceGroupBy::SETTINGS_KEY, group.to_json()) {
        eprintln!("gentle-shell-gpui: could not save the group-by choice: {err}");
    }
}

/// The sections the user folded.
pub fn folded(cx: &App) -> Vec<workspace_groups::GroupStatus> {
    cx.try_global::<Folded>()
        .map_or_else(Vec::new, |folded| folded.0.clone())
}

/// Fold or unfold `status`, saved at once.
pub fn toggle_folded(status: workspace_groups::GroupStatus, cx: &mut App) {
    let mut list = folded(cx);
    if list.contains(&status) {
        list.retain(|other| *other != status);
    } else {
        list.push(status);
    }
    cx.set_global(Folded(list.clone()));
    let Some(path) = themes::store_path() else {
        return;
    };
    if let Err(err) = themes::write_key(
        &path,
        workspace_groups::FOLDED_KEY,
        workspace_groups::folded_to_json(&list),
    ) {
        eprintln!("gentle-shell-gpui: could not save the folded sections: {err}");
    }
}

impl Workspace {
    /// This computer's workspaces as the grouped freeze reads them: each
    /// with its id — the identity a frozen section keeps, which a rename
    /// never changes and no other workspace shares, so a hand-edited
    /// `workspaces.json` that repeats a name still keys each row of its
    /// own — and the section its agents put it in now, in the saved
    /// list's order. The failing sessions, the detached ones and the
    /// local session statuses are looked up once for the whole set.
    pub(super) fn group_keys(&self, cx: &App) -> Vec<FrozenSpace> {
        let failed = self.failed_here(cx);
        let detached = self.detached_sessions(cx);
        let statuses = self.statuses_here(cx);
        self.spaces
            .iter()
            .enumerate()
            .map(|(index, space)| FrozenSpace {
                status: self.space_group_status(index, &failed, &detached, &statuses, cx),
                id: space.id,
            })
            .collect()
    }

    /// The sections the setting and the statuses give right now, before
    /// the sidebar's freeze, from the render's one stamp walk
    /// (`products`, [`Workspace::fresh_workspace_products`]): this
    /// computer's workspaces in their drawn order, each carrying its
    /// index in the saved list — the position a row resolves by at
    /// render. `keys` are the same workspaces as the freeze reads them,
    /// their statuses looked up once for the set.
    pub(super) fn fresh_group_sections(
        &self,
        keys: &[FrozenSpace],
        products: &super::workspace_order::FreshWorkspaces,
        cx: &App,
    ) -> Vec<workspace_groups::GroupedSection> {
        let spaces: Vec<(usize, GroupStatus, u64)> = products
            .order
            .iter()
            .map(|&index| (index, keys[index].status, products.activity[index]))
            .collect();
        workspace_groups::status_sections(&spaces, super::workspace_order::choice(cx))
    }

    /// The workspaces the keyboard walks while the sidebar draws the
    /// grouped sections: the drawn sections' own order, skipping the
    /// folded ones (a folded section's rows are not on screen to walk)
    /// — and, while a search is on, skipping every row the search
    /// leaves no match for ([`Workspace::search_draws_space`]): the
    /// walk holds only what the sidebar draws, so a search opens every
    /// section but never walks a workspace it hid. `None` when the
    /// next frame draws no sections — Group by: None, the compact rail
    /// or horizontal tabs without a panel, whose rows follow the flat
    /// drawn order whatever the sections and their folds would do. The
    /// presentation is read from live state
    /// ([`Workspace::navigator_presentation`]), not from what the
    /// last paint recorded: a preset or a width change flips it
    /// before any frame paints the flip.
    pub(super) fn grouped_keyboard_spaces(&self, window: &Window, cx: &App) -> Option<Vec<usize>> {
        self.grouped_keyboard_walk(window, cx)
            .map(|(walked, _)| walked)
    }

    /// [`Self::grouped_keyboard_spaces`] beside the drawn section each
    /// of the walked rows sits in, as (row, section) pairs in the
    /// walk's own order: the capture a Next / Previous run holds with
    /// the walk it captured
    /// ([`Workspace::step_workspace`]), because an unchanged row set
    /// does not promise an unchanged grouped order — a row's agents
    /// changing state moves it between sections, and with it the
    /// order the sections draw, without changing which rows draw —
    /// while a visit's stamps, which only re-sort a section's rows,
    /// leave the pairs untouched.
    pub(super) fn grouped_keyboard_walk(
        &self,
        window: &Window,
        cx: &App,
    ) -> Option<(Vec<usize>, CapturedSections)> {
        if choice(cx) != WorkspaceGroupBy::Status
            || self.navigator_presentation(window, cx) != NavigatorPresentation::Expanded
        {
            return None;
        }
        let folded = folded(cx);
        let searching = self.searching(cx);
        let detached = self.detached_sessions(cx);
        let products = self.fresh_workspace_products(cx);
        let rows: Vec<(usize, GroupStatus)> = self
            .drawn_group_sections(&products, cx)
            .iter()
            .filter(|section| searching || !folded.contains(&section.status))
            .flat_map(|section| {
                section
                    .spaces
                    .iter()
                    .copied()
                    .map(move |index| (index, section.status))
            })
            .filter(|&(index, _)| !searching || self.search_draws_space(index, &detached, cx))
            .collect();
        let walked = rows.iter().map(|&(index, _)| index).collect();
        Some((walked, rows))
    }

    /// The order the keyboard walks workspaces in — or, while the
    /// sidebar draws the grouped sections, the sections' own, with the
    /// drawn section each walked row sits in beside it
    /// ([`Self::keyboard_workspace_walk`]).
    pub(super) fn keyboard_workspace_order(&self, window: &Window, cx: &App) -> Vec<usize> {
        self.keyboard_workspace_walk(window, cx).0
    }

    /// Every workspace in the order the drawn status sections hold them,
    /// flattened — a folded section's workspaces stay in it, the
    /// switcher lists every workspace ([`Workspace::workspace_rows`],
    /// [`Workspace::palette_tabs`]), only in the order the sections
    /// draw, frozen by identity while the pointer is over the sidebar
    /// like the rows themselves.
    pub(super) fn drawn_grouped_order(&self, cx: &App) -> Vec<usize> {
        let products = self.fresh_workspace_products(cx);
        self.drawn_group_sections(&products, cx)
            .iter()
            .flat_map(|section| section.spaces.iter().copied())
            .collect()
    }

    /// [`Self::keyboard_workspace_order`] beside the drawn section each
    /// of the walked rows sits in, as (row, section) pairs — the
    /// capture a Next / Previous run holds with the walk
    /// ([`Workspace::step_workspace`]), empty when no grouped sections
    /// draw: nothing moves a row between sections then, so the walk's
    /// rows alone decide whether its captured order still draws.
    /// With every section folded and no search on the keyboard falls
    /// back to the flat drawn order — the rows are all on screen,
    /// only folded away — instead of stopping with nothing left to
    /// walk; a search that leaves no row keeps the empty walk,
    /// because the flat order would name a workspace the search hid.
    /// With Group by: None the walk is the project groups' drawn
    /// order ([`Self::drawn_sidebar_order`]) — the compact rail's
    /// tiles included — and the compact rail while grouped keeps the
    /// flat drawn order, the status sections replacing the project
    /// layout there too.
    /// While no panel draws — horizontal tabs, the navigator hidden,
    /// a window too narrow for it — the freezes hold nothing the
    /// keyboard can follow: the fresh order is walked, the one the
    /// next frame draws. A placement switch releases the held freeze
    /// only at the panel-less paint
    /// ([`Workspace::workspace_order_panel_gone`]), and a shortcut or
    /// a step can arrive first, before that frame
    /// ([`Workspace::set_tab_layout`]).
    pub(super) fn keyboard_workspace_walk(
        &self,
        window: &Window,
        cx: &App,
    ) -> (Vec<usize>, CapturedSections) {
        match self.grouped_keyboard_walk(window, cx) {
            Some((walked, sections)) if !walked.is_empty() || self.searching(cx) => {
                (walked, sections)
            }
            _ if self.navigator_presentation(window, cx) == NavigatorPresentation::None => {
                (self.fresh_keyboard_order(cx), Vec::new())
            }
            _ if choice(cx) == WorkspaceGroupBy::Status => {
                // The compact rail draws no sections while grouped, so its
                // tiles keep the flat drawn order — the status sections
                // replace the project groups' layout, none of its
                // clustering reaching the rail.
                (self.drawn_workspace_order(cx), Vec::new())
            }
            // Group by: None: the project groups' layout draws, and the
            // keyboard follows it — the same order the sidebar's rows,
            // the switcher's and the chip's follow.
            _ => (self.drawn_sidebar_order(cx), Vec::new()),
        }
    }

    /// The fresh order the keyboard walks while no panel draws — the
    /// one the next frame draws, the freezes holding nothing it can
    /// follow: with Group by: None the project groups' clustering of
    /// the fresh workspace order, with Group by: Status the fresh order
    /// itself, the sections replacing the project layout.
    fn fresh_keyboard_order(&self, cx: &App) -> Vec<usize> {
        let drawn = self.fresh_workspace_products(cx).order;
        if choice(cx) == WorkspaceGroupBy::Status {
            return drawn;
        }
        gentle_core::workspaces::sidebar_order(
            drawn
                .iter()
                .map(|&index| self.spaces[index].project_group.as_deref()),
        )
        .into_iter()
        .map(|at| drawn[at])
        .collect()
    }

    /// The workspace a Next / Previous step goes to from the current
    /// one, which the walk `drawn` doesn't hold — its section folded, or
    /// the search leaving no match for it, its rows not on screen: the
    /// drawn workspace nearest in the direction asked, wrapping around
    /// to the walk's first (last). Both the current workspace and the
    /// candidates rank by their position in the flattened drawn
    /// sections ([`Workspace::drawn_group_sections`]) — the same list of
    /// every row the sections hold, search-hidden ones included, which
    /// only locate the current one: the step still never lands on a row
    /// the walk doesn't hold, so folded sections stay skipped and the
    /// search keeps its rows hidden. A workspace of the current one's
    /// own section is on the walk whenever its section is drawn — the
    /// sections the sidebar shows, the frozen ones while the pointer
    /// holds the freeze: a workspace whose agents changed state behind
    /// the freeze steps from the place its row still sits in, the one
    /// the sidebar shows, not the one its live status would move it to.
    pub(super) fn step_from_folded(
        &self,
        drawn: &[usize],
        forward: bool,
        cx: &App,
    ) -> Option<usize> {
        let sections = self.drawn_group_sections(&self.fresh_workspace_products(cx), cx);
        let flat: Vec<usize> = sections
            .iter()
            .flat_map(|section| section.spaces.iter().copied())
            .collect();
        let rank = |index: usize| flat.iter().position(|&other| other == index);
        let current = rank(self.current)?;
        let nearest = drawn
            .iter()
            .copied()
            .filter_map(|index| rank(index).map(|at| (at, index)))
            .filter(|&(at, _)| forward == (at > current))
            .min_by(|&(at, _), &(other, _)| {
                if forward {
                    at.cmp(&other)
                } else {
                    other.cmp(&at)
                }
            })
            .map(|(_, index)| index);
        if forward {
            nearest.or_else(|| drawn.first().copied())
        } else {
            nearest.or_else(|| drawn.last().copied())
        }
    }

    /// The sections to draw: the fresh ones, frozen by identity while
    /// the pointer is over the sidebar — each section keeps the
    /// workspaces it froze with, by id, so a row never jumps out from
    /// under a click when an agent's state changes elsewhere. Reads the
    /// render's one stamp walk (`products`,
    /// [`Workspace::fresh_workspace_products`]).
    pub(super) fn drawn_group_sections(
        &self,
        products: &super::workspace_order::FreshWorkspaces,
        cx: &App,
    ) -> Vec<workspace_groups::GroupedSection> {
        let keys = self.group_keys(cx);
        self.grouped_view
            .drawn(&keys, &self.fresh_group_sections(&keys, products, cx))
    }

    /// Note the sections the sidebar paints now, as each workspace's id
    /// beside the section it painted in: the grouped freeze on entry
    /// seeds from them
    /// ([`gentle_core::workspace_groups::FrozenSections::pointer`]), so
    /// they always hold what is on screen — not the fresh sections a
    /// status change after the last paint has already moved, which an
    /// entry before that change's repaint would otherwise freeze rows
    /// by. Every row is noted, a search's hidden ones included: their
    /// order survives the search — the entry's seed holds it — while
    /// their status is the entry's to replace with the live one
    /// ([`Self::grouped_painted`]), the sidebar having shown them
    /// nothing while the search ran. Called as the sidebar renders the
    /// sections (`status_groups`) — only there, never on a pointer
    /// transition between paints — and dropped by every frame that
    /// draws none ([`Workspace::render`]), so an entry after such a
    /// frame seeds from the fresh sections, which is what would draw.
    pub(super) fn note_group_sections_drawn(
        &mut self,
        sections: &[workspace_groups::GroupedSection],
    ) {
        let drawn: Vec<FrozenSpace> = sections
            .iter()
            .flat_map(|section| {
                section.spaces.iter().map(|&index| FrozenSpace {
                    status: section.status,
                    id: self.spaces[index].id,
                })
            })
            .collect();
        self.group_sections_drawn = drawn;
    }

    /// The painted sections as the grouped freeze's entry seeds from
    /// them ([`gentle_core::workspace_groups::FrozenSections::pointer`]'s
    /// `drawn`): every row the last paint noted, at the place it painted
    /// in, with a row the search hid seeded by its live status — the
    /// one `keys`, read at the entry, gives it — instead of the noted
    /// one: the sidebar showed the row nothing while the search ran,
    /// so no painted status of its own exists to hold it at, and a
    /// change since that paint must not freeze it at a section the
    /// sidebar never showed. A drawn row keeps its painted status: the
    /// sidebar showed it, and the entry must not move it under the
    /// pointer.
    pub(super) fn grouped_painted(&self, keys: &[FrozenSpace]) -> Vec<FrozenSpace> {
        self.group_sections_drawn
            .iter()
            .map(|painted| {
                if !self.group_search_hidden.contains(&painted.id) {
                    return painted.clone();
                }
                keys.iter().find(|key| key.id == painted.id).map_or_else(
                    || painted.clone(),
                    |live| FrozenSpace {
                        status: live.status,
                        id: painted.id,
                    },
                )
            })
            .collect()
    }

    /// What section workspace `index` belongs to: an agent waiting for
    /// an answer or approval, or failed, needs you; one working works;
    /// the rest is idle. `failed` is this machine's failing sessions,
    /// `detached` its sessions no tab holds and `statuses` its sessions
    /// with the tone its server gives each, all looked up once per
    /// section set. A restored tab not built yet has no live panes to
    /// ask, so what its server says the session its saved pane follows
    /// does counts too — classified as the detached sessions are
    /// ([`GroupStatus::of_session`]): an asleep or quiet one, or a
    /// session no server lists, keeps the workspace idle.
    pub(super) fn space_group_status(
        &self,
        index: usize,
        failed: &[String],
        detached: &[Detached],
        statuses: &[(String, Option<Tone>)],
        cx: &App,
    ) -> GroupStatus {
        let mut activity = self.space_activity(index, detached, cx);
        for served in self.spaces[index]
            .tabs
            .iter()
            .filter_map(|tab| tab.state.unbuilt())
            .flat_map(|saved| saved.layout.leaves())
            .filter_map(|pane| pane.served)
        {
            let tone = statuses
                .iter()
                .find(|(id, _)| id == &served)
                .and_then(|(_, tone)| *tone);
            match GroupStatus::of_session(tone) {
                GroupStatus::NeedsYou => activity.needs_you += 1,
                GroupStatus::Working => activity.working += 1,
                GroupStatus::Idle => {}
            }
        }
        GroupStatus::of_workspace(
            activity.working as u64,
            activity.needs_you as u64,
            self.space_failed(&self.spaces[index], failed, cx),
        )
    }

    /// Whether the server lists one of `space`'s agents as stopped,
    /// failing: an agent a built tab holds — its pane's own, or the one
    /// floating in its canvas, the same own-or-floating lookup
    /// [`Workspace::pane_agent`] and [`Workspace::served_here`] use —
    /// or the session a restored tab not built yet follows through the
    /// served id its saved pane carries.
    fn space_failed(&self, space: &Space, failed: &[String], cx: &App) -> bool {
        if failed.is_empty() {
            return false;
        }
        let hits = |served: &str| failed.iter().any(|id| id == served);
        space.tabs.iter().any(|tab| match &tab.state {
            TabState::Built { tree, .. } => tree.leaves().iter().any(|pane| {
                self.pane_agent(*pane, cx)
                    .and_then(|agent| agent.read(cx).served().map(str::to_string))
                    .is_some_and(|served| hits(&served))
            }),
            // A restored tab not built yet has no live panes: the
            // session its saved pane follows still counts.
            TabState::Unbuilt(saved) => saved
                .layout
                .leaves()
                .iter()
                .any(|pane| pane.served.as_deref().is_some_and(hits)),
        })
    }
}
