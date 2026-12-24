//! Pure rules for named workspaces: picking a name nobody else uses,
//! multi-selecting tabs, reordering workspaces, stepping to the next or
//! previous workspace or agent tab, what closing a workspace's last tab
//! does, the folders remembered as recent and which workspaces the title
//! bar's chip lists.

use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::Hash;
use std::path::PathBuf;

use crate::remote_machines;
use serde_json::Value;

/// `base`, or `base 2`, `base 3`… when taken.
pub fn unique_name<'a>(taken: impl IntoIterator<Item = &'a str> + Clone, base: &str) -> String {
    let base = base.trim();
    let base = if base.is_empty() { "workspace" } else { base };
    let free = |name: &str| {
        !taken
            .clone()
            .into_iter()
            .any(|t| t.eq_ignore_ascii_case(name))
    };
    if free(base) {
        return base.to_string();
    }
    (2..)
        .map(|n| format!("{base} {n}"))
        .find(|name| free(name))
        .expect("an unused name")
}

/// Result of applying a tab click to a multi-selection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectionUpdate {
    /// Selected tab ids, in no particular order.
    pub selected: Vec<usize>,
    /// The anchor id for the next range selection.
    pub anchor: Option<usize>,
    /// Whether the click should also activate the clicked tab.
    pub activate: bool,
}

/// Apply a tab click to the current selection.
///
/// `tabs` are the tab ids in display order; `selected` are the currently
/// selected ids; `anchor` is the last ordinary or toggle click; `clicked`
/// is the tab that was clicked. `platform_modifier` is Cmd on macOS or
/// Ctrl elsewhere; `shift` is Shift.
///
/// Ordinary click clears the selection and activates the tab. The platform
/// modifier toggles the clicked tab. Shift selects the range from the
/// anchor to the clicked tab. Shift takes precedence over the platform
/// modifier when both are held.
pub fn select_tab(
    tabs: &[usize],
    selected: &[usize],
    anchor: Option<usize>,
    clicked: usize,
    platform_modifier: bool,
    shift: bool,
) -> SelectionUpdate {
    if shift {
        // An anchor that is not among the tabs shown (filtered out, closed)
        // falls back to the clicked tab.
        let anchor = anchor.filter(|a| tabs.contains(a)).unwrap_or(clicked);
        let range = range_between(tabs, anchor, clicked);
        SelectionUpdate {
            selected: range,
            anchor: Some(anchor),
            activate: false,
        }
    } else if platform_modifier {
        let mut new_selected: Vec<usize> = selected.to_vec();
        if new_selected.contains(&clicked) {
            new_selected.retain(|&id| id != clicked);
        } else {
            new_selected.push(clicked);
        }
        SelectionUpdate {
            selected: new_selected,
            anchor: Some(clicked),
            activate: false,
        }
    } else {
        SelectionUpdate {
            selected: Vec::new(),
            anchor: Some(clicked),
            activate: true,
        }
    }
}

fn range_between(tabs: &[usize], from: usize, to: usize) -> Vec<usize> {
    let Some(from_idx) = tabs.iter().position(|&id| id == from) else {
        return Vec::new();
    };
    let Some(to_idx) = tabs.iter().position(|&id| id == to) else {
        return Vec::new();
    };
    let (start, end) = if from_idx <= to_idx {
        (from_idx, to_idx)
    } else {
        (to_idx, from_idx)
    };
    tabs[start..=end].to_vec()
}

/// Decide the new pinned state for a multi-selection.
///
/// If any selected tab is unpinned, every selected tab is pinned; otherwise
/// every selected tab is unpinned. Returns `None` when the selection is empty.
pub fn pin_state_for_selection(
    is_pinned: impl Fn(usize) -> bool,
    selected: &[usize],
) -> Option<bool> {
    if selected.is_empty() {
        return None;
    }
    Some(selected.iter().any(|&id| !is_pinned(id)))
}

/// Where a new tab asked to go at `to` lands among `len` tabs whose first
/// `pinned_count` are pinned: pinned tabs stay ahead of the rest, so it is
/// kept inside its own group, at the nearest end when `to` is outside it.
pub fn slot_in_pin_group(to: usize, pinned: bool, pinned_count: usize, len: usize) -> usize {
    if pinned {
        to.min(pinned_count)
    } else {
        to.clamp(pinned_count, len)
    }
}

/// The active tab index after closing tabs at `removed` indices.
///
/// `len` is the original number of tabs; `active` is the original active
/// index. `removed` must contain distinct indices in any order.
pub fn active_after_removals(len: usize, active: usize, removed: &[usize]) -> usize {
    let removed_set: HashSet<usize> = removed.iter().copied().collect();
    let removed_before = removed_set.iter().filter(|&&idx| idx < active).count();
    let remaining = len.saturating_sub(removed_set.len());
    active
        .saturating_sub(removed_before)
        .min(remaining.saturating_sub(1))
}

/// What a left click on a tab does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabClick {
    /// Show the tab (and keep it as the range anchor).
    Activate,
    /// Start renaming the tab (plain double-click).
    Rename,
    /// Toggle or range-select; never activates.
    Select,
    /// Nothing: the second click of a modified double-click.
    Ignore,
}

/// Decide a tab click from its count and modifiers. Modifiers win over the
/// click count, so a Cmd/Ctrl/Shift double-click never starts a rename.
pub fn tab_click_action(click_count: usize, platform_modifier: bool, shift: bool) -> TabClick {
    match (platform_modifier || shift, click_count) {
        (true, 0 | 1) => TabClick::Select,
        (true, _) => TabClick::Ignore,
        (false, 0 | 1) => TabClick::Activate,
        (false, _) => TabClick::Rename,
    }
}

/// Return the indices of tabs removed in one batch from highest to lowest:
/// removing in this order keeps every remaining index valid, and pushing
/// closes onto the reopen stack in this order makes the lowest index pop
/// (reopen) first.
pub fn close_stack_order(indices: &[usize]) -> Vec<usize> {
    let mut sorted = indices.to_vec();
    sorted.sort_unstable_by(|a, b| b.cmp(a));
    sorted
}

/// Adjust a workspace index after another workspace is deleted.
/// Returns `None` when the indexed state referred to the deleted workspace.
pub fn adjust_workspace_index_after_delete(index: usize, deleted: usize) -> Option<usize> {
    if index == deleted {
        None
    } else if index > deleted {
        Some(index - 1)
    } else {
        Some(index)
    }
}

/// Reorder workspaces by moving the workspace at `from` to `to`.
///
/// Returns a vector where position `new_index` holds the old index that now
/// sits there.
pub fn reorder_workspaces(count: usize, from: usize, to: usize) -> Vec<usize> {
    let mut order: Vec<usize> = (0..count).collect();
    if from != to && from < count && to < count {
        let item = order.remove(from);
        order.insert(to, item);
    }
    order
}

/// The stored order after moving the workspace drawn at `from` to the drawn
/// position `to`, as [`reorder_workspaces`] does for stored positions.
/// `drawn` is [`sidebar_order`]; the result is a stored order (position
/// `new_index` holds the old index that now sits there).
pub fn reorder_drawn(drawn: &[usize], from: usize, to: usize) -> Vec<usize> {
    reorder_workspaces(drawn.len(), from, to)
        .into_iter()
        .map(|at| drawn[at])
        .collect()
}

/// One step from `current` (forward or back, wrapping around) to the nearest
/// other item `marked` holds as `true`: every workspace in sidebar order, or
/// a workspace's agent tabs. `None` when no other item is marked (zero or one
/// workspace, no agent tab besides the shown one).
pub fn step(marked: &[bool], current: usize, forward: bool) -> Option<usize> {
    let len = marked.len();
    if len == 0 {
        return None;
    }
    let current = current.min(len - 1);
    (1..len)
        .map(|k| {
            if forward {
                (current + k) % len
            } else {
                (current + len - k) % len
            }
        })
        .find(|&index| marked[index])
}

/// Map old workspace indices to their new indices from a reordering.
///
/// `order[new_index] == old_index`. The returned vector satisfies
/// `remap[old_index] == new_index`.
pub fn workspace_index_remap(order: &[usize]) -> Vec<usize> {
    let mut remap = vec![0; order.len()];
    for (new_idx, old_idx) in order.iter().enumerate() {
        remap[*old_idx] = new_idx;
    }
    remap
}

/// What closing a workspace's last tab does while other workspaces are
/// open (with only one, it always stays). The user's choice in
/// Configuration, saved in the app's `settings.json` ([`Self::SETTINGS_KEY`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LastTabClose {
    /// Ask each time, with a way to remember the answer.
    #[default]
    Ask,
    /// Close the workspace too and show the previous one.
    CloseWorkspace,
    /// Keep the empty workspace open.
    KeepOpen,
}

impl LastTabClose {
    /// Key of the app's `settings.json`.
    pub const SETTINGS_KEY: &'static str = "lastTabClose";
    pub const ALL: [Self; 3] = [Self::Ask, Self::CloseWorkspace, Self::KeepOpen];

    /// What the settings file calls it.
    pub fn id(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::CloseWorkspace => "close",
            Self::KeepOpen => "keep",
        }
    }

    /// The saved value; anything unreadable asks, so a typo never closes a
    /// workspace on its own.
    pub fn from_json(value: &Value) -> Self {
        value
            .as_str()
            .and_then(|id| Self::ALL.into_iter().find(|choice| choice.id() == id))
            .unwrap_or_default()
    }

    pub fn to_json(self) -> Value {
        Value::from(self.id())
    }
}

/// How the workspaces themselves are drawn in the sidebar and the
/// switcher. The user's choice in Configuration, saved in the app's
/// `settings.json` ([`Self::SETTINGS_KEY`]). Only what is drawn follows
/// it: the saved workspace list keeps its own order, so a drag switches
/// back to [`Self::Manual`] first.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WorkspaceOrder {
    /// The saved order, as drag leaves it.
    #[default]
    Manual,
    /// The workspace whose agent most recently took a prompt or finished
    /// a reply comes first.
    Activity,
    /// The workspace created most recently comes first; going back to a
    /// workspace doesn't move it.
    Opened,
}

impl WorkspaceOrder {
    /// Key of the app's `settings.json`.
    pub const SETTINGS_KEY: &'static str = "workspaceOrder";
    pub const ALL: [Self; 3] = [Self::Manual, Self::Activity, Self::Opened];

