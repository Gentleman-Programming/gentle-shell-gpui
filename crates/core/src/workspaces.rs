//! Pure rules for named workspaces: picking a name nobody else uses,
//! multi-selecting tabs, reordering workspaces, stepping to the next or
//! previous workspace or agent tab, what closing a workspace's last tab
//! does, the folders remembered as recent and which workspaces the title
//! bar's chip lists.

use std::collections::HashSet;
use std::path::PathBuf;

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

/// What an agent's tab is called. The user's choice in Configuration, saved
/// in the app's `settings.json` ([`Self::SETTINGS_KEY`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AgentNames {
    /// What the conversation is about: the session's name, else its first
    /// prompt; the folder until there is one.
    #[default]
    Conversation,
    /// The folder the agent started in, unless a person named its tab.
    Folder,
}

impl AgentNames {
    /// Key of the app's `settings.json`.
    pub const SETTINGS_KEY: &'static str = "agentNames";
    pub const ALL: [Self; 2] = [Self::Conversation, Self::Folder];

    /// What the settings file calls it.
    pub fn id(self) -> &'static str {
        match self {
            Self::Conversation => "conversation",
            Self::Folder => "folder",
        }
    }

    /// The saved value; anything unreadable is the default.
    pub fn from_json(value: &Value) -> Self {
        value
            .as_str()
            .and_then(|id| Self::ALL.into_iter().find(|names| names.id() == id))
            .unwrap_or_default()
    }

    pub fn to_json(self) -> Value {
        Value::from(self.id())
    }

    /// The agent's name: `label` is the one a person gave its tab (rename,
    /// `/name`), `conversation` what its conversation is called, `folder`
    /// the name of the folder it started in.
    pub fn title(self, label: Option<&str>, conversation: Option<String>, folder: &str) -> String {
        match self {
            Self::Conversation => conversation,
            Self::Folder => label
                .map(str::trim)
                .filter(|label| !label.is_empty())
                .map(str::to_string),
        }
        .unwrap_or_else(|| folder.to_string())
    }
}

/// The name of this machine's folder `path` an agent is named after: its
/// last component, the home folder's included; the path itself when it has
/// none (a root).
pub fn folder_name(path: &std::path::Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// The label a person gives an agent's tab by naming it `name`, in folder
/// `folder`: the name trimmed and cut to `limit` bytes on a character
/// boundary; none when it is the folder's own name, which takes the label
/// away so the tab says its folder again.
pub fn tab_label(name: &str, folder: &str, limit: usize) -> Option<String> {
    let name = name.trim();
    if name == folder {
        return None;
    }
    let mut end = name.len().min(limit);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    Some(name[..end].to_string()).filter(|label| !label.is_empty())
}

/// What the server running a tab's session says of that session's label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerLabel {
    /// It doesn't keep labels (its `hello` didn't say `labels`: a server
    /// from before them, or one not heard from yet), or the tab's session
    /// runs on no server.
    Untaken,
    /// It keeps them, but doesn't list the session (not yet, or no more).
    Unlisted,
    /// It lists the session (a closed one still in its undo window too)
    /// with this label (`None`: none).
    Listed(Option<String>),
}

/// What to do so a tab's label and its server's agree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LabelSync {
    /// The tab's label stands, and the server isn't told anything.
    Keep,
    /// The server is told the tab's label (`None`: that it has none).
    Send,
    /// The tab takes the server's label (`None`: none).
    Take(Option<String>),
}

impl LabelSync {
    /// The label the tab shows, its own being `label`.
    pub fn shown(self, label: Option<&str>) -> Option<String> {
        match self {
            Self::Take(listed) => listed,
            Self::Keep | Self::Send => label.map(str::to_string),
        }
    }
}

