//! The Branches tab: every ref, stash, worktree and submodule with HEAD's
//! footer numbers, and the stash and remote-checkout actions.

use std::path::{Path, PathBuf};

use gentle_core::git::refs::{
    FolderContents, HeadInfo, REF_FORMAT, RefKind, RefsSnapshot, other_worktrees,
    parse_folder_contents, parse_left_right, parse_refs, parse_stashes, parse_submodules,
    parse_worktrees, worktree_path,
};
use gentle_core::git::status::parse_status_v2;

use super::{GitCommandTarget, RepositoryTarget, git, run};
use crate::features::backend;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StashAction {
    Apply,
    Pop,
    Drop,
}

pub fn stash(toplevel: &(impl GitCommandTarget + ?Sized), action: StashAction, name: &str) -> Result<(), String> {
    let verb = match action {
        StashAction::Apply => "apply",
        StashAction::Pop => "pop",
        StashAction::Drop => "drop",
    };
    let index = name.strip_prefix("stash@{").and_then(|s| s.strip_suffix('}'));
    if !index.is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())) {
        return Err("Invalid stash reference".into());
    }
    toplevel.run_git(&["stash", verb, "-q", name]).map(drop)
}

/// Everything the Branches tab lists; `None` outside a repository.
pub fn refs_snapshot(toplevel: &Path) -> Option<RefsSnapshot> {
    refs_snapshot_target(&RepositoryTarget::Local(toplevel.to_path_buf()))
}

pub(crate) fn refs_snapshot_target(toplevel: &RepositoryTarget) -> Option<RefsSnapshot> {
    let status = toplevel.read_git(&[
            "--no-optional-locks",
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "--untracked-files=no",
        ],
    )?;
    let status = parse_status_v2(&status);
    let refs = toplevel.read_git(&[
            "for-each-ref",
            "--sort=-committerdate",
            REF_FORMAT,
            "refs/heads",
            "refs/remotes",
            "refs/tags",
        ],
    )
    .map(|raw| parse_refs(&raw))
    .unwrap_or_default();
    let (mut branches, mut remotes, mut tags) = (Vec::new(), Vec::new(), Vec::new());
    for entry in refs {
        match entry.kind {
            RefKind::Branch => branches.push(entry),
            RefKind::Remote => remotes.push(entry),
            RefKind::Tag => tags.push(entry),
        }
    }
    let (ahead, behind) = status
        .branch
        .upstream
        .as_ref()
        .and_then(|_| {
            toplevel.read_git(&["rev-list", "--left-right", "--count", "HEAD...@{upstream}"],
            )
        })
        .and_then(|raw| parse_left_right(&raw))
        .unwrap_or((0, 0));
    let commits = status
        .branch
        .oid
        .as_ref()
        .and_then(|_| toplevel.read_git(&["rev-list", "--count", "HEAD"]))
        .and_then(|raw| raw.trim().parse().ok())
        .unwrap_or(0);
    let head = HeadInfo {
        sha: status
            .branch
            .oid
            .as_ref()
            .map(|oid| oid.chars().take(7).collect()),
        branch: status.branch.head,
        upstream: status.branch.upstream,
        ahead,
        behind,
        commits,
        dirty: !status.entries.is_empty(),
    };
    let stashes = toplevel.read_git(&["stash", "list", "--format=%gd%x00%gs"])
        .map(|raw| parse_stashes(&raw))
        .unwrap_or_default();
    // Remote worktree paths are never inspected or opened on the desktop.
    let worktrees = if let Some(local) = toplevel.local_path() {
        toplevel.read_git(&["worktree", "list", "--porcelain"])
            .map(|raw| {
                let all = parse_worktrees(&raw).into_iter().map(|mut tree| {
                    tree.path = backend::host_path(local, &tree.path.to_string_lossy());
                    tree
                }).collect();
                let mut trees = other_worktrees(all, local, &common_dir(local));
                for tree in &mut trees { tree.missing = !tree.path.exists(); }
                trees
            }).unwrap_or_default()
    } else { Vec::new() };
    let submodules = if toplevel.local_path().is_none_or(|path| path.join(".gitmodules").exists()) {
        toplevel.read_git(&["submodule", "status"]).map(|raw| parse_submodules(&raw)).unwrap_or_default()
    } else { Vec::new() };
    Some(RefsSnapshot {
        head,
        branches,
        remotes,
        tags,
        stashes,
        worktrees,
        submodules,
    })
}

/// Check out a remote branch as a new local branch tracking it.
pub fn checkout_remote(toplevel: &(impl GitCommandTarget + ?Sized), remote_branch: &str) -> Result<(), String> {
    toplevel.run_git(&["switch", "--track", "--", remote_branch]).map(drop)
}

/// A linked worktree for `branch`, beside the main one
/// ([`worktree_path`]); `new` creates the branch there from HEAD. Returns the
/// new worktree's folder.
pub fn add_worktree(toplevel: &Path, branch: &str, new: bool) -> Result<PathBuf, String> {
    // From a linked worktree too, new ones go beside the main worktree
    // (`git worktree list` names it first).
    let main = git(toplevel, &["worktree", "list", "--porcelain"])
        .and_then(|raw| parse_worktrees(&raw).into_iter().next())
        .map_or_else(
            || toplevel.to_path_buf(),
            |main| backend::host_path(toplevel, &main.path.to_string_lossy()),
        );
    let path = worktree_path(&main, branch, |p| p.exists());
    let folder = backend::there(toplevel, &path);
    let args: Vec<&str> = if new {
        vec!["worktree", "add", "-b", branch, "--", &folder]
    } else {
        vec!["worktree", "add", "--", &folder, branch]
    };
    run(toplevel, &args)?;
    Ok(path)
}

/// The repository's git directory shared by all its worktrees
/// (`<main>/.git`), from any of them.
fn common_dir(toplevel: &Path) -> PathBuf {
    let printed = git(toplevel, &["rev-parse", "--git-common-dir"]).unwrap_or_default();
    let printed = printed.trim();
    // The main worktree gets it relative to itself (`.git`).
    if Path::new(printed).is_relative() {
        toplevel.join(printed)
    } else {
        backend::host_path(toplevel, printed)
    }
}

/// Remove the linked worktree at `path`: its folder goes, its branch stays.
/// For a folder already gone, git only forgets that worktree. git refuses
/// while the folder has modified or untracked files, said in the app's
/// words ([`FolderContents::refusal`]: the app has no `--force`).
pub fn remove_worktree(toplevel: &Path, path: &Path) -> Result<(), String> {
    run(
        toplevel,
        &["worktree", "remove", "--", &backend::there(toplevel, path)],
    )
    .map(drop)
    .map_err(|error| match folder_contents(path) {
        Some(contents) if contents.blocks_removal() => contents.refusal(),
        _ => error,
    })
}

/// What the worktree at `path` holds besides its commits: what would stop
/// its removal and the ignored files that would go with it. `None` when git
/// can't read it (its folder is gone).
pub fn folder_contents(path: &Path) -> Option<FolderContents> {
    git(
        path,
        &[
            "--no-optional-locks",
            "status",
            "--porcelain=v1",
            "-z",
            "--ignored",
        ],
    )
    .map(|raw| parse_folder_contents(&raw))
}

/// Unlock the worktree at `path`, locked with `git worktree lock`, so it can
/// be removed or forgotten.
pub fn unlock_worktree(toplevel: &Path, path: &Path) -> Result<(), String> {
    run(
        toplevel,
        &["worktree", "unlock", "--", &backend::there(toplevel, path)],
    )
    .map(drop)
}