    /// What the settings file calls it.
    pub fn id(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Activity => "activity",
            Self::Opened => "opened",
        }
    }

    /// The saved value; anything unreadable is the default.
    pub fn from_json(value: &Value) -> Self {
        value
            .as_str()
            .and_then(|id| Self::ALL.into_iter().find(|order| order.id() == id))
            .unwrap_or_default()
    }

    pub fn to_json(self) -> Value {
        Value::from(self.id())
    }
}

/// How the tabs inside each workspace are ordered: pinned tabs first, in
/// the order they were pinned, then the rest newest first. The user's
/// choice in Configuration, saved in the app's `settings.json`
/// ([`Self::SETTINGS_KEY`]). Workspaces themselves are never reordered.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TabOrder {
    /// The last message sent or reply finished first.
    #[default]
    Activity,
    /// The most recently opened first; going back to a tab doesn't move it.
    Opened,
}

impl TabOrder {
    /// Key of the app's `settings.json`.
    pub const SETTINGS_KEY: &'static str = "tabOrder";
    pub const ALL: [Self; 2] = [Self::Activity, Self::Opened];

    /// What the settings file calls it.
    pub fn id(self) -> &'static str {
        match self {
            Self::Activity => "activity",
            Self::Opened => "opened",
        }
    }

    /// The saved value; anything unreadable is the default.
    pub fn from_json(value: &Value) -> Self {
        value
            .as_str()
            .and_then(|id| Self::ALL.into_iter().find(|order| order.id() == id))
            .unwrap_or_default()
    }

    pub fn to_json(self) -> Value {
        Value::from(self.id())
    }
}

/// A workspace's stamps, as the workspace order reads them: the newest
/// activity stamp of its tabs, when it was last opened (shown) and when it
/// was created, as increasing stamps. Zero: unknown, which keeps its
/// saved place among equals.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WorkspaceStamps {
    /// The newest activity stamp among the workspace's tabs (a tab opened
    /// after its last activity counts as active since it opened); zero
    /// when none of its tabs has one.
    pub activity: u64,
    /// When the workspace was last opened, for the activity fallback.
    pub last_opened: u64,
    /// When the workspace was created; zero in files saved before the
    /// stamp existed.
    pub opened: u64,
}

impl WorkspaceStamps {
    /// What [`WorkspaceOrder::Activity`] sorts by: the newest tab activity,
    /// falling back to when the workspace was last opened when none of its
    /// tabs ever had one.
    pub fn activity_key(self) -> u64 {
        if self.activity == 0 {
            self.last_opened
        } else {
            self.activity
        }
    }
}

/// The order rows are drawn in by one optional stamp (0: none), newest
/// first: rows without a stamp come after the stamped ones, ties keep the
/// order they were given in. What both sorted workspace orders draw
/// through their keys.
pub fn stamped_display_order(stamps: &[u64]) -> Vec<usize> {
    let mut indices: Vec<usize> = (0..stamps.len()).collect();
    indices.sort_by(|&a, &b| {
        let unstamped = |key: u64| key == 0;
        unstamped(stamps[a])
            .cmp(&unstamped(stamps[b]))
            .then_with(|| stamps[b].cmp(&stamps[a]))
            .then(a.cmp(&b))
    });
    indices
}

/// The stamp a machine's remote session sorts by under Last activity
/// ([`remote_session_display_order`]): the moment its state last changed
/// (`since`), which its server resets on every change — so an idle session
/// always carries one too, the moment it went idle — ignored while it is
/// idle: the active sessions (any activity other than idle) draw newest
/// first and the idle ones come after them, in the server's order. A
/// host that says no `since` (an app's window) sorts with the idle ones.
pub fn remote_session_since(
    activity: Option<remote_machines::Activity>,
    since: Option<u64>,
) -> u64 {
    match (activity, since) {
        (Some(remote_machines::Activity::Idle), _) | (_, None) => 0,
        (_, Some(since)) => since,
    }
}

/// The order a machine's remote sessions are drawn in, as indices into
/// `since` (each session's stamp, in its server's order:
/// [`remote_session_since`]): Last activity draws the session that last
/// changed state newest first, the idle ones after them in the server's
/// order; Manual and Recently opened keep the server's order (a remote
/// session has no opening stamp).
pub fn remote_session_display_order(since: &[u64], order: WorkspaceOrder) -> Vec<usize> {
    match order {
        WorkspaceOrder::Activity => stamped_display_order(since),
        WorkspaceOrder::Manual | WorkspaceOrder::Opened => (0..since.len()).collect(),
    }
}

/// The order the workspaces are drawn in, as indices into `stamps` (in
/// their saved order). Manual keeps the saved order; Activity draws the
/// newest tab activity first (falling back to when a workspace was last
/// opened); Opened the newest workspace first. Ties and unknown stamps
/// keep the saved order; under Opened, workspaces without a creation
/// stamp (files saved before it existed) come after the stamped ones.
pub fn workspace_display_order(stamps: &[WorkspaceStamps], order: WorkspaceOrder) -> Vec<usize> {
    match order {
        WorkspaceOrder::Manual => (0..stamps.len()).collect(),
        WorkspaceOrder::Activity => stamped_display_order(
            &stamps
                .iter()
                .map(|stamp| stamp.activity_key())
                .collect::<Vec<_>>(),
        ),
        WorkspaceOrder::Opened => {
            stamped_display_order(&stamps.iter().map(|stamp| stamp.opened).collect::<Vec<_>>())
        }
    }
}

/// The order rows are drawn in, frozen while the pointer is over them:
/// a row never jumps out from under a click, so an agent finishing a
/// reply in a background workspace doesn't reorder the list under the
/// pointer. Rows are frozen by identity, not position: while frozen,
/// keys that are gone are skipped — for good, since a key never comes
/// back once its row left (the workspaces' ids are unique and never
/// reused) — keys that came append at the end in the list's own order,
/// which a later stamp never re-sorts, so a row already drawn keeps its
/// place — and everything else keeps its frozen place, so the list's
/// composition may change under the freeze without a frozen position
/// ever pointing at a different row. `K` is the row's stable identity:
/// the workspaces pass each one's saved id, which no rename or
/// duplicate name ever changes, so a frozen entry always names the same
/// row.
///
/// The fresh order applies when the pointer leaves, when the setting
/// changes ([`Self::changed`]) and — deferred past a drag, because gpui
/// reports `hover(false)` the moment one starts — when the drag ends
/// outside the list ([`Self::drag_ended`]). Orders that can move a row
/// on their own pass `freezable` as true; Manual passes false and never
/// freezes — nothing moves a row there without the user's own drag, so
/// its saved order draws, and a freeze a sorted order engaged is
/// dropped when Manual comes back.
#[derive(Clone)]
pub struct FrozenOrder<K: Eq + Hash + Clone> {
    pointer_over: bool,
    dragging: bool,
    frozen: Option<Vec<K>>,
}

impl<K: Eq + Hash + Clone> Default for FrozenOrder<K> {
    fn default() -> Self {
        Self {
            pointer_over: false,
            dragging: false,
            frozen: None,
        }
    }
}

impl<K: Eq + Hash + Clone> FrozenOrder<K> {
    /// The order to draw now, as positions into `keys` (each row's key,
    /// in the list's own order): the frozen one while it holds
    /// ([`Self::holds`], [`Self::replay`]) — frozen keys that are gone
    /// skipped, keys that came appended at the end in the list's own
    /// order, so a later stamp never re-sorts what a freeze already
    /// drew — else `fresh` (the order the setting and the stamps give,
    /// in the same positions). Two rows can share a key (a hand-edited
    /// `workspaces.json` with two workspaces of the same name): each
    /// position is matched once, so every row draws and none draws
    /// twice.
    pub fn drawn(&self, keys: &[K], fresh: &[usize]) -> Vec<usize> {
        if !self.holds() {
            return fresh.to_vec();
        }
        self.replay(keys)
    }

    /// Whether the frozen order is in force right now: a snapshot is
    /// held and the pointer is over the list, or the drag that started
    /// over it still runs. While this holds, [`Self::replay`] draws the
    /// rows and no fresh order is needed; a caller can skip computing
    /// one.
    pub fn holds(&self) -> bool {
        self.frozen.is_some() && (self.pointer_over || self.dragging)
    }

    /// The keys the freeze holds, in their frozen order, those gone since
    /// included; none without a freeze.
    pub fn frozen(&self) -> &[K] {
        self.frozen.as_deref().unwrap_or_default()
    }

    /// The frozen rows as they draw now, as positions into `keys` (each
    /// row's key, in the list's own order): each frozen key matched to a
    /// row of its own, used once, keys that are gone skipped, keys that
    /// came appended at the end in the list's own order. Only meaningful
    /// while [`Self::holds`]; outside a freeze the fresh order draws.
    pub fn replay(&self, keys: &[K]) -> Vec<usize> {
        let Some(frozen) = &self.frozen else {
            return (0..keys.len()).collect();
        };
        let mut places = key_places(keys);
        let mut drawn: Vec<usize> = Vec::with_capacity(keys.len());
        for key in frozen {
            if let Some(at) = places.get_mut(key).and_then(|rows| rows.pop_front()) {
                drawn.push(at);
            }
        }
        // The rows no frozen key claimed, in the list's own order.
        let mut rest: Vec<usize> = places.into_values().flatten().collect();
        rest.sort_unstable();
        drawn.append(&mut rest);
        drawn
    }

    /// Whether a drag holds the freeze open: gpui reported `hover(false)`
    /// when it started, and its end decides ([`Self::drag_ended`]).
    pub fn drag_active(&self) -> bool {
        self.dragging
    }

    /// Whether the freeze is engaged: the pointer is over the list, or a
    /// drag is holding it open. Manual has no freeze — but its pointer
    /// state still tracks the hover, so a list that shares the freeze
    /// (a machine's sessions, engaged the same way) can ask whether to
    /// freeze a row that joined later.
    pub fn engaged(&self) -> bool {
        self.pointer_over || self.dragging
    }

    /// Whether anything is held at all — no snapshot, no pointer, no drag
    /// — so [`Self::release`] would change nothing.
    pub fn holds_nothing(&self) -> bool {
        self.frozen.is_none() && !self.pointer_over && !self.dragging
    }

