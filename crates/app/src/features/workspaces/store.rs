//! Reading and writing `workspaces.json` under the user's data dir.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::{SavedPane, SavedState, WorkspaceId, fresh_workspace_id, reserve_workspace_ids};

fn file_path() -> Option<PathBuf> {
    crate::shared::data_dir::app().map(|dir| dir.join("workspaces.json"))
}

/// The saved list; empty when there is none or it can't be read. Folders a
/// build before #199 saved inside gentle-ai's managed install come back at
/// the profile, where a launch inside the install opens now
/// ([`super::heal_installed_roots`], `cli::default_cwd`). A file from before
/// workspace ids existed gets one backfilled per workspace, each distinct.
pub fn load() -> SavedState {
    let mut state = file_path()
        .and_then(|path| load_from(&path))
        .unwrap_or_default();
    if let (Some(install), Some(home)) = (pi_rpc::managed_install_root(), dirs::home_dir()) {
        super::heal_installed_roots(&mut state, &install, &home, cfg!(windows));
    }
    backfill_ids(&mut state);
    state
}

/// A workspace saved without an id (a file from before they existed)
/// gets a fresh one; so does one that repeats another's id (a
/// copy-pasted entry in a hand-edited file) — ids are unique and never
/// reused, so the first of the duplicates keeps hers. Every nonzero id
/// the file already holds is reserved before any is made, so a fresh
/// one never lands on one of them either. The next save writes them.
pub(super) fn backfill_ids(state: &mut SavedState) {
    backfill_ids_with(state, fresh_workspace_id);
}

/// [`backfill_ids`] with the id generator injected, so a test can force
/// the collisions the loop must outgrow.
pub(super) fn backfill_ids_with(state: &mut SavedState, mut fresh: impl FnMut() -> WorkspaceId) {
    let mut seen: HashSet<WorkspaceId> = state
        .workspaces
        .iter()
        .filter_map(|workspace| (workspace.id != 0).then_some(workspace.id))
        .collect();
    let mut kept: HashSet<WorkspaceId> = HashSet::new();
    for workspace in &mut state.workspaces {
        if workspace.id != 0 && kept.insert(workspace.id) {
            continue;
        }
        loop {
            workspace.id = fresh();
            if workspace.id != 0 && seen.insert(workspace.id) {
                break;
            }
        }
    }
    // The next fresh id stays past every id the file holds, live or from
    // a workspace deleted since, even once the clock rolls back over it.
    reserve_workspace_ids(state.workspaces.iter().map(|workspace| workspace.id));
}

/// The saved list. Panes this build can't restore (a kind from a newer
/// build, say) are dropped, keeping every workspace and tab around them. A
/// file that still doesn't read is copied aside before the list starts
/// empty, since the next save replaces it.
pub(super) fn load_from(path: &Path) -> Option<SavedState> {
    let text = std::fs::read_to_string(path).ok()?;
    if let Ok(state) = serde_json::from_str(&text) {
        return Some(state);
    }
    let lenient = serde_json::from_str::<Value>(&text)
        .ok()
        .map(drop_unknown_panes)
        .and_then(|value| serde_json::from_value(value).ok());
    if lenient.is_none() {
        let _ = std::fs::copy(path, path.with_extension("json.unreadable"));
    }
    lenient
}

/// `state` without the panes that don't read as a [`SavedPane`]: a split
/// keeps its other side, a tab left without panes goes, and the focused
/// pane and active tab fall back to the first.
fn drop_unknown_panes(mut state: Value) -> Value {
    let Some(workspaces) = state.get_mut("workspaces").and_then(Value::as_array_mut) else {
        return state;
    };
    for workspace in workspaces {
        let Some(tabs) = workspace.get_mut("tabs").and_then(Value::as_array_mut) else {
            continue;
        };
        let before = tabs.len();
        tabs.retain_mut(
            |tab| match tab.get_mut("layout").map(Value::take).and_then(prune) {
                Some((layout, changed)) => {
                    tab["layout"] = layout;
                    if changed {
                        tab["focused"] = 0.into();
                    }
                    true
                }
                None => false,
            },
        );
        if tabs.len() != before {
            workspace["active_tab"] = 0.into();
        }
    }
    state
}

/// A layout without its unreadable leaves, and whether any went; `None`
/// when none is left.
fn prune(node: Value) -> Option<(Value, bool)> {
    if let Some(leaf) = node.get("leaf") {
        return serde_json::from_value::<SavedPane>(leaf.clone())
            .is_ok()
            .then_some((node, false));
    }
    let split = node.get("split")?;
    let first = split.get("first").cloned().and_then(prune);
    let second = split.get("second").cloned().and_then(prune);
    match (first, second) {
        (Some((first, a)), Some((second, b))) => {
            let mut node = node;
            node["split"]["first"] = first;
            node["split"]["second"] = second;
            Some((node, a || b))
        }
        (Some((only, _)), None) | (None, Some((only, _))) => Some((only, true)),
        (None, None) => None,
    }
}

pub fn save(state: &SavedState) -> std::io::Result<()> {
    match file_path() {
        Some(path) => save_to(&path, state),
        None => Ok(()),
    }
}

/// Written to a sibling and renamed over, so a crash mid-write keeps the old list.
pub(super) fn save_to(path: &Path, state: &SavedState) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let json = serde_json::to_string_pretty(state).map_err(std::io::Error::other)?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, json)?;
    std::fs::rename(&tmp, path)
}
