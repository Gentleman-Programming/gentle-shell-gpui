//! The Branches tab: every ref, stash, worktree and submodule with HEAD's
//! footer numbers, and the stash and remote-checkout actions.

use std::path::{Path, PathBuf};

use gentle_core::git::refs::{
    FolderContents, HeadInfo, REF_FORMAT, RefKind, RefsSnapshot, Worktree, other_worktrees,
    parse_folder_contents, parse_left_right, parse_refs, parse_stashes, parse_submodules,
    parse_worktrees, worktree_path, worktree_path_there,
};
use gentle_core::git::repo::containing_worktree;
use gentle_core::git::status::parse_status_v2;

use super::{Folder, git, printed_path, run, there};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StashAction {
    Apply,
    Pop,
    Drop,
}

pub fn stash(toplevel: &Folder, action: StashAction, name: &str) -> Result<(), String> {
    let verb = match action {
        StashAction::Apply => "apply",
        StashAction::Pop => "pop",
        StashAction::Drop => "drop",
    };
    run(toplevel, &["stash", verb, "-q", name]).map(drop)
}

/// Everything the Branches tab lists; `None` outside a repository.
pub fn refs_snapshot(toplevel: &Folder) -> Option<RefsSnapshot> {
    let status = git(
        toplevel,
        &[
            "--no-optional-locks",
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "--untracked-files=no",
        ],
    )?;
    let status = parse_status_v2(&status);
    let refs = git(
        toplevel,
        &[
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
            git(
                toplevel,
                &["rev-list", "--left-right", "--count", "HEAD...@{upstream}"],
            )
        })
        .and_then(|raw| parse_left_right(&raw))
        .unwrap_or((0, 0));
    let commits = status
        .branch
        .oid
        .as_ref()
        .and_then(|_| git(toplevel, &["rev-list", "--count", "HEAD"]))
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
    let stashes = git(toplevel, &["stash", "list", "--format=%gd%x00%gs"])
        .map(|raw| parse_stashes(&raw))
        .unwrap_or_default();
    let worktrees = worktrees(toplevel)
        .map(|all| {
            let mut trees = other_worktrees(all, toplevel, &common_dir(toplevel));
            for tree in &mut trees {
                // Another machine's folders aren't this computer's to look
                // at: there, git's word that one is gone.
                tree.missing = if toplevel.is_remote() {
                    tree.prunable
                } else {
                    !tree.path.exists()
                };
            }
            trees
        })
        .unwrap_or_default();
    let submodules = if toplevel.is_remote() || toplevel.join(".gitmodules").exists() {
        git(toplevel, &["submodule", "status"])
            .map(|raw| parse_submodules(&raw))
            .unwrap_or_default()
    } else {
        Vec::new()
    };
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
pub fn checkout_remote(toplevel: &Folder, remote_branch: &str) -> Result<(), String> {
    run(toplevel, &["switch", "--track", remote_branch]).map(drop)
}

/// Every worktree of `toplevel`'s repository as `git worktree list` names
/// them (the main one first), with folders as this app reads them
/// ([`printed_path`]).
fn worktrees(toplevel: &Folder) -> Option<Vec<Worktree>> {
    let raw = git(toplevel, &["worktree", "list", "--porcelain"])?;
    Some(
        parse_worktrees(&raw)
            .into_iter()
            .map(|mut tree| {
                tree.path = printed_path(toplevel, &tree.path.to_string_lossy()).to_path_buf();
                tree
            })
            .collect(),
    )
}

/// Local branch names currently checked out in linked worktrees other than
/// `toplevel`.
pub(super) fn other_worktree_branches(toplevel: &Folder) -> Vec<String> {
    // Resolve through git so symlinked (`/var` -> `/private/var` on macOS) and
    // 8.3 short paths (Windows) match the paths `git worktree list` prints.
    let here = git(toplevel, &["rev-parse", "--show-toplevel"])
        .map(|raw| printed_path(toplevel, raw.trim()))
        .unwrap_or_else(|| toplevel.clone());
    worktrees(toplevel)
        .map(|all| {
            other_worktrees(all, &here, &common_dir(toplevel))
                .into_iter()
                .filter_map(|tree| tree.branch)
                .collect()
        })
        .unwrap_or_default()
}

/// The worktree of `toplevel`'s repository a tab working in `cwd` is in,
/// when it is another one than `toplevel`'s own; `None` in `toplevel`'s
/// worktree or outside the repository. Folders compare as given, else once
/// symlinks resolve (`/tmp` is `/private/tmp` on macOS; on this computer
/// only).
pub fn other_worktree_at(toplevel: &Folder, cwd: &Path) -> Option<PathBuf> {
    let trees = worktrees(toplevel)?;
    let ignore_case = cfg!(any(windows, target_os = "macos"));
    let holding = |folder: &Path| {
        containing_worktree(&trees, &folder.to_string_lossy(), ignore_case).or_else(|| {
            if toplevel.is_remote() {
                return None;
            }
            let real = std::fs::canonicalize(folder).ok()?;
            containing_worktree(&trees, &real.to_string_lossy(), ignore_case)
        })
    };
    let here = holding(cwd)?;
    (holding(toplevel) != Some(here)).then(|| here.path.clone())
}

/// A linked worktree for `branch`, beside the main one
/// ([`worktree_path`]); `new` creates the branch there from HEAD. Returns the
/// new worktree's folder.
pub fn add_worktree(toplevel: &Folder, branch: &str, new: bool) -> Result<PathBuf, String> {
    // From a linked worktree too, new ones go beside the main worktree
    // (`git worktree list` names it first).
    let main = worktrees(toplevel)
        .and_then(|trees| trees.into_iter().next())
        .map_or_else(|| toplevel.to_path_buf(), |main| main.path);
    // Another machine's folders aren't this computer's to look at: a taken
    // name there is git's to refuse. Its paths join with `/`.
    let path = if toplevel.is_remote() {
        PathBuf::from(worktree_path_there(&main.to_string_lossy(), branch))
    } else {
        worktree_path(&main, branch, |p| p.exists())
    };
    let folder = there(toplevel, &path);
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
fn common_dir(toplevel: &Folder) -> PathBuf {
    let printed = git(toplevel, &["rev-parse", "--git-common-dir"]).unwrap_or_default();
    let printed = printed.trim();
    // The main worktree gets it relative to itself (`.git`).
    if Path::new(printed).is_relative() {
        toplevel.join(printed)
    } else {
        printed_path(toplevel, printed).to_path_buf()
    }
}

/// Remove the linked worktree at `path`: its folder goes, its branch stays.
/// For a folder already gone, git only forgets that worktree. git refuses
/// while the folder has modified or untracked files, said in the app's
/// words ([`FolderContents::refusal`]: the app has no `--force`).
pub fn remove_worktree(toplevel: &Folder, path: &Path) -> Result<(), String> {
    run(
        toplevel,
        &["worktree", "remove", "--", &there(toplevel, path)],
    )
    .map(drop)
    .map_err(|error| match folder_contents(&toplevel.at(path)) {
        Some(contents) if contents.blocks_removal() => contents.refusal(),
        _ => error,
    })
}

/// What the worktree at `path` holds besides its commits: what would stop
/// its removal and the ignored files that would go with it. `None` when git
/// can't read it (its folder is gone).
pub fn folder_contents(path: &Folder) -> Option<FolderContents> {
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
pub fn unlock_worktree(toplevel: &Folder, path: &Path) -> Result<(), String> {
    run(
        toplevel,
        &["worktree", "unlock", "--", &there(toplevel, path)],
    )
    .map(drop)
}