    /// Forget the pointer, any drag and the snapshot: for when the list
    /// stops being drawn at all — no hover, mouse-up or drag-end can ever
    /// arrive to end the freeze, so one left held would hold forever.
    pub fn release(&mut self) {
        self.pointer_over = false;
        self.dragging = false;
        self.frozen = None;
    }

    /// The pointer entered or left the list: entering freezes the rows
    /// as they were last drawn — `drawn`, the keys in the order the last
    /// paint showed, reconciled with the rows that exist now ([`seed`])
    /// — not the fresh order, which a change since that paint may have
    /// already moved under the pointer — leaving applies the fresh
    /// order again — unless a
    /// drag is in progress (`dragging`, gpui's `hover(false)` when one
    /// starts): the freeze outlives the drag. `freezable` is false for
    /// Manual, which never freezes: nothing moves a row there on its own,
    /// so the freeze never engages and one engaged by a sorted order is
    /// dropped. Whether what is drawn changed.
    pub fn pointer(
        &mut self,
        over: bool,
        dragging: bool,
        freezable: bool,
        keys: &[K],
        drawn: &[K],
        fresh: &[usize],
    ) -> bool {
        let before = self.drawn(keys, fresh);
        if !freezable {
            self.frozen = None;
        }
        if over {
            self.pointer_over = true;
            if freezable && self.frozen.is_none() {
                self.frozen = Some(seed(keys, drawn, fresh));
            }
        } else if dragging {
            self.dragging = true;
        } else {
            self.pointer_over = false;
            self.frozen = None;
        }
        before != self.drawn(keys, fresh)
    }

    /// The drag ended — `over` is whether the pointer went up over the
    /// list: over it the freeze holds, and the hover gpui reports after
    /// the mouse-up is no pointer entry, so it changes nothing;
    /// outside it the fresh order applies, the leave the drag had
    /// reported. Whether what is drawn changed.
    pub fn drag_ended(&mut self, over: bool, keys: &[K], fresh: &[usize]) -> bool {
        if !self.dragging {
            return false;
        }
        let before = self.drawn(keys, fresh);
        self.dragging = false;
        if over {
            self.pointer_over = true;
        } else {
            self.pointer_over = false;
            self.frozen = None;
        }
        before != self.drawn(keys, fresh)
    }

    /// The order setting changed, or the list itself moved: the fresh
    /// order applies at once, even under the pointer, and stays frozen
    /// there. `freezable` is false for Manual, which never freezes: the
    /// freeze a sorted order engaged is dropped and its saved order
    /// draws, so the drag that goes back to Manual shows its result at
    /// once. Whether what is drawn changed.
    pub fn changed(&mut self, freezable: bool, keys: &[K], fresh: &[usize]) -> bool {
        let before = self.drawn(keys, fresh);
        if freezable {
            if self.pointer_over || self.dragging {
                self.frozen = Some(freeze(keys, fresh));
            }
        } else {
            self.frozen = None;
        }
        before != self.drawn(keys, fresh)
    }
}

/// Each key's undrawn positions, in the list's own order: a frozen key
/// takes the next row of its own nobody drew yet, so every row draws
/// once even when two share a key — without rescanning the whole list
/// for each frozen key.
fn key_places<K: Eq + Hash + Clone>(keys: &[K]) -> HashMap<&K, VecDeque<usize>> {
    let mut places: HashMap<&K, VecDeque<usize>> = HashMap::with_capacity(keys.len());
    for (at, key) in keys.iter().enumerate() {
        places.entry(key).or_default().push_back(at);
    }
    places
}

/// The keys to freeze on entry: the order the rows were last drawn —
/// `drawn` — reconciled with the rows that exist now, so the freeze
/// holds exactly what is on screen: a key gone since the paint keeps its
/// place, drawing there if it comes back ([`FrozenOrder::replay`]), a
/// key that came appends at the end in the list's own order, and a
/// change after the last paint never moves a row under the pointer
/// entering before its repaint. Nothing was ever drawn (an unpainted
/// list): the fresh order, which is what would draw.
fn seed<K: Eq + Hash + Clone>(keys: &[K], drawn: &[K], fresh: &[usize]) -> Vec<K> {
    if drawn.is_empty() {
        return freeze(keys, fresh);
    }
    let mut places = key_places(keys);
    let mut seeded: Vec<K> = Vec::with_capacity(keys.len().max(drawn.len()));
    for key in drawn {
        if let Some(rows) = places.get_mut(key) {
            rows.pop_front();
        }
        seeded.push(key.clone());
    }
    let mut rest: Vec<usize> = places.into_values().flatten().collect();
    rest.sort_unstable();
    seeded.extend(rest.into_iter().map(|at| keys[at].clone()));
    seeded
}

/// The keys of the rows the order `fresh` draws, in that order.
fn freeze<K: Eq + Hash + Clone>(keys: &[K], fresh: &[usize]) -> Vec<K> {
    fresh.iter().map(|&at| keys[at].clone()).collect()
}

impl<K: Eq + Hash + Clone> FrozenOrder<K> {
    /// The frozen rows' keys, in their frozen order — empty while no
    /// freeze holds (the pointer not over the list and no drag holding
    /// one open); while the freeze holds they are the keys it froze
    /// with. [`crate::workspace_groups`] reads the section each frozen
    /// workspace froze in from the status its key carries.
    pub fn frozen_keys(&self) -> &[K] {
        match (&self.frozen, self.pointer_over || self.dragging) {
            (Some(frozen), true) => frozen,
            _ => &[],
        }
    }

    /// A row is gone (a workspace deleted): its key leaves the frozen
    /// sequence, so a row that later reuses the key — a new workspace
    /// of the deleted one's name, whose id is a new one — appends at
    /// the end instead of taking the gone row's frozen place. Not
    /// frozen: nothing to drop.
    pub fn removed(&mut self, key: &K) {
        if let Some(frozen) = &mut self.frozen {
            frozen.retain(|known| known != key);
        }
    }

    /// A row came while the freeze holds (a workspace created behind the
    /// pointer): it appends at the end of the frozen sequence, in arrival
    /// order — every draw re-sorts the fresh order, which would otherwise
    /// move a row already drawn under the pointer when a later arrival
    /// sorts ahead of it. Rows that come unrecorded draw after the frozen
    /// ones anyway, in the list's own order ([`Self::drawn`]); this
    /// records the order they came in, for lists whose own order is not
    /// it. Outside a freeze there is nothing to append to: the fresh order
    /// draws the row where it belongs.
    pub fn arrived(&mut self, key: &K) {
        let Some(frozen) = &mut self.frozen else {
            return;
        };
        if !frozen.contains(key) {
            frozen.push(key.clone());
        }
    }
}

/// When a tab was opened and when it last had activity (a message sent or
/// a reply finished), as increasing stamps. Zero: unknown (a tab saved
/// before they existed), which keeps its saved place among equals.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TabStamps {
    #[serde(default, skip_serializing_if = "is_zero")]
    pub opened: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub active: u64,
}

fn is_zero(value: &u64) -> bool {
    *value == 0
}

impl TabStamps {
    pub fn is_unset(&self) -> bool {
        *self == Self::default()
    }

    /// What `order` sorts by: a tab opened after its last activity counts
    /// as active since it opened.
    pub fn key(self, order: TabOrder) -> u64 {
        match order {
            TabOrder::Activity => self.active.max(self.opened),
            TabOrder::Opened => self.opened,
        }
    }
}

/// The next stamp: the current time in milliseconds, but always after
/// `last`, so two events in the same millisecond (or a clock that went
/// back) still order.
pub fn next_stamp(last: u64, now_ms: u64) -> u64 {
    now_ms.max(last + 1)
}

/// The order a workspace's tabs are shown in, as indices into `tabs`
/// (`(pinned, stamps)` in their saved order): pinned ones first in their
/// saved order, then the rest by `order`, newest first. Equal stamps keep
/// their saved order.
pub fn tab_display_order(tabs: &[(bool, TabStamps)], order: TabOrder) -> Vec<usize> {
    let mut indices: Vec<usize> = (0..tabs.len()).collect();
    indices.sort_by(|&a, &b| {
        let ((pinned_a, stamps_a), (pinned_b, stamps_b)) = (tabs[a], tabs[b]);
        pinned_b
            .cmp(&pinned_a)
            .then_with(|| {
                if pinned_a {
                    std::cmp::Ordering::Equal
                } else {
                    stamps_b.key(order).cmp(&stamps_a.key(order))
                }
            })
            .then(a.cmp(&b))
    });
    indices
}

/// How many folders opened or closed as workspaces are remembered.
pub const RECENT_FOLDERS: usize = 10;

/// `recent` (most recent first) once `folder` was opened or closed as a
/// workspace: it goes first, once, and the oldest beyond
/// [`RECENT_FOLDERS`] go. Folders compare as given (the app passes
/// canonical roots).
pub fn remember_folder(recent: &mut Vec<PathBuf>, folder: PathBuf) {
    recent.retain(|known| *known != folder);
    recent.insert(0, folder);
    recent.truncate(RECENT_FOLDERS);
}

/// `recent` without `folder`, which the user removed from the list; the
/// others keep their order. Folders compare as given, like
/// [`remember_folder`].
pub fn forget_folder(recent: &mut Vec<PathBuf>, folder: &std::path::Path) {
    recent.retain(|known| known != folder);
}

/// How many workspaces the title bar's workspace chip lists.
pub const CHIP_WORKSPACES: usize = 8;

/// The workspaces the chip lists, as indices in the window's order: the
/// `cap` used most recently (`last_active`, one per workspace), `current`
/// always among them. Ties go to the earlier workspace.
pub fn chip_workspaces(last_active: &[u64], current: usize, cap: usize) -> Vec<usize> {
    let mut order: Vec<usize> = (0..last_active.len()).collect();
    order.sort_by_key(|&i| (i != current, std::cmp::Reverse(last_active[i]), i));
    order.truncate(cap);
    order.sort_unstable();
    order
}

/// A sidebar's width (px at 100 % interface size) before anyone drags it.
pub const SIDEBAR_DEFAULT_WIDTH: f32 = 260.;
/// Narrower than this, a sidebar's header no longer fits.
pub const SIDEBAR_MIN_WIDTH: f32 = 200.;
pub const SIDEBAR_MAX_WIDTH: f32 = 480.;
/// The share of the window a sidebar may take at most.
pub const SIDEBAR_MAX_SHARE: f32 = 0.4;