/// How a tab's label `label` and the one its server keeps agree: the one
/// rule for a local tab of this machine's server and another machine's
/// tab, when the tab starts and whenever its server lists its sessions.
/// `unsent`: a person changed the label (a clear too) and the server hasn't
/// been told yet; `created`: the server just made a new session for the tab
/// (also when the tab asked to follow one it no longer had).
///
/// - A server that keeps no labels lists none, which never takes the tab's.
/// - A change not sent yet wins: it is sent.
/// - A session just created gets the tab's label.
/// - Otherwise the server's listed label is the newest (another client may
///   have changed or cleared it) and the tab takes it; while it doesn't list
///   the session, the tab's stands, and an existing session is never sent it
///   for that.
pub fn sync_label(
    label: Option<&str>,
    unsent: bool,
    server: &ServerLabel,
    created: bool,
) -> LabelSync {
    match server {
        ServerLabel::Untaken => LabelSync::Keep,
        _ if unsent || (created && label.is_some()) => LabelSync::Send,
        _ if created => LabelSync::Keep,
        ServerLabel::Unlisted => LabelSync::Keep,
        ServerLabel::Listed(listed) if listed.as_deref() == label => LabelSync::Keep,
        ServerLabel::Listed(listed) => LabelSync::Take(listed.clone()),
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
mod agent_names_tests {
    use super::*;

    #[test]
    fn names_round_trip_and_default_to_conversation() {
        for names in AgentNames::ALL {
            assert_eq!(AgentNames::from_json(&names.to_json()), names);
        }
        assert_eq!(
            AgentNames::from_json(&Value::from("nope")),
            AgentNames::Conversation
        );
        assert_eq!(
            AgentNames::from_json(&Value::Null),
            AgentNames::Conversation
        );
    }

    /// Conversation: what the conversation is called, else the folder; the
    /// tab's own label adds nothing (renaming also names the session).
    #[test]
    fn conversation_names_by_the_conversation_then_the_folder() {
        let names = AgentNames::Conversation;
        assert_eq!(
            names.title(Some("mine"), Some("Fix the build".into()), "issue-871"),
            "Fix the build"
        );
        assert_eq!(names.title(None, None, "issue-871"), "issue-871");
    }

    /// Folder: the label a person gave the tab, else the folder; what the
    /// conversation is called (a task's name, a model's title) never wins.
    #[test]
    fn folder_names_by_the_label_then_the_folder() {
        let names = AgentNames::Folder;
        assert_eq!(
            names.title(None, Some("Fix the build".into()), "issue-871"),
            "issue-871"
        );
        assert_eq!(
            names.title(Some("reviewer"), Some("Fix the build".into()), "issue-871"),
            "reviewer"
        );
        assert_eq!(names.title(Some("  "), None, "issue-871"), "issue-871");
    }

    /// A folder's name is its last component, never an abbreviation of
    /// where it is (the home folder is named, not `~`).
    #[test]
    fn a_folder_is_named_by_its_last_component() {
        let home = std::path::Path::new("/home/alice");
        assert_eq!(folder_name(home), "alice");
        assert_eq!(folder_name(&home.join("issue-871")), "issue-871");
        assert_eq!(folder_name(std::path::Path::new("/")), "/");
    }
}

#[cfg(test)]
mod tab_label_tests {
    use super::tab_label;

    /// What a person typed becomes the tab's label, trimmed; the folder's
    /// own name takes the label away, so the tab says its folder again.
    #[test]
    fn a_name_is_the_label_and_the_folders_own_name_removes_it() {
        assert_eq!(
            tab_label("  reviewer ", "issue-871", 256),
            Some("reviewer".into())
        );
        assert_eq!(tab_label("issue-871", "issue-871", 256), None);
        assert_eq!(tab_label(" issue-871 ", "issue-871", 256), None);
    }

    /// Longer than `limit` bytes, it is cut on a character boundary.
    #[test]
    fn a_long_name_is_cut_to_the_limit_on_a_character() {
        assert_eq!(tab_label("abcdef", "x", 4), Some("abcd".into()));
        assert_eq!(tab_label("añob", "x", 2), Some("a".into()));
    }
}

#[cfg(test)]
mod sync_label_tests {
    use super::{LabelSync, ServerLabel, sync_label};

    fn listed(label: Option<&str>) -> ServerLabel {
        ServerLabel::Listed(label.map(str::to_string))
    }

    /// A server from before labels lists none: the tab keeps its own, and
    /// isn't sent anything, even a change it waits to send.
    #[test]
    fn a_server_that_keeps_no_labels_never_takes_the_tabs() {
        for unsent in [false, true] {
            for created in [false, true] {
                let sync = sync_label(Some("reviewer"), unsent, &ServerLabel::Untaken, created);
                assert_eq!(sync, LabelSync::Keep);
                assert_eq!(sync.shown(Some("reviewer")).as_deref(), Some("reviewer"));
            }
        }
    }

    /// A change not sent yet wins over what the server lists, a clear too.
    #[test]
    fn a_change_not_sent_yet_is_sent() {
        let sync = sync_label(Some("reviewer"), true, &listed(Some("debugger")), false);
        assert_eq!(sync, LabelSync::Send);
        assert_eq!(sync.shown(Some("reviewer")).as_deref(), Some("reviewer"));
        let cleared = sync_label(None, true, &listed(Some("debugger")), false);
        assert_eq!(cleared, LabelSync::Send);
        assert_eq!(cleared.shown(None), None);
        assert_eq!(
            sync_label(None, true, &ServerLabel::Unlisted, false),
            LabelSync::Send
        );
    }

    /// A session the server just made gets the tab's label, whatever its
    /// listing (none yet) says; a tab with none has nothing to send.
    #[test]
    fn a_new_session_gets_the_tabs_label() {
        for server in [listed(None), ServerLabel::Unlisted] {
            assert_eq!(
                sync_label(Some("reviewer"), false, &server, true),
                LabelSync::Send
            );
            assert_eq!(sync_label(None, false, &server, true), LabelSync::Keep);
        }
    }

    /// Once sent, the server's label is the newest: another client's rename
    /// and its clear reach the tab.
    #[test]
    fn an_existing_session_takes_its_listed_label() {
        let renamed = sync_label(Some("reviewer"), false, &listed(Some("debugger")), false);
        assert_eq!(renamed, LabelSync::Take(Some("debugger".into())));
        assert_eq!(renamed.shown(Some("reviewer")).as_deref(), Some("debugger"));
        let cleared = sync_label(Some("reviewer"), false, &listed(None), false);
        assert_eq!(cleared, LabelSync::Take(None));
        assert_eq!(cleared.shown(Some("reviewer")), None);
        assert_eq!(
            sync_label(None, false, &listed(Some("debugger")), false),
            LabelSync::Take(Some("debugger".into()))
        );
        assert_eq!(
            sync_label(Some("reviewer"), false, &listed(Some("reviewer")), false),
            LabelSync::Keep
        );
    }

    /// An existing session its server doesn't list (not yet) keeps the
    /// tab's label, and isn't sent it as a new one would be.
    #[test]
    fn an_unlisted_existing_session_keeps_the_tabs_label_unsent() {
        let sync = sync_label(Some("reviewer"), false, &ServerLabel::Unlisted, false);
        assert_eq!(sync, LabelSync::Keep);
        assert_eq!(sync.shown(Some("reviewer")).as_deref(), Some("reviewer"));
    }
}
