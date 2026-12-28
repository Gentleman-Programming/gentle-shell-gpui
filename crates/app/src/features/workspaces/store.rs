//! Reading and writing `workspaces.json` under the user's data dir.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU64;

use serde_json::Value;

use super::{
    ID_CEILING, SavedPane, SavedState, WorkspaceId, fresh_workspace_id_in, reserve_workspace_ids_in,
};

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
/// reused, so the first of the duplicates keeps hers — and so does one
/// at or past the ceiling, which no real stamp reaches before the year
/// 2262: only a hand-edited file writes one, and it was never a real id.
/// Every real id the file already holds is reserved before any is
/// made, so a fresh one never lands on one of them either. The next
/// save writes them.
pub(super) fn backfill_ids(state: &mut SavedState) {
    backfill_ids_in(state, &super::LAST_ID, super::wall_clock);
}

/// [`backfill_ids`] with the last-issued counter and the clock injected,
/// so a test can run the loader against its own counter while it steps
/// its clock back.
pub(super) fn backfill_ids_in(
    state: &mut SavedState,
    last_id: &AtomicU64,
    clock: impl FnMut() -> u64,
) {
    let mut clock = clock;
    backfill_ids_with(state, || fresh_workspace_id_in(last_id, &mut clock));
    // The next fresh id stays past every id the file now holds, even
    // once the clock rolls back over them.
    reserve_workspace_ids_in(
        last_id,
        state.workspaces.iter().map(|workspace| workspace.id),
    );
}

/// The backfill's core with the id generator injected, so a test can
/// force the collisions the loop must outgrow.
pub(super) fn backfill_ids_with(state: &mut SavedState, mut fresh: impl FnMut() -> WorkspaceId) {
    // A real id: not 0 (which marks a workspace without one) and
    // strictly below the ceiling, which no clock-written stamp reaches
    // for centuries.
    let valid = |id: WorkspaceId| id != 0 && id < ID_CEILING;
    let mut seen: HashSet<WorkspaceId> = state
        .workspaces
        .iter()
        .filter(|workspace| valid(workspace.id))
        .map(|workspace| workspace.id)
        .collect();
    let mut kept: HashSet<WorkspaceId> = HashSet::new();
    for workspace in &mut state.workspaces {
        if valid(workspace.id) && kept.insert(workspace.id) {
            continue;
        }
        loop {
            workspace.id = fresh();
            if valid(workspace.id) && seen.insert(workspace.id) {
                break;
            }
        }
    }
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

/// Where the images of the messages in `SavedState::command_center` are, apart
/// from the list: it is written often, and they can be large.
fn images_dir() -> Option<PathBuf> {
    crate::shared::data_dir::app().map(|dir| dir.join("command-center"))
}

/// Keep an image's `bytes` as `name`, which says what they are, for its owner
/// alone to read: one already kept, whole, isn't written again. Whether there
/// was none by that name.
pub fn save_image(name: &str, bytes: &[u8]) -> std::io::Result<bool> {
    use std::io::Write as _;
    let Some(dir) = images_dir() else {
        return Ok(false);
    };
    let path = dir.join(name);
    let there = std::fs::read(&path).ok();
    if there.as_deref() == Some(bytes) {
        return Ok(false);
    }
    std::fs::create_dir_all(&dir)?;
    let tmp = path.with_extension("tmp");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let written = options
        .open(&tmp)
        .and_then(|mut file| file.write_all(bytes))
        .and_then(|()| std::fs::rename(&tmp, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written.map(|()| there.is_none())
}

/// The bytes kept as `name`, if they are there.
pub fn load_image(name: &str) -> Option<Vec<u8>> {
    std::fs::read(images_dir()?.join(name)).ok()
}

/// Drop the image kept as `name`. Whether it is gone, also when it already was.
pub fn remove_image(name: &str) -> bool {
    let Some(dir) = images_dir() else {
        return true;
    };
    match std::fs::remove_file(dir.join(name)) {
        Ok(()) => true,
        Err(err) => err.kind() == std::io::ErrorKind::NotFound,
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