/// A saved width as the app keeps it: between the minimum and the maximum,
/// the default when it isn't a number.
pub fn saved_sidebar_width(width: f32) -> f32 {
    if !width.is_finite() {
        return SIDEBAR_DEFAULT_WIDTH;
    }
    width.clamp(SIDEBAR_MIN_WIDTH, SIDEBAR_MAX_WIDTH)
}

/// The width a sidebar shows at in a `window` this wide: its saved width,
/// held to the window's share (and never below the minimum). The saved width
/// stays, so a wider window gives it back.
pub fn shown_sidebar_width(saved: f32, window: f32) -> f32 {
    let cap = (window * SIDEBAR_MAX_SHARE).clamp(SIDEBAR_MIN_WIDTH, SIDEBAR_MAX_WIDTH);
    saved_sidebar_width(saved).min(cap)
}

/// What dragging a sidebar's inner edge does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SidebarDrag {
    /// The sidebar takes this width.
    Width(f32),
}

/// Dragging a sidebar's edge to `pointer`, its distance from the sidebar's
/// outer edge, in a `window` this wide. Dragging only ever resizes: both
/// edges clamp, so nothing collapses, compacts, reopens or reorients by
/// itself.
pub fn drag_sidebar_width(pointer: f32, window: f32) -> f32 {
    if !pointer.is_finite() {
        return SIDEBAR_MIN_WIDTH;
    }
    pointer
        .clamp(SIDEBAR_MIN_WIDTH, SIDEBAR_MAX_WIDTH)
        .min(shown_sidebar_width(pointer.max(SIDEBAR_MIN_WIDTH), window))
}

/// State owned by the active drag, not by the sidebar.
#[derive(Clone, Default)]
pub struct SidebarGesture {
    ended: bool,
}

impl SidebarGesture {
    pub fn update(
        &mut self,
        pointer: f32,
        window: f32,
        visible: bool,
        left_held: bool,
    ) -> Option<SidebarDrag> {
        // A later left press must not revive a stale drag payload.
        self.ended |= !left_held;
        if self.ended || !visible || !pointer.is_finite() {
            return None;
        }
        Some(SidebarDrag::Width(drag_sidebar_width(pointer, window)))
    }
}

/// A reversible ease-out-quint visibility transition, independent of layout width.
#[derive(Clone, Copy)]
pub struct SidebarSlide {
    from: f32,
    to: f32,
}

impl SidebarSlide {
    pub const SECONDS: f32 = 0.22;

    pub fn new(from: f32, opening: bool) -> Self {
        Self {
            from,
            to: if opening { 1. } else { 0. },
        }
    }

    pub fn fraction(self, elapsed: f32) -> f32 {
        let t = (elapsed / Self::SECONDS).clamp(0., 1.);
        if t == 0. {
            return self.from;
        }
        if t == 1. {
            return self.to;
        }
        self.to + (self.from - self.to) * (1. - t).powi(5)
    }
}

/// Rename project group `from` to `to` (trimmed) in every membership and
/// in the folded names. A name already in use merges both groups. An empty
/// name or the same one changes nothing. Whether any membership changed.
pub fn rename_project_group<'a>(
    memberships: impl IntoIterator<Item = &'a mut Option<String>>,
    collapsed: &mut Vec<String>,
    from: &str,
    to: &str,
) -> bool {
    let to = to.trim();
    if to.is_empty() || to == from {
        return false;
    }
    let mut changed = false;
    for group in memberships {
        if group.as_deref() == Some(from) {
            *group = Some(to.to_string());
            changed = true;
        }
    }
    if collapsed.iter().any(|name| name == from) {
        collapsed.retain(|name| name != from && name != to);
        collapsed.push(to.to_string());
    }
    changed
}

/// Free every member of project group `name` and forget its fold. The
/// workspaces themselves stay. Whether any membership changed.
pub fn ungroup_project<'a>(
    memberships: impl IntoIterator<Item = &'a mut Option<String>>,
    collapsed: &mut Vec<String>,
    name: &str,
) -> bool {
    let mut changed = false;
    for group in memberships {
        if group.as_deref() == Some(name) {
            *group = None;
            changed = true;
        }
    }
    collapsed.retain(|entry| entry != name);
    changed
}

/// The logo files `before` used that no entry of `now` uses any more, each
/// once, in `before`'s order: copies nothing shows, safe to delete.
pub fn released_logos(before: &[String], now: &[String]) -> Vec<String> {
    let mut released: Vec<String> = Vec::new();
    for logo in before {
        if !now.contains(logo) && !released.contains(logo) {
            released.push(logo.clone());
        }
    }
    released
}

/// The largest image a project group logo may be.
pub const LOGO_MAX_BYTES: usize = 1024 * 1024;

/// The largest side a project group logo may have before it is decoded.
pub const LOGO_MAX_SIDE: u32 = 4096;

/// The extension a project group logo is saved with, read from its bytes:
/// PNG, JPEG, GIF, WebP, ICO or SVG. Anything else, or an image larger than
/// [`LOGO_MAX_BYTES`], is not a logo.
pub fn logo_extension(bytes: &[u8]) -> Option<&'static str> {
    if bytes.is_empty() || bytes.len() > LOGO_MAX_BYTES {
        return None;
    }
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some("png");
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some("jpg");
    }
    if bytes.starts_with(b"GIF8") {
        return Some("gif");
    }
    if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        return Some("webp");
    }
    if bytes.starts_with(&[0, 0, 1, 0]) {
        return Some("ico");
    }
    // Examine the whole payload (already bounded to [`LOGO_MAX_BYTES`]): an
    // SVG may open with a long comment before its root, so the `<svg` tag can
    // sit beyond the old 1024-byte prefix. The SVG parser still validates it.
    let head = String::from_utf8_lossy(bytes);
    let head = head.trim_start_matches('\u{feff}').trim_start();
    if head.starts_with('<') && head.contains("<svg") {
        return Some("svg");
    }
    None
}

/// A section of the sidebar in workspace order. A group takes its first
/// member's position, without changing any workspace's stored index.
#[derive(Debug, PartialEq, Eq)]
pub enum ProjectSection<'a> {
    Workspace(usize),
    Group { name: &'a str, members: Vec<usize> },
}

impl ProjectSection<'_> {
    pub fn visible_members(&self, collapsed: &[String], searching: bool) -> &[usize] {
        match self {
            Self::Workspace(index) => std::slice::from_ref(index),
            Self::Group { name, members } => {
                if !searching && collapsed.iter().any(|entry| entry == name) {
                    &[]
                } else {
                    members
                }
            }
        }
    }
}

pub fn project_sections<'a>(
    memberships: impl IntoIterator<Item = Option<&'a str>>,
) -> Vec<ProjectSection<'a>> {
    let mut sections = Vec::new();
    let mut groups = std::collections::HashMap::new();
    for (index, group) in memberships.into_iter().enumerate() {
        let Some(name) = group else {
            sections.push(ProjectSection::Workspace(index));
            continue;
        };
        let next = sections.len();
        let position = *groups.entry(name).or_insert(next);
        if position == next {
            sections.push(ProjectSection::Group {
                name,
                members: vec![index],
            });
        } else if let ProjectSection::Group { members, .. } = &mut sections[position] {
            members.push(index);
        }
    }
    sections
}

