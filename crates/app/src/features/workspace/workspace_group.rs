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
    /// list's order.
    pub(super) fn group_keys(&self, cx: &App) -> Vec<FrozenSpace> {
        self.group_keys_in(&self.detached_sessions(cx), cx)
    }

    /// [`Self::group_keys`] over the `detached` sessions the caller
    /// already looked up.
    fn group_keys_in(&self, detached: &[Detached], cx: &App) -> Vec<FrozenSpace> {
        self.spaces
            .iter()
            .enumerate()
            .map(|(index, space)| FrozenSpace {
                status: self.space_group_status(index, detached, cx),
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
        // Only what a search leaves depends on them.
        let shells = match searching {
            true => self.detached_shells(cx),
            false => Vec::new(),
        };
        let products = self.fresh_workspace_products(cx);
        let rows: Vec<(usize, GroupStatus)> = self
            .drawn_group_sections_in(&products, &detached, cx)
            .iter()
            .filter(|section| searching || !folded.contains(&section.status))
            .flat_map(|section| {
                section
                    .spaces
                    .iter()
                    .copied()
                    .map(move |index| (index, section.status))
            })
            .filter(|&(index, _)| {
                !searching || self.search_draws_space(index, &detached, &shells, cx)
            })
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
        self.drawn_group_sections_in(products, &self.detached_sessions(cx), cx)
    }

    /// [`Self::drawn_group_sections`] over the `detached` sessions the
    /// caller already looked up, as the sidebar's render has.
    pub(super) fn drawn_group_sections_in(
        &self,
        products: &super::workspace_order::FreshWorkspaces,
        detached: &[Detached],
        cx: &App,
    ) -> Vec<workspace_groups::GroupedSection> {
        let keys = self.group_keys_in(detached, cx);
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

    /// The section workspace `index` lists under, read from the same
    /// activity its row's dot, the switcher's badge and the chip show
    /// ([`Workspace::space_activity`]), so the two never disagree.
    /// `detached` is this machine's sessions no tab holds, looked up
    /// once per section set.
    pub(super) fn space_group_status(
        &self,
        index: usize,
        detached: &[Detached],
        cx: &App,
    ) -> GroupStatus {
        let activity = self.space_activity(index, detached, cx);
        GroupStatus::of_workspace(activity.working as u64, activity.needs_you as u64)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use gentle_core::workspace_groups::{GroupStatus, WorkspaceGroupBy};
    use gpui_kit::{Entity, TestAppContext, VisualTestContext};
    use std::path::PathBuf;

    use super::super::render::tests::drawn_workspaces;
    use super::super::{NextWorkspace, Space, Tab, TabState, Workspace};
    use super::{Choice, Folded};
    use crate::features::palette::Activity;
    use crate::features::remote;
    use crate::features::workspaces::{SavedPane, SavedTab};
    use crate::shared::pane::{PaneKind, PaneTree};

    /// A folder for the workspaces and the server's files, removed
    /// after.
    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// This machine's server, connected over a socket whose other end
    /// the caller keeps alive for the test's life, as the binding the
    /// returned stream goes into: nothing is sent on it, so no attach
    /// snapshot ever lands, but dropping it would read as the server
    /// going away. The sessions it lists are what the status lookups
    /// read.
    fn serve_here(
        cx: &mut TestAppContext,
        dir: &std::path::Path,
        sessions: Vec<pi_rpc::remote::relay::SessionInfo>,
    ) -> std::os::unix::net::UnixStream {
        use pi_rpc::remote::{Connection, Stream};

        let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        cx.update(|cx| {
            remote::load(
                Some(dir.join("settings.json")),
                Some(dir.join("remote")),
                false,
                cx,
            );
            remote::serve_this_machine(
                Connection::plain(Stream::Unix(ours), "here".into()).unwrap(),
                sessions,
                cx,
            );
        });
        theirs
    }

    /// A restored tab not built yet, following the session `session`.
    fn restored(id: usize, session: &str, root: PathBuf) -> Tab {
        Tab {
            id,
            pinned: false,
            state: TabState::Unbuilt(SavedTab {
                layout: PaneTree::Leaf(SavedPane {
                    agent: None,
                    kind: PaneKind::Agent,
                    cwd: root,
                    path: None,
                    session: None,
                    title: Some(session.into()),
                    served: Some(session.into()),
                }),
                pinned: false,
                focused: 0,
                stamps: Default::default(),
            }),
        }
    }

    /// The sections the sidebar draws, as (status, rows) pairs.
    fn drawn(
        workspace: &Entity<Workspace>,
        cx: &VisualTestContext,
    ) -> Vec<(GroupStatus, Vec<usize>)> {
        workspace.read_with(cx, |ws, cx| {
            let products = ws.fresh_workspace_products(cx);
            ws.drawn_group_sections(&products, cx)
                .into_iter()
                .map(|section| (section.status, section.spaces))
                .collect()
        })
    }

    /// A visit builds the restored tab of the workspace it switches to,
    /// and the pane it builds carries idle flags until the attach's
    /// first snapshot lands — none ever lands here, the socket
    /// carrying no traffic. The server's tone the tab's session follows
    /// classified the row before the build, and it keeps classifying it
    /// after: the row never dips out of Working while the snapshot is
    /// still on its way, which would break the sidebar's sections and
    /// with them a Next / Previous run walking them.
    #[gpui_kit::test]
    fn a_visit_building_a_restored_tab_never_dips_its_row_out_of_working(cx: &mut TestAppContext) {
        use pi_rpc::remote::relay::Activity as Wire;
        use pi_rpc::remote::relay::SessionInfo;

        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-group-visit-dip-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let root = scratch.0.join("B");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(scratch.0.join("A")).unwrap();
        // B holds a restored tab following the session "b", which this
        // machine's server reports working; A, the current workspace,
        // is idle.
        let mut b = Space::new("B".into(), root.clone());
        b.tabs.push(restored(1, "b", root.clone()));
        let spaces = vec![b, Space::new("A".into(), scratch.0.join("A"))];
        let mut working = SessionInfo::named("b", "b");
        working.cwd = Some(root.to_string_lossy().into_owned());
        working.activity = Some(Wire::Working);
        // No real start: what the tab follows is all that says its state.
        cx.update(|cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ))
        });
        let _server_end = serve_here(cx, &scratch.0, vec![working]);
        cx.update(|cx| cx.set_global(Choice(WorkspaceGroupBy::Status)));
        let (ws, mut cx) = drawn_workspaces(cx, spaces, 1, 1000., 1.);
        assert_eq!(
            drawn(&ws, &cx),
            vec![
                (GroupStatus::Working, vec![0]),
                (GroupStatus::Idle, vec![1])
            ],
            "the working session the restored tab follows keeps B working"
        );
        // The visit builds B's restored tab: its pane's own flags stay
        // idle — no snapshot ever lands — so the server's tone is what
        // keeps the row where it was.
        cx.update(|window, cx| ws.update(cx, |ws, cx| ws.switch_workspace(0, window, cx)));
        cx.run_until_parked();
        ws.read_with(&cx, |ws, _| {
            assert!(ws.spaces[0].tabs[0].is_built(), "the visit built B's tab");
        });
        assert_eq!(
            drawn(&ws, &cx),
            vec![
                (GroupStatus::Working, vec![0]),
                (GroupStatus::Idle, vec![1])
            ],
            "the built pane's idle flags never dip the row out of Working"
        );
    }

    /// The tone covers a built pane for its whole life, not only the
    /// span before the attach's first snapshot: once that snapshot
    /// lands the pane's own flags say idle — the turn it showed ended
    /// over a running background job — while the server still reports
    /// the session working, and the row stays in Working with the
    /// server, as the unbuilt and the detached paths read the same
    /// session's tone.
    #[gpui_kit::test]
    fn after_the_snapshot_the_servers_tone_keeps_the_row_working(cx: &mut TestAppContext) {
        use pi_rpc::remote::relay::Activity as Wire;
        use pi_rpc::remote::relay::SessionInfo;

        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-group-snapshot-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let root = scratch.0.join("B");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(scratch.0.join("A")).unwrap();
        // B holds a restored tab following the session "b", which this
        // machine's server reports working — its background job
        // outlives the turn; A, the current workspace, is idle.
        let mut b = Space::new("B".into(), root.clone());
        b.tabs.push(restored(1, "b", root.clone()));
        let spaces = vec![b, Space::new("A".into(), scratch.0.join("A"))];
        let mut working = SessionInfo::named("b", "b");
        working.cwd = Some(root.to_string_lossy().into_owned());
        working.activity = Some(Wire::Working);
        // No real start: what the tab follows is all that says its state.
        cx.update(|cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ))
        });
        let _server_end = serve_here(cx, &scratch.0, vec![working]);
        cx.update(|cx| cx.set_global(Choice(WorkspaceGroupBy::Status)));
        let (ws, mut cx) = drawn_workspaces(cx, spaces, 1, 1000., 1.);
        // The visit builds B's restored tab: no snapshot has landed
        // yet, so the server's tone keeps the row in Working.
        cx.update(|window, cx| ws.update(cx, |ws, cx| ws.switch_workspace(0, window, cx)));
        cx.run_until_parked();
        ws.read_with(&cx, |ws, _| {
            assert!(ws.spaces[0].tabs[0].is_built(), "the visit built B's tab");
        });
        assert_eq!(
            drawn(&ws, &cx),
            vec![
                (GroupStatus::Working, vec![0]),
                (GroupStatus::Idle, vec![1])
            ],
            "before the snapshot the tone keeps B working"
        );
        // The attach's first snapshot lands: the turn it shows is over
        // — the pane's flags stay idle — while the server still lists
        // the session working, its background job running, and the
        // tone keeps classifying the built pane.
        let session = ws.read_with(&cx, |ws, _| {
            let pane = ws.spaces[0].tabs[0].leaves()[0];
            ws.panes.get(&pane).unwrap().session.clone().unwrap()
        });
        session.update(&mut cx, |session, _| {
            session.land_attach_snapshot_for_test()
        });
        assert!(!session.read_with(&cx, |session, _| session.attach_snapshot_due()));
        assert_eq!(
            drawn(&ws, &cx),
            vec![
                (GroupStatus::Working, vec![0]),
                (GroupStatus::Idle, vec![1])
            ],
            "after the snapshot the server's tone keeps B working"
        );
    }

    /// A restored tab nobody visited follows a session waiting on the
    /// person: its workspace lists under Needs you, and everything that
    /// shows its activity — the sidebar row, the switcher's row and the
    /// chip's sum of the other workspaces — says so too.
    #[gpui_kit::test]
    fn a_never_visited_tabs_waiting_session_counts_in_the_section_and_the_badges(
        cx: &mut TestAppContext,
    ) {
        use pi_rpc::remote::relay::Activity as Wire;
        use pi_rpc::remote::relay::SessionInfo;

        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-group-unvisited-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let root = scratch.0.join("B");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(scratch.0.join("A")).unwrap();
        let mut b = Space::new("B".into(), root.clone());
        b.tabs.push(restored(1, "b", root.clone()));
        let spaces = vec![b, Space::new("A".into(), scratch.0.join("A"))];
        let mut waiting = SessionInfo::named("b", "b");
        waiting.cwd = Some(root.to_string_lossy().into_owned());
        waiting.activity = Some(Wire::Waiting);
        let _server_end = serve_here(cx, &scratch.0, vec![waiting]);
        cx.update(|cx| cx.set_global(Choice(WorkspaceGroupBy::Status)));
        let (ws, cx) = drawn_workspaces(cx, spaces, 1, 1000., 1.);
        assert_eq!(
            drawn(&ws, &cx),
            vec![
                (GroupStatus::NeedsYou, vec![0]),
                (GroupStatus::Idle, vec![1])
            ]
        );
        let asks = Activity {
            working: 0,
            needs_you: 1,
            done: 0,
        };
        ws.read_with(&cx, |ws, cx| {
            assert!(!ws.spaces[0].tabs[0].is_built(), "nobody visited B");
            let row = ws.sidebar_spaces(cx).into_iter().find(|row| row.index == 0);
            assert_eq!(row.unwrap().activity, asks, "the sidebar's row");
            let row = ws.workspace_rows(cx).into_iter().find(|row| row.index == 0);
            assert_eq!(row.unwrap().activity, asks, "the switcher's row");
            assert_eq!(ws.elsewhere_activity(cx), asks, "the workspace chip");
        });
    }

    /// The agent floating over a canvas falls back to its server's tone
    /// as a pane's own does: its turn is over, its flags idle, while the
    /// server still lists its session working over a background job.
    #[gpui_kit::test]
    fn an_idle_canvas_agent_the_server_lists_working_keeps_its_workspace_working(
        cx: &mut TestAppContext,
    ) {
        use std::rc::Rc;

        use gpui_kit::{AppContext, Focusable, Modifiers, point, px};
        use pi_rpc::remote::relay::Activity as Wire;
        use pi_rpc::remote::relay::SessionInfo;

        use super::super::render::tests::drawn_workspace;
        use crate::features::canvas::CanvasView;
        use crate::shared::pane::{PaneFactories, PaneItem};

        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-group-canvas-tone-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        let root = scratch.0.join("app");
        std::fs::create_dir_all(&root).unwrap();
        cx.update(|cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ))
        });
        let (workspace, mut cx) =
            drawn_workspace(cx, Space::new("app".into(), root.clone()), 1280., 1.);
        // A canvas pane factory like the app's own.
        cx.update(|_, cx| {
            let mut factories = PaneFactories::get(cx);
            factories.canvas = Some(Rc::new(|path, window, cx| {
                let view = cx.new(|cx| CanvasView::open(path, window, cx));
                let focus = view.focus_handle(cx);
                let title = view.clone();
                PaneItem {
                    kind: PaneKind::Canvas,
                    view: view.into(),
                    focus,
                    title: Rc::new(move |cx| title.read(cx).title()),
                    unsaved: None,
                }
            }));
            cx.set_global(factories);
        });
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            cx.run_until_parked();
        };
        // A canvas tab opens over a file of its own.
        let board = root.join("board.json");
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.open_tab(PaneKind::Canvas, board.clone(), None, None, window, cx)
            })
        });
        draw(&mut cx);
        // The canvas's agent button starts the floating conversation. It
        // has no debug selector, so the click lands where the canvas
        // always puts it: the centered tool bar's own place for the
        // button, read from the pane it floats over.
        let pane = cx
            .debug_bounds("workspace-sibling-pane")
            .expect("the canvas pane is drawn");
        let bar_half = 262.5;
        let agent_from_bar_left = 473.;
        let at = point(
            pane.center().x + px(agent_from_bar_left - bar_half),
            pane.bottom() - px(36.),
        );
        cx.simulate_click(at, Modifiers::none());
        draw(&mut cx);
        // The agent runs on this machine's server as "c1", which the
        // server lists as working.
        cx.update(|_, cx| {
            workspace.update(cx, |ws, cx| {
                let pane = ws.focused_pane().expect("the canvas pane");
                let canvas = ws.canvas_view(pane).expect("a canvas pane");
                let agent = canvas
                    .read(cx)
                    .agent_session()
                    .expect("the floating agent started");
                agent.update(cx, |session, _| session.follow_served(Some("c1".into())));
            })
        });
        let mut working = SessionInfo::named("c1", "c1");
        working.cwd = Some(root.to_string_lossy().into_owned());
        working.activity = Some(Wire::Working);
        // The drawn-window test's context differs, so it sets the socket
        // up itself, the same way the helper does: the binding below
        // keeps the other end alive, as the helper's caller does.
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        cx.update(|_, cx| {
            remote::load(
                Some(scratch.0.join("settings.json")),
                Some(scratch.0.join("remote")),
                false,
                cx,
            );
            remote::serve_this_machine(
                pi_rpc::remote::Connection::plain(
                    pi_rpc::remote::Stream::Unix(ours),
                    "here".into(),
                )
                .unwrap(),
                vec![working],
                cx,
            );
        });
        let _server_end = theirs;
        cx.update(|_, cx| cx.set_global(Choice(WorkspaceGroupBy::Status)));
        workspace.read_with(&cx, |ws, cx| {
            let pane = ws.focused_pane().expect("the canvas pane");
            let agent = ws.pane_agent(pane, cx).expect("the floating agent");
            let agent = agent.read(cx);
            assert!(!agent.needs_you() && !agent.is_running(), "idle flags");
            assert_eq!(
                ws.space_activity(0, &ws.detached_sessions(cx), cx),
                Activity {
                    working: 1,
                    needs_you: 0,
                    done: 0,
                },
                "counted once, by the server's tone"
            );
        });
        assert_eq!(
            drawn(&workspace, &cx),
            vec![(GroupStatus::Working, vec![0])]
        );
    }

    /// With Idle folded, a rapid Next run walks the working rows it
    /// captured: a visit that builds a restored tab keeps the visited
    /// row in Working, so the walk still holds it and the run reaches
    /// the row after it — instead of the visited row dipping into the
    /// folded Idle section, rebuilding the walk and wrapping straight
    /// back to the workspace the run left.
    #[gpui_kit::test]
    fn rapid_next_walks_the_restored_working_rows_with_idle_folded(cx: &mut TestAppContext) {
        use pi_rpc::remote::relay::Activity as Wire;
        use pi_rpc::remote::relay::SessionInfo;

        use crate::features::workspaces::TabLayout;
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-group-rapid-next-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        for name in ["B", "C", "D"] {
            std::fs::create_dir_all(scratch.0.join(name)).unwrap();
        }
        // B, the current workspace, works through its own pane's flags;
        // C and D hold restored tabs following sessions this machine's
        // server reports working. Idle is folded.
        let mut c = Space::new("C".into(), scratch.0.join("C"));
        c.tabs.push(restored(2, "c", scratch.0.join("C")));
        let mut d = Space::new("D".into(), scratch.0.join("D"));
        d.tabs.push(restored(3, "d", scratch.0.join("D")));
        let spaces = vec![Space::new("B".into(), scratch.0.join("B")), c, d];
        let session = |id: &str, root: &std::path::Path| {
            let mut info = SessionInfo::named(id, id);
            info.cwd = Some(root.to_string_lossy().into_owned());
            info.activity = Some(Wire::Working);
            info
        };
        // No real start: what the tab follows is all that says its state.
        cx.update(|cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ))
        });
        let _server_end = serve_here(
            cx,
            &scratch.0,
            vec![
                session("c", &scratch.0.join("C")),
                session("d", &scratch.0.join("D")),
            ],
        );
        cx.update(|cx| {
            cx.set_global(Choice(WorkspaceGroupBy::Status));
            cx.set_global(Folded(vec![GroupStatus::Idle]));
        });
        let (ws, mut cx) = drawn_workspaces(cx, spaces, 0, 1000., 1.);
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.set_tab_layout(TabLayout::Vertical, cx);
                ws.open_tab(
                    PaneKind::Terminal,
                    scratch.0.join("B"),
                    None,
                    None,
                    window,
                    cx,
                );
                let pane = ws.spaces[0].tabs[0].leaves()[0];
                ws.panes.get_mut(&pane).unwrap().running = true;
            })
        });
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        draw(&mut cx);
        assert_eq!(
            drawn(&ws, &cx),
            vec![(GroupStatus::Working, vec![0, 1, 2])],
            "the folded empty Idle section hides; the working rows walk"
        );
        // Next reaches C, and the visit builds C's restored tab.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.on_next_workspace(&NextWorkspace, window, cx)
            })
        });
        ws.read_with(&cx, |ws, _| {
            assert_eq!(ws.current, 1, "the first step reaches C");
            assert!(ws.spaces[1].tabs[0].is_built(), "the visit built C's tab");
        });
        // The rapid second press — still before any snapshot lands —
        // reaches D: the walk still holds C's row.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.on_next_workspace(&NextWorkspace, window, cx)
            })
        });
        ws.read_with(&cx, |ws, _| {
            assert_eq!(
                ws.current, 2,
                "the run keeps its walk and reaches D, not the wrap back to B"
            );
        });
    }
}