/// Workspace indexes in the order the sidebar draws them, folded groups
/// included: the order "next workspace" and the numbered shortcuts follow.
pub fn sidebar_order<'a>(memberships: impl IntoIterator<Item = Option<&'a str>>) -> Vec<usize> {
    project_sections(memberships)
        .iter()
        .flat_map(|section| section.visible_members(&[], true))
        .copied()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn members(names: &[Option<&str>]) -> Vec<Option<String>> {
        names.iter().map(|name| name.map(str::to_string)).collect()
    }

    #[test]
    fn renaming_a_project_group_moves_its_members_and_fold() {
        let mut groups = members(&[Some("Old"), None, Some("Old"), Some("Other")]);
        let mut collapsed = vec!["Old".to_string()];
        assert!(rename_project_group(
            groups.iter_mut(),
            &mut collapsed,
            "Old",
            " New "
        ));
        assert_eq!(
            groups,
            members(&[Some("New"), None, Some("New"), Some("Other")])
        );
        assert_eq!(collapsed, vec!["New".to_string()]);
    }

    #[test]
    fn renaming_onto_an_existing_group_merges_without_duplicates() {
        let mut groups = members(&[Some("A"), Some("B")]);
        let mut collapsed = vec!["A".to_string(), "B".to_string()];
        assert!(rename_project_group(
            groups.iter_mut(),
            &mut collapsed,
            "A",
            "B"
        ));
        assert_eq!(groups, members(&[Some("B"), Some("B")]));
        assert_eq!(collapsed, vec!["B".to_string()]);
    }

    #[test]
    fn an_empty_or_unchanged_group_name_changes_nothing() {
        let mut groups = members(&[Some("A")]);
        let mut collapsed = vec!["A".to_string()];
        assert!(!rename_project_group(
            groups.iter_mut(),
            &mut collapsed,
            "A",
            "  "
        ));
        assert!(!rename_project_group(
            groups.iter_mut(),
            &mut collapsed,
            "A",
            "A"
        ));
        assert_eq!(groups, members(&[Some("A")]));
        assert_eq!(collapsed, vec!["A".to_string()]);
    }

    #[test]
    fn ungrouping_frees_only_that_groups_members() {
        let mut groups = members(&[Some("A"), Some("B"), Some("A")]);
        let mut collapsed = vec!["A".to_string(), "B".to_string()];
        assert!(ungroup_project(groups.iter_mut(), &mut collapsed, "A"));
        assert_eq!(groups, members(&[None, Some("B"), None]));
        assert_eq!(collapsed, vec!["B".to_string()]);
        assert!(!ungroup_project(
            groups.iter_mut(),
            &mut collapsed,
            "Missing"
        ));
    }

    #[test]
    fn a_logo_is_released_once_no_group_uses_it() {
        let names = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // Replaced on one group, still shown by another, dropped altogether.
        let before = names(&["old.png", "shared.svg", "gone.gif", "shared.svg"]);
        let now = names(&["new.png", "shared.svg"]);
        assert_eq!(
            released_logos(&before, &now),
            names(&["old.png", "gone.gif"])
        );
        assert!(released_logos(&now, &now).is_empty());
        assert!(released_logos(&[], &now).is_empty());
    }

    #[test]
    fn a_logo_is_recognized_by_its_bytes_not_its_name() {
        assert_eq!(logo_extension(b"\x89PNG\r\n\x1a\nrest"), Some("png"));
        assert_eq!(logo_extension(&[0xFF, 0xD8, 0xFF, 0xE0]), Some("jpg"));
        assert_eq!(logo_extension(b"GIF89a..."), Some("gif"));
        assert_eq!(logo_extension(b"RIFF\0\0\0\0WEBPVP8 "), Some("webp"));
        assert_eq!(logo_extension(&[0, 0, 1, 0, 1, 0]), Some("ico"));
        assert_eq!(
            logo_extension(b"\xEF\xBB\xBF<?xml version=\"1.0\"?>\n<svg xmlns=\"x\"></svg>"),
            Some("svg")
        );
        assert_eq!(logo_extension(b"just some text"), None);
        assert_eq!(logo_extension(b""), None);
        let mut big = b"\x89PNG\r\n\x1a\n".to_vec();
        big.resize(LOGO_MAX_BYTES + 1, 0);
        assert_eq!(logo_extension(&big), None);
    }

    #[test]
    fn a_long_leading_comment_does_not_hide_the_svg_root() {
        let mut svg = b"<!--".to_vec();
        svg.extend(vec![b'x'; 4096]);
        svg.extend_from_slice(
            b"--><svg xmlns=\"http://www.w3.org/2000/svg\" width=\"1\" height=\"1\"/>",
        );
        assert_eq!(logo_extension(&svg), Some("svg"));
    }

    #[test]
    fn sidebar_groups_sibling_workspaces_at_the_first_members_position() {
        let sections =
            project_sections([None, Some("Example"), None, Some("Example"), Some("Other")]);
        assert_eq!(
            sections,
            vec![
                ProjectSection::Workspace(0),
                ProjectSection::Group {
                    name: "Example",
                    members: vec![1, 3]
                },
                ProjectSection::Workspace(2),
                ProjectSection::Group {
                    name: "Other",
                    members: vec![4]
                },
            ]
        );
    }

    #[test]
    fn folded_project_members_are_hidden_unless_searching() {
        let sections = project_sections([Some("Example"), None, Some("Example")]);
        let folded = vec!["Example".to_string()];
        assert!(sections[0].visible_members(&folded, false).is_empty());
        assert_eq!(sections[0].visible_members(&folded, true), &[0, 2]);
        assert_eq!(sections[0].visible_members(&[], false), &[0, 2]);
        assert_eq!(sections[1].visible_members(&folded, false), &[1]);
    }

    #[test]
    fn sidebar_order_lists_each_group_at_its_first_members_place() {
        assert_eq!(
            sidebar_order([Some("A"), None, Some("A"), Some("B"), None, Some("B")]),
            vec![0, 2, 1, 3, 5, 4]
        );
        assert_eq!(sidebar_order([None, None]), vec![0, 1]);
    }

    #[test]
    fn last_tab_close_round_trips_and_unknown_values_ask() {
        for choice in LastTabClose::ALL {
            assert_eq!(LastTabClose::from_json(&choice.to_json()), choice);
        }
        for unknown in [
            Value::from("Close"),
            Value::from("always"),
            Value::from(true),
            Value::Null,
        ] {
            assert_eq!(LastTabClose::from_json(&unknown), LastTabClose::Ask);
        }
    }

    #[test]
    fn sidebar_slide_reverses_from_its_current_width_and_lands_exactly() {
        let closing = SidebarSlide::new(1., false);
        assert_eq!(closing.fraction(0.), 1.);
        let midway = closing.fraction(0.03);
        assert!(midway > 0. && midway < 1.);
        let opening = SidebarSlide::new(midway, true);
        assert_eq!(opening.fraction(0.), midway);
        assert!(opening.fraction(0.06) > midway);
        assert_eq!(opening.fraction(0.22), 1.);
        assert_eq!(closing.fraction(0.22), 0.);
    }

    #[test]
    fn a_drag_ends_with_the_left_button_and_stays_ended() {
        let mut drag = SidebarGesture::default();
        assert_eq!(
            drag.update(139., 1000., true, true),
            Some(SidebarDrag::Width(SIDEBAR_MIN_WIDTH))
        );
        assert_eq!(drag.update(240., 1000., true, false), None);
        assert_eq!(drag.update(240., 1000., true, true), None);
        assert_eq!(drag.update(240., 1000., false, true), None);
    }

    #[test]
    fn a_hidden_panel_never_reopens_from_a_drag() {
        assert_eq!(
            SidebarGesture::default().update(240., 1000., false, true),
            None
        );
        assert_eq!(
            SidebarGesture::default().update(400., 1000., false, true),
            None
        );
    }

    #[test]
    fn a_saved_sidebar_width_stays_between_the_minimum_and_the_maximum() {
        assert_eq!(saved_sidebar_width(320.), 320.);
        assert_eq!(saved_sidebar_width(120.), SIDEBAR_MIN_WIDTH);
        assert_eq!(saved_sidebar_width(900.), SIDEBAR_MAX_WIDTH);
        assert_eq!(saved_sidebar_width(f32::NAN), SIDEBAR_DEFAULT_WIDTH);
        assert_eq!(saved_sidebar_width(f32::INFINITY), SIDEBAR_DEFAULT_WIDTH);
    }

    #[test]
    fn a_sidebar_takes_at_most_40_percent_of_the_window() {
        // Wide window: the saved width shows as is.
        assert_eq!(shown_sidebar_width(400., 1600.), 400.);
        // 1000 px window: 40 % is 400.
        assert_eq!(shown_sidebar_width(480., 1000.), 400.);
        // Never narrower than the minimum, however small the window.
        assert_eq!(shown_sidebar_width(300., 300.), SIDEBAR_MIN_WIDTH);
        assert_eq!(shown_sidebar_width(f32::NAN, 1600.), SIDEBAR_DEFAULT_WIDTH);
    }

    #[test]
    fn dragging_only_resizes_and_clamps_at_both_edges() {
        // Between the edges the pointer's distance is the width.
        assert_eq!(drag_sidebar_width(330., 1600.), 330.);
        // The maximum edge, and the window share, stop the drag there.
        assert_eq!(drag_sidebar_width(700., 1600.), SIDEBAR_MAX_WIDTH);
        assert_eq!(drag_sidebar_width(450., 1000.), 400.);
        // The minimum edge holds at the minimum instead of collapsing.
        assert_eq!(
            drag_sidebar_width(SIDEBAR_MIN_WIDTH - 60., 1600.),
            SIDEBAR_MIN_WIDTH
        );
        assert_eq!(drag_sidebar_width(10., 1600.), SIDEBAR_MIN_WIDTH);
        assert_eq!(drag_sidebar_width(-20., 1600.), SIDEBAR_MIN_WIDTH);
    }

    #[test]
    fn names_stay_unique() {
        let taken = ["Default", "app", "app 2"];
        assert_eq!(unique_name(taken, "new"), "new");
        assert_eq!(unique_name(taken, "App"), "App 3");
        assert_eq!(unique_name(taken, "  "), "workspace");
    }

    #[test]
    fn ordinary_click_clears_selection_and_activates() {
        let update = select_tab(&[1, 2, 3], &[1, 3], Some(1), 2, false, false);
        assert_eq!(update.selected, Vec::<usize>::new());
        assert_eq!(update.anchor, Some(2));
        assert!(update.activate);
    }

    #[test]
    fn platform_modifier_toggles_a_tab() {
        let add = select_tab(&[1, 2, 3], &[1], Some(1), 3, true, false);
        assert_eq!(add.selected, vec![1, 3]);
        assert_eq!(add.anchor, Some(3));
        assert!(!add.activate);

        let remove = select_tab(&[1, 2, 3], &[1, 3], Some(3), 1, true, false);
        assert_eq!(remove.selected, vec![3]);
        assert_eq!(remove.anchor, Some(1));
    }

    #[test]
    fn shift_selects_range_from_anchor() {
        let forward = select_tab(&[10, 20, 30, 40], &[10], Some(10), 30, false, true);
        assert_eq!(forward.selected, vec![10, 20, 30]);
        assert_eq!(forward.anchor, Some(10));
        assert!(!forward.activate);

        let backward = select_tab(&[10, 20, 30, 40], &[40], Some(30), 10, false, true);
        assert_eq!(backward.selected, vec![10, 20, 30]);
        assert_eq!(backward.anchor, Some(30));
    }

    #[test]
    fn shift_without_anchor_selects_clicked_only() {
        let update = select_tab(&[1, 2, 3], &[], None, 2, false, true);
        assert_eq!(update.selected, vec![2]);
        assert_eq!(update.anchor, Some(2));
    }

    #[test]
    fn shift_takes_precedence_over_platform_modifier() {
        let update = select_tab(&[1, 2, 3, 4], &[1], Some(1), 3, true, true);
        assert_eq!(update.selected, vec![1, 2, 3]);
        assert!(!update.activate);
    }

    #[test]
    fn pin_state_pins_when_any_unpinned() {
        assert_eq!(pin_state_for_selection(|_| true, &[1, 2]), Some(false));
        assert_eq!(pin_state_for_selection(|id| id == 1, &[1, 2]), Some(true));
        assert_eq!(pin_state_for_selection(|_| false, &[1]), Some(true));
        assert_eq!(pin_state_for_selection(|_| true, &[]), None);
    }

    #[test]
    fn a_new_tab_lands_inside_its_pin_group() {
        // Two pinned tabs ahead of three others.
        assert_eq!(slot_in_pin_group(1, true, 2, 5), 1);
        assert_eq!(slot_in_pin_group(4, true, 2, 5), 2);
        assert_eq!(slot_in_pin_group(0, false, 2, 5), 2);
        assert_eq!(slot_in_pin_group(3, false, 2, 5), 3);
        assert_eq!(slot_in_pin_group(9, false, 2, 5), 5);
        // No pins: any slot up to the end.
        assert_eq!(slot_in_pin_group(0, false, 0, 3), 0);
    }

    #[test]
    fn active_after_removals_keeps_or_clamps_active() {
        // Active after removed tabs: unchanged.
        assert_eq!(active_after_removals(5, 3, &[0, 1]), 1);
        // Active before removed tabs: unchanged.
        assert_eq!(active_after_removals(5, 0, &[2, 3]), 0);
        // Active removed: selects the previous surviving tab.
        assert_eq!(active_after_removals(4, 3, &[2, 3]), 1);
        // Last tab removed: clamps.
        assert_eq!(active_after_removals(2, 1, &[1]), 0);
    }

    #[test]
    fn close_stack_order_is_descending() {
        assert_eq!(close_stack_order(&[1, 5, 2]), vec![5, 2, 1]);
        assert_eq!(close_stack_order(&[0]), vec![0]);
    }

    #[test]
    fn modifiers_win_over_click_count() {
        use TabClick::*;
        assert_eq!(tab_click_action(1, false, false), Activate);
        assert_eq!(tab_click_action(2, false, false), Rename);
        assert_eq!(tab_click_action(1, true, false), Select);
        assert_eq!(tab_click_action(1, false, true), Select);
        assert_eq!(tab_click_action(2, true, false), Ignore);
        assert_eq!(tab_click_action(2, false, true), Ignore);
        assert_eq!(tab_click_action(3, true, true), Ignore);
    }

    #[test]
    fn shift_with_a_hidden_anchor_falls_back_to_the_clicked_tab() {
        // The anchor (99) is not among the tabs shown (filtered by search).
        let update = select_tab(&[1, 2, 3], &[], Some(99), 2, false, true);
        assert_eq!(update.selected, vec![2]);
        assert_eq!(update.anchor, Some(2));
    }

    #[test]
    fn shift_after_an_ordinary_click_selects_from_that_tab() {
        let tabs = [1, 2, 3, 4];
        let click = select_tab(&tabs, &[], None, 2, false, false);
        assert!(click.activate);
        let range = select_tab(&tabs, &click.selected, click.anchor, 4, false, true);
        assert_eq!(range.selected, vec![2, 3, 4]);
    }

    #[test]
    fn adjust_workspace_index_after_delete_shifts_or_drops() {
        assert_eq!(adjust_workspace_index_after_delete(0, 0), None);
        assert_eq!(adjust_workspace_index_after_delete(1, 0), Some(0));
        assert_eq!(adjust_workspace_index_after_delete(2, 1), Some(1));
        assert_eq!(adjust_workspace_index_after_delete(0, 2), Some(0));
    }

    #[test]
    fn reorder_workspaces_moves_and_keeps_others() {
        assert_eq!(reorder_workspaces(5, 0, 3), vec![1, 2, 3, 0, 4]);
        assert_eq!(reorder_workspaces(5, 3, 0), vec![3, 0, 1, 2, 4]);
        assert_eq!(reorder_workspaces(3, 1, 1), vec![0, 1, 2]);
        assert_eq!(reorder_workspaces(3, 5, 0), vec![0, 1, 2]);
    }

    #[test]
    fn reorder_drawn_moves_within_the_drawn_order() {
        // Stored [w0(P), w1, w2(P), w3] is drawn 0, 2, 1, 3.
        let drawn = [0, 2, 1, 3];
        // w1 (drawn at 2) onto w2 (drawn at 1) takes its place.
        assert_eq!(reorder_drawn(&drawn, 2, 1), vec![0, 1, 2, 3]);
        // These are final positions, after the caller chooses the drop side.
        assert_eq!(reorder_drawn(&drawn, 1, 2), vec![0, 1, 2, 3]);
        assert_eq!(reorder_drawn(&drawn, 3, 1), vec![0, 3, 2, 1]);
        assert_eq!(reorder_drawn(&drawn, 1, 1), vec![0, 2, 1, 3]);
    }

    #[test]
    fn a_remembered_folder_goes_first_once_and_the_oldest_beyond_ten_go() {
        use std::path::PathBuf;
        let folder = |n: usize| PathBuf::from(format!("/f{n}"));
        let mut recent = Vec::new();
        remember_folder(&mut recent, folder(1));
        remember_folder(&mut recent, folder(2));
        assert_eq!(recent, [folder(2), folder(1)]);
        // Again: it moves to the front, never twice in the list.
        remember_folder(&mut recent, folder(1));
        assert_eq!(recent, [folder(1), folder(2)]);
        for n in 3..=12 {
            remember_folder(&mut recent, folder(n));
        }
        assert_eq!(RECENT_FOLDERS, 10);
        assert_eq!(recent, (3..=12).rev().map(folder).collect::<Vec<_>>());
    }

    /// Issue #1075: a recent folder the user removes leaves the list; the
    /// others keep their order, and an unknown folder changes nothing.
    #[test]
    fn a_forgotten_folder_leaves_the_recent_folders() {
        use std::path::PathBuf;
        let folder = |n: usize| PathBuf::from(format!("/f{n}"));
        let mut recent = vec![folder(3), folder(2), folder(1)];
        forget_folder(&mut recent, &folder(2));
        assert_eq!(recent, [folder(3), folder(1)]);
        forget_folder(&mut recent, &folder(9));
        assert_eq!(recent, [folder(3), folder(1)]);
        // Opened again later, it is remembered again.
        remember_folder(&mut recent, folder(2));
        assert_eq!(recent, [folder(2), folder(3), folder(1)]);
    }

    #[test]
    fn the_chip_lists_every_workspace_while_they_fit() {
        assert_eq!(chip_workspaces(&[5, 1, 9], 1, 8), [0, 1, 2]);
        assert_eq!(chip_workspaces(&[], 0, 8), Vec::<usize>::new());
    }

    #[test]
    fn the_chip_lists_the_most_recently_used_in_the_windows_order() {
        // Ten workspaces: 0 and 1 the least recently used.
        let last_active = [1, 2, 30, 40, 50, 60, 70, 80, 90, 100];
        assert_eq!(CHIP_WORKSPACES, 8);
        assert_eq!(
            chip_workspaces(&last_active, 9, CHIP_WORKSPACES),
            [2, 3, 4, 5, 6, 7, 8, 9]
        );
        // The current one is always there, in its place, even when stale;
        // the least recent of the others gives way.
        assert_eq!(
            chip_workspaces(&last_active, 0, CHIP_WORKSPACES),
            [0, 3, 4, 5, 6, 7, 8, 9]
        );
        // Ties keep the window's order.
        assert_eq!(chip_workspaces(&[7, 7, 7], 2, 2), [0, 2]);
    }

    #[test]
    fn workspace_index_remap_inverts_order() {
        let order = vec![1, 2, 3, 0, 4];
        let remap = workspace_index_remap(&order);
        assert_eq!(remap, vec![3, 0, 1, 2, 4]);
        // Verify round-trip: order[new] should map back through remap.
        for (new, old) in order.iter().enumerate() {
            assert_eq!(remap[*old], new);
        }
    }

    /// Next / previous workspace: every one counts, in sidebar order, and the
    /// ends wrap around; with zero or one there is nowhere to go.
    #[test]
    fn stepping_through_workspaces_wraps_and_needs_two() {
        let three = [true; 3];
        assert_eq!(step(&three, 0, true), Some(1));
        assert_eq!(step(&three, 2, true), Some(0));
        assert_eq!(step(&three, 0, false), Some(2));
        assert_eq!(step(&three, 1, false), Some(0));
        assert_eq!(step(&[true], 0, true), None);
        assert_eq!(step(&[true], 0, false), None);
        assert_eq!(step(&[], 0, true), None);
        assert_eq!(step(&[], 0, false), None);
    }

    /// Next / previous agent: only the marked tabs count, the others are
    /// skipped, the ends wrap, and from an unmarked tab (a terminal) the
    /// nearest agent that way is next.
    #[test]
    fn stepping_through_agent_tabs_skips_the_others() {
        // agent, terminal, agent, canvas
        let agents = [true, false, true, false];
        assert_eq!(step(&agents, 0, true), Some(2));
        assert_eq!(step(&agents, 2, true), Some(0));
        assert_eq!(step(&agents, 0, false), Some(2));
        assert_eq!(step(&agents, 1, true), Some(2));
        assert_eq!(step(&agents, 1, false), Some(0));
        assert_eq!(step(&agents, 3, true), Some(0));
        assert_eq!(step(&agents, 3, false), Some(2));
        // The only agent is the shown tab: nothing to move to.
        assert_eq!(step(&[false, true, false], 1, true), None);
        assert_eq!(step(&[false, true, false], 1, false), None);
        // The only agent is another tab: both ways reach it.
        assert_eq!(step(&[false, true], 0, true), Some(1));
        assert_eq!(step(&[false, true], 0, false), Some(1));
        // No agent at all.
        assert_eq!(step(&[false, false], 0, true), None);
    }
}

#[cfg(test)]
mod tab_order_tests {
    use super::*;

    fn stamps(opened: u64, active: u64) -> TabStamps {
        TabStamps { opened, active }
    }

    /// Pinned tabs stay first in their own order; the rest go newest
    /// activity first, whatever their saved place.
    #[test]
    fn activity_puts_pins_first_then_latest_activity() {
        let tabs = [
            (true, stamps(1, 90)),
            (true, stamps(2, 0)),
            (false, stamps(3, 10)),
            (false, stamps(4, 50)),
            (false, stamps(5, 0)),
        ];
        assert_eq!(
            tab_display_order(&tabs, TabOrder::Activity),
            vec![0, 1, 3, 2, 4]
        );
    }

    /// Open A, then B, then go back to A only to read it: B stays first.
    /// Messages don't change the opening order either.
    #[test]
    fn opened_ignores_visits_and_messages() {
        let a = (false, stamps(1, 99));
        let b = (false, stamps(2, 0));
        assert_eq!(tab_display_order(&[a, b], TabOrder::Opened), vec![1, 0]);
        assert_eq!(tab_display_order(&[a, b], TabOrder::Activity), vec![0, 1]);
    }

    /// Tabs saved before stamps existed keep their saved order, after the
    /// ones with stamps.
    #[test]
    fn unstamped_tabs_keep_saved_order() {
        let tabs = [
            (false, TabStamps::default()),
            (false, TabStamps::default()),
            (false, stamps(7, 0)),
        ];
        for order in TabOrder::ALL {
            assert_eq!(tab_display_order(&tabs, order), vec![2, 0, 1]);
        }
    }

    #[test]
    fn stamps_always_increase() {
        assert_eq!(next_stamp(0, 500), 500);
        assert_eq!(next_stamp(500, 500), 501);
        assert_eq!(next_stamp(900, 100), 901);
    }

    #[test]
    fn order_round_trips_and_defaults_to_activity() {
        for order in TabOrder::ALL {
            assert_eq!(TabOrder::from_json(&order.to_json()), order);
        }
        assert_eq!(
            TabOrder::from_json(&Value::from("nope")),
            TabOrder::Activity
        );
        assert_eq!(TabOrder::from_json(&Value::Null), TabOrder::Activity);
    }

    #[test]
    fn a_tab_opened_after_its_last_activity_counts() {
        let reopened = (false, stamps(60, 0));
        let working = (false, stamps(1, 90));
        assert_eq!(reopened.1.key(TabOrder::Activity), 60);
        assert_eq!(
            tab_display_order(&[reopened, working], TabOrder::Activity),
            vec![1, 0],
            "the newer activity still wins"
        );
        assert_eq!(
            tab_display_order(&[reopened, working], TabOrder::Opened),
            vec![0, 1],
            "opening is what Recently opened sorts by"
        );
    }

    #[test]
    fn unset_stamps_are_not_written() {
        assert_eq!(
            serde_json::to_value(TabStamps::default()).unwrap(),
            serde_json::json!({})
        );
        let back: TabStamps = serde_json::from_value(serde_json::json!({"opened": 3})).unwrap();
        assert_eq!(back, stamps(3, 0));
    }
}

#[cfg(test)]
mod workspace_order_tests {
    use super::*;

    fn stamps(activity: u64, last_opened: u64, opened: u64) -> WorkspaceStamps {
        WorkspaceStamps {
            activity,
            last_opened,
            opened,
        }
    }

    #[test]
    fn the_workspace_order_round_trips_and_unknown_values_are_manual() {
        for order in WorkspaceOrder::ALL {
            assert_eq!(WorkspaceOrder::from_json(&order.to_json()), order);
        }
        for unknown in [
            Value::from("Manual"),
            Value::from("created"),
            Value::from(true),
            Value::Null,
        ] {
            assert_eq!(WorkspaceOrder::from_json(&unknown), WorkspaceOrder::Manual);
        }
    }

    /// Manual draws the saved order, whatever the stamps say.
    #[test]
    fn manual_keeps_the_saved_order() {
        let workspaces = [stamps(1, 9, 1), stamps(90, 2, 2), stamps(5, 5, 5)];
        assert_eq!(
            workspace_display_order(&workspaces, WorkspaceOrder::Manual),
            vec![0, 1, 2]
        );
    }

    /// The workspace whose agent most recently took a prompt or finished a
    /// reply comes first.
    #[test]
    fn activity_draws_the_newest_tab_activity_first() {
        let workspaces = [
            stamps(10, 0, 1), // oldest activity
            stamps(90, 0, 2), // newest activity
            stamps(40, 0, 3),
        ];
        assert_eq!(
            workspace_display_order(&workspaces, WorkspaceOrder::Activity),
            vec![1, 2, 0]
        );
    }

    /// A workspace none of whose tabs ever had activity falls back to when
    /// it was last opened; one with activity keeps its own place.
    #[test]
    fn activity_falls_back_to_when_the_workspace_was_last_opened() {
        // No tab activity anywhere: the last-opened time decides.
        let workspaces = [stamps(0, 10, 1), stamps(0, 90, 2)];
        assert_eq!(
            workspace_display_order(&workspaces, WorkspaceOrder::Activity),
            vec![1, 0]
        );
        // A workspace that never had tab activity, but was visited more
        // recently than another one was last active, comes first: B's
        // visit (90) beats A's older tab activity (50).
        let workspaces = [stamps(50, 0, 1), stamps(0, 90, 2)];
        assert_eq!(
            workspace_display_order(&workspaces, WorkspaceOrder::Activity),
            vec![1, 0]
        );
        // And never moves for a newer visit of its own: B's fallback (90)
        // beats A's activity (50), wherever A was visited.
        let workspaces = [stamps(50, 900, 1), stamps(0, 90, 2)];
        assert_eq!(
            workspace_display_order(&workspaces, WorkspaceOrder::Activity),
            vec![1, 0]
        );
    }

    /// Equal stamps keep the saved order.
    #[test]
    fn activity_keeps_ties_in_saved_order() {
        let workspaces = [
            stamps(7, 0, 1),
            stamps(7, 0, 2),
            stamps(7, 99, 3),
            stamps(0, 4, 4),
        ];
        assert_eq!(
            workspace_display_order(&workspaces, WorkspaceOrder::Activity),
            vec![0, 1, 2, 3]
        );
    }

    /// The workspace created most recently comes first; visiting or chatting
    /// in an older one doesn't move it.
    #[test]
    fn opened_draws_the_newest_workspace_first() {
        // Created B after A; A was visited and active later.
        let a = stamps(99, 900, 10);
        let b = stamps(0, 0, 20);
        assert_eq!(
            workspace_display_order(&[a, b], WorkspaceOrder::Opened),
            vec![1, 0]
        );
    }

    /// Workspaces without a creation stamp (files saved before it existed)
    /// come after the stamped ones, in their saved order.
    #[test]
    fn opened_puts_unstamped_workspaces_after_in_saved_order() {
        let workspaces = [
            stamps(0, 0, 0), // no stamp
            stamps(0, 0, 30),
            stamps(0, 0, 0), // no stamp
            stamps(0, 0, 10),
        ];
        assert_eq!(
            workspace_display_order(&workspaces, WorkspaceOrder::Opened),
            vec![1, 3, 0, 2]
        );
    }

    /// The drawn order freezes while the pointer is over the sidebar, so a
    /// row never jumps out from under a click.
    #[test]
    fn the_drawn_order_freezes_while_the_pointer_is_over_the_list() {
        let mut view = FrozenOrder::default();
        let keys = ["a", "b"];
        // No pointer yet: the fresh order draws.
        assert_eq!(view.drawn(&keys, &[0, 1]), &[0, 1]);
        // Entering freezes the order as drawn; nothing moves yet.
        assert!(!view.pointer(true, false, true, &keys, &[], &[0, 1]));
        // A later change doesn't move the rows under the pointer.
        assert_eq!(view.drawn(&keys, &[1, 0]), &[0, 1]);
        // Leaving applies the fresh order again.
        assert!(view.pointer(false, false, true, &keys, &[], &[1, 0]));
        assert_eq!(view.drawn(&keys, &[1, 0]), &[1, 0]);
        assert!(!view.pointer(false, false, true, &keys, &[], &[1, 0]));
    }

    /// A frozen order keys rows by identity, not position: while the
    /// list's composition changes under the freeze — even when one
    /// workspace leaving and another coming keep the length, so frozen
    /// positions would point at different rows — the survivors keep their
    /// frozen places and the ones that came append at the end, wherever
    /// the fresh order would put them.
    #[test]
    fn a_frozen_order_follows_keys_not_positions() {
        let mut view = FrozenOrder::default();
        // Drawn c, b, a.
        assert!(!view.pointer(true, false, true, &["a", "b", "c"], &[], &[2, 1, 0]));
        // B is gone, D came: the same length. C and A keep their frozen
        // places and D appends.
        assert_eq!(view.drawn(&["a", "d", "c"], &[0, 1, 2]), &[2, 0, 1]);
        // A is gone too: C stays where it was frozen, D after it.
        assert_eq!(view.drawn(&["c", "d"], &[1, 0]), &[0, 1]);
        // Leaving applies the fresh order.
        assert!(view.pointer(false, false, true, &["c", "d"], &[], &[1, 0]));
        assert_eq!(view.drawn(&["c", "d"], &[1, 0]), &[1, 0]);
    }

    /// gpui reports hover(false) the moment a drag starts; the freeze
    /// must outlive it, or the fresh order would jump the rows under the
    /// drag that just started. The drag's end decides: the pointer went up
    /// over the list, the freeze holds; outside it, the fresh order
    /// applies — the leave the drag had reported.
    #[test]
    fn a_drag_never_unfreezes_the_list_until_it_ends() {
        let keys = ["a", "b"];
        let mut view = FrozenOrder::default();
        assert!(!view.pointer(true, false, true, &keys, &[], &[0, 1]));
        // The drag starts: gpui reports hover(false); the freeze holds.
        assert!(!view.pointer(false, true, true, &keys, &[], &[1, 0]));
        assert!(view.drag_active());
        assert_eq!(view.drawn(&keys, &[1, 0]), &[0, 1]);
        // A change while the drag is active — the drop turning the shown
        // order into the manual one — applies at once and stays frozen.
        assert!(view.changed(true, &keys, &[1, 0]));
        assert_eq!(view.drawn(&keys, &[1, 0]), &[1, 0]);
        // Ending over the list keeps the freeze, until the pointer leaves.
        assert!(!view.drag_ended(true, &keys, &[1, 0]));
        assert_eq!(view.drawn(&keys, &[1, 0]), &[1, 0]);
        assert!(!view.pointer(false, false, true, &keys, &[], &[1, 0]));
        assert_eq!(view.drawn(&keys, &[0, 1]), &[0, 1]);

        // Ending outside the list applies the fresh order at once.
        let mut view = FrozenOrder::default();
        assert!(!view.pointer(true, false, true, &keys, &[], &[0, 1]));
        assert!(!view.pointer(false, true, true, &keys, &[], &[1, 0]));
        assert!(view.drag_ended(false, &keys, &[1, 0]));
        assert_eq!(view.drawn(&keys, &[1, 0]), &[1, 0]);
        // Without a drag behind it, a drag's end is nothing: an ordinary
        // click on the list changes nothing.
        assert!(!view.drag_ended(true, &keys, &[0, 1]));
        assert_eq!(view.drawn(&keys, &[1, 0]), &[1, 0]);
    }

    /// gpui reports hover(true) again after a drag ends over the list:
    /// the pointer never left, so the freeze the drag retained keeps
    /// holding — recapturing there would apply the fresh order under the
    /// stationary pointer. A genuine entry, with no freeze retained,
    /// captures one as before.
    #[test]
    fn a_drag_ending_over_the_list_keeps_the_retained_freeze() {
        let keys = ["a", "b"];
        let mut view = FrozenOrder::default();
        assert!(!view.pointer(true, false, true, &keys, &[], &[0, 1]));
        // The drag starts behind a fresh order that turned (B first).
        assert!(!view.pointer(false, true, true, &keys, &[], &[1, 0]));
        assert!(!view.drag_ended(true, &keys, &[1, 0]));
        assert_eq!(view.drawn(&keys, &[1, 0]), &[0, 1]);
        // gpui reports hover(true) after the mouse-up: not an entry, the
        // retained freeze keeps holding.
        assert!(!view.pointer(true, false, true, &keys, &[], &[1, 0]));
        assert_eq!(view.drawn(&keys, &[1, 0]), &[0, 1]);
        // The pointer leaves: the fresh order applies, then entering
        // again captures a freeze of it.
        assert!(view.pointer(false, false, true, &keys, &[], &[1, 0]));
        assert_eq!(view.drawn(&keys, &[1, 0]), &[1, 0]);
        assert!(!view.pointer(true, false, true, &keys, &[], &[1, 0]));
        assert_eq!(view.drawn(&keys, &[0, 1]), &[1, 0]);
    }

    /// Entering freezes the order the rows were last drawn in, not the
    /// fresh one a change since the last paint has already moved: a
    /// pointer entering between a background change and its repaint
    /// must not move a row either. The seed reconciles by key — a key
    /// gone since the paint skipped, a key that came appended at the
    /// end — and with nothing drawn yet the fresh order freezes, which
    /// is what an unpainted list would show.
    #[test]
    fn entering_freezes_the_order_last_drawn_not_the_fresh_one() {
        let keys = ["a", "b"];
        let mut view = FrozenOrder::default();
        // Last painted a, b; the fresh order has already turned (b, a).
        assert!(view.pointer(true, false, true, &keys, &keys, &[1, 0]));
        assert_eq!(view.drawn(&keys, &[1, 0]), &[0, 1]);
        // Leaving applies the fresh order as before.
        assert!(view.pointer(false, false, true, &keys, &keys, &[1, 0]));
        assert_eq!(view.drawn(&keys, &[1, 0]), &[1, 0]);

        // Keys that changed since the paint reconcile by identity: a
        // gone key skips, a key that came appends at the end in the
        // list's own order.
        let mut view = FrozenOrder::default();
        // Drawn b, a; since then b left and c, d came, and the fresh
        // order would draw (d, c, a).
        assert!(view.pointer(true, false, true, &["a", "c", "d"], &["b", "a"], &[2, 1, 0]));
        // A keeps its drawn place (second), c and d follow in the
        // list's own order.
        assert_eq!(view.drawn(&["a", "c", "d"], &[2, 1, 0]), &[0, 1, 2]);
        // B comes back while frozen: it takes its painted place, first.
        assert_eq!(
            view.drawn(&["a", "b", "c", "d"], &[3, 2, 1, 0]),
            &[1, 0, 2, 3]
        );

        // Nothing was ever drawn: the fresh order freezes, as before.
        let mut view = FrozenOrder::default();
        assert!(!view.pointer(true, false, true, &keys, &[], &[1, 0]));
        assert_eq!(view.drawn(&keys, &[1, 0]), &[1, 0]);
    }

    /// A change of the order setting applies at once, even under the
    /// pointer, and stays frozen there.
    #[test]
    fn a_setting_change_applies_at_once_under_the_pointer() {
        let keys = ["a", "b"];
        let mut view = FrozenOrder::default();
        view.pointer(true, false, true, &keys, &[], &[0, 1]);
        assert!(view.changed(true, &keys, &[1, 0]));
        assert_eq!(view.drawn(&keys, &[0, 1]), &[1, 0]);
        // Without the pointer a change draws the fresh order anyway.
        let mut loose = FrozenOrder::default();
        assert!(!loose.changed(true, &keys, &[1, 0]));
        assert_eq!(loose.drawn(&keys, &[0, 1]), &[0, 1]);
    }

    /// Manual has nothing to freeze — nothing moves a row there on its
    /// own — so the freeze never engages, a freeze a sorted order
    /// engaged is dropped when Manual comes back, and the pointer
    /// resting on the list through the switch still freezes the sorted
    /// order that follows.
    #[test]
    fn manual_never_freezes() {
        let keys = ["a", "b"];
        let mut view = FrozenOrder::default();
        // Manual under the pointer: the fresh order always draws.
        assert!(!view.pointer(true, false, false, &keys, &[], &[0, 1]));
        assert!(!view.pointer(false, false, false, &keys, &[], &[0, 1]));
        // A sorted order freezes under the pointer again.
        assert!(!view.pointer(true, false, true, &keys, &[], &[0, 1]));
        assert_eq!(view.drawn(&keys, &[1, 0]), &[0, 1]);
        // Back to Manual: the freeze is dropped and the fresh order draws.
        assert!(view.changed(false, &keys, &[1, 0]));
        assert_eq!(view.drawn(&keys, &[1, 0]), &[1, 0]);
        // And sorting again while the pointer never left freezes once
        // more: the fresh order it would give later doesn't move the rows.
        assert!(!view.changed(true, &keys, &[1, 0]));
        assert_eq!(view.drawn(&keys, &[0, 1]), &[1, 0]);
    }

    /// Two rows can share a key — a hand-edited `workspaces.json` with
    /// two workspaces of the same name, which the app itself never
    /// writes: each key position is used once, so the frozen replay
    /// draws every row and none of them twice.
    #[test]
    fn a_frozen_order_draws_each_row_once_when_keys_repeat() {
        let keys = ["a", "a", "b"];
        let mut view = FrozenOrder::default();
        assert!(!view.pointer(true, false, true, &keys, &[], &[0, 1, 2]));
        // Both frozen `a` keys resolve to a row of their own, so the
        // replay draws three positions for three rows, not one twice.
        assert_eq!(view.drawn(&keys, &[2, 0, 1]), &[0, 1, 2]);
        // A stamp change doesn't move them under the pointer.
        assert_eq!(view.drawn(&keys, &[2, 1, 0]), &[0, 1, 2]);
        // Leaving applies the fresh order again.
        assert!(view.pointer(false, false, true, &keys, &[], &[2, 1, 0]));
        assert_eq!(view.drawn(&keys, &[2, 1, 0]), &[2, 1, 0]);
    }

    /// Keys that come during a freeze keep the place they first drew in,
    /// even when nothing recorded their arrival: they append at the end
    /// in the list's own order, which a later stamp never re-sorts —
    /// otherwise a row already drawn under the pointer would move when a
    /// later arrival sorts ahead of it.
    #[test]
    fn keys_coming_unrecorded_keep_the_place_they_first_drew_in() {
        let mut view = FrozenOrder::default();
        assert!(!view.pointer(true, false, true, &["a"], &[], &[0]));
        // B and c come with no stamp of their own: they draw after a, in
        // the list's own order.
        assert_eq!(view.drawn(&["a", "b", "c"], &[0, 1, 2]), &[0, 1, 2]);
        // C gets the newest stamp: the newcomers keep the place they
        // first drew in, instead of re-sorting among themselves.
        assert_eq!(view.drawn(&["a", "b", "c"], &[2, 0, 1]), &[0, 1, 2]);
        assert_eq!(view.drawn(&["a", "b", "c"], &[1, 2, 0]), &[0, 1, 2]);
        // Leaving applies the fresh order.
        assert!(view.pointer(false, false, true, &["a", "b", "c"], &[], &[1, 2, 0]));
        assert_eq!(view.drawn(&["a", "b", "c"], &[1, 2, 0]), &[1, 2, 0]);
    }
}

#[cfg(test)]
mod remote_order_tests {
    use super::*;

    fn sessions(since: &[u64]) -> Vec<usize> {
        stamped_display_order(since)
    }

    /// One optional stamp orders rows newest first; rows without one (0)
    /// come after the stamped ones, ties keep the order they were given in.
    #[test]
    fn one_stamp_orders_newest_first_and_missing_last() {
        // A machine's sessions in its server's order: idle, working since
        // 900, working since 50.
        assert_eq!(sessions(&[0, 900, 50]), vec![1, 2, 0]);
        // All idle: the server's order stays.
        assert_eq!(sessions(&[0, 0, 0]), vec![0, 1, 2]);
        // Ties keep the server's order.
        assert_eq!(sessions(&[70, 70, 900]), vec![2, 0, 1]);
        assert_eq!(sessions(&[]), Vec::<usize>::new());
    }

    /// A machine's remote sessions: Last activity draws the session that
    /// last changed state newest first — the server resets `since` on
    /// every state change, so an idle session always carries one too, and
    /// the idle ones come after the active ones in the server's order —
    /// while Manual and Recently opened keep the server's order (a remote
    /// session has no opening stamp).
    #[test]
    fn remote_sessions_follow_the_workspace_order() {
        use crate::remote_machines::Activity;
        // The server's order: idle since 30, working since 900, idle since
        // 1200 — the newest change, but an idle one.
        let stamps = [
            remote_session_since(Some(Activity::Idle), Some(30)),
            remote_session_since(Some(Activity::Working), Some(900)),
            remote_session_since(Some(Activity::Idle), Some(1200)),
        ];
        assert_eq!(
            remote_session_display_order(&stamps, WorkspaceOrder::Manual),
            vec![0, 1, 2]
        );
        assert_eq!(
            remote_session_display_order(&stamps, WorkspaceOrder::Activity),
            vec![1, 0, 2]
        );
        assert_eq!(
            remote_session_display_order(&stamps, WorkspaceOrder::Opened),
            vec![0, 1, 2],
            "no opening stamp exists for a remote session"
        );
    }

    /// The stamp a machine's session sorts by under Last activity: the
    /// moment its state last changed — its server resets `since` on every
    /// change, so an idle session carries one too (when it went idle) —
    /// ignored while it is idle: the active sessions (any activity other
    /// than idle) draw newest first, the idle ones after them in the
    /// server's order. A host that says no `since` (an app's window) sorts
    /// with the idle ones.
    #[test]
    fn an_idle_sessions_since_is_ignored() {
        use crate::remote_machines::Activity;
        assert_eq!(remote_session_since(Some(Activity::Idle), Some(1200)), 0);
        assert_eq!(
            remote_session_since(Some(Activity::Working), Some(900)),
            900
        );
        assert_eq!(remote_session_since(Some(Activity::Waiting), Some(50)), 50);
        assert_eq!(remote_session_since(Some(Activity::Error), Some(70)), 70);
        // No activity said: any activity other than idle.
        assert_eq!(remote_session_since(None, Some(30)), 30);
        // No `since` said: as if idle.
        assert_eq!(remote_session_since(Some(Activity::Working), None), 0);
    }
}
