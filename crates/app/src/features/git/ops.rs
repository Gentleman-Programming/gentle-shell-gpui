//! The Git pane's actions on the repository: fetch, pull, deleting branches,
//! branches and tags at a commit, checkout, cherry-pick, revert, reset,
//! rewording HEAD, remotes, Git LFS, and finishing or abandoning a command git
//! stopped in. Each returns git's own message on failure.

use gentle_core::git::ops::{
    BranchDeleteCheck, BranchMergeState, BranchRefIdentity, CommitFile, InProgress, PullMode,
    ResetMode, diff_tree_args, parse_commit_files,
};

use super::passive::passive_git;
use super::{Folder, git, run};

/// Fetch every remote, dropping remote branches deleted there.
pub fn fetch_all(toplevel: &Folder) -> Result<(), String> {
    run(toplevel, &["fetch", "--all", "--prune"]).map(drop)
}

pub fn pull(toplevel: &Folder, mode: PullMode) -> Result<(), String> {
    run(toplevel, mode.args()).map(drop)
}

/// A new branch at `at`; `checkout` switches to it as well.
pub fn create_branch(
    toplevel: &Folder,
    name: &str,
    at: &str,
    checkout: bool,
) -> Result<(), String> {
    let name = valid_name(toplevel, name, true)?;
    if checkout {
        run(toplevel, &["switch", "-c", &name, at]).map(drop)
    } else {
        run(toplevel, &["branch", "--", &name, at]).map(drop)
    }
}

/// A lightweight tag at `at`, or an annotated one when `message` isn't blank.
pub fn create_tag(toplevel: &Folder, name: &str, at: &str, message: &str) -> Result<(), String> {
    let name = valid_name(toplevel, name, false)?;
    let message = message.trim();
    if message.is_empty() {
        run(toplevel, &["tag", "--", &name, at]).map(drop)
    } else {
        run(toplevel, &["tag", "-a", "-m", message, "--", &name, at]).map(drop)
    }
}

/// `name` trimmed, once git accepts it as a branch (or tag) name.
fn valid_name(toplevel: &Folder, name: &str, branch: bool) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Write a name first".into());
    }
    let ok = if branch {
        git(toplevel, &["check-ref-format", "--branch", name]).is_some()
    } else {
        git(
            toplevel,
            &["check-ref-format", &format!("refs/tags/{name}")],
        )
        .is_some()
    };
    if ok {
        Ok(name.to_string())
    } else {
        Err(format!("“{name}” isn't a valid name"))
    }
}

/// Switch to a local branch.
pub fn switch(toplevel: &Folder, branch: &str) -> Result<(), String> {
    run(toplevel, &["switch", branch]).map(drop)
}

/// Why deleting a local branch failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeleteBranchError {
    /// The branch moved (or `HEAD` no longer contains the confirmed tip) after
    /// the confirmation check; callers should re-check and confirm again.
    Changed,
    /// Git refused or failed to delete the branch.
    Failed(String),
}

/// Read a local branch's current `(symref, oid)` without dereferencing,
/// matching `full_ref` exactly (`for-each-ref` otherwise prefix-matches
/// `<full_ref>/*`).
fn read_branch_identity(
    toplevel: &Folder,
    full_ref: &str,
) -> Result<Option<BranchRefIdentity>, String> {
    let raw = run(
        toplevel,
        &[
            "for-each-ref",
            "--format=%(refname)%00%(symref)%00%(objectname)",
            "--",
            full_ref,
        ],
    )?;
    for line in raw.lines() {
        let Some((refname, rest)) = line.split_once('\0') else {
            continue;
        };
        if refname != full_ref {
            continue;
        }
        let Some((symref_raw, oid_raw)) = rest.split_once('\0') else {
            return Ok(None);
        };
        let symref = (!symref_raw.is_empty()).then(|| symref_raw.to_string());
        let tip = oid_raw.trim().to_string();
        return Ok(Some(BranchRefIdentity { tip, symref }));
    }
    Ok(None)
}

/// Inspect local `branch` before deletion: capture its ref identity (`tip` and
/// optional symbolic target), the live `HEAD` target it is compared against,
/// commits outside `HEAD` (distinguishing an unborn `HEAD` from a failed git
/// read), and whether `git branch -d` would still refuse because of unpushed
/// commits against an existing upstream tracking ref.
pub fn branch_delete_check(toplevel: &Folder, branch: &str) -> Result<BranchDeleteCheck, String> {
    let full_ref = format!("refs/heads/{branch}");
    let identity = match read_branch_identity(toplevel, &full_ref)? {
        Some(id) if !id.tip.is_empty() => id,
        _ => {
            // Delegate to git so the caller receives git's own error message.
            let tip = run(
                toplevel,
                &["rev-parse", "--verify", &format!("{full_ref}^{{commit}}")],
            )?
            .trim()
            .to_string();
            BranchRefIdentity { tip, symref: None }
        }
    };

    let head_sym = run(toplevel, &["symbolic-ref", "-q", "HEAD"])
        .ok()
        .map(|s| s.trim_ascii().to_string())
        .filter(|s| !s.is_empty());
    let target = head_sym
        .as_deref()
        .and_then(|s| s.strip_prefix("refs/heads/"))
        .unwrap_or("HEAD")
        .to_string();

    let merge_state = match run(toplevel, &["rev-parse", "--verify", "HEAD"]) {
        Ok(head_oid) => {
            let head_oid = head_oid.trim();
            let head_range = format!("{head_oid}..{}", identity.tip);
            let raw = run(toplevel, &["rev-list", "--count", &head_range, "--"])?;
            let count = raw
                .trim()
                .parse::<u64>()
                .map_err(|_| raw.trim().to_string())?;
            BranchMergeState::Commits(count)
        }
        Err(head_err) => {
            let unborn = head_sym.as_deref().is_some_and(|sym| {
                passive_git(toplevel, &["show-ref", "--verify", "--quiet", sym])
                    .is_some_and(|(code, _)| code == 1)
            });
            if unborn {
                BranchMergeState::UnbornHead
            } else {
                return Err(head_err);
            }
        }
    };

    let unpushed_to_upstream = if identity.symref.is_some() {
        false
    } else {
        let up_raw = run(
            toplevel,
            &[
                "for-each-ref",
                "--format=%(refname)%00%(upstream)",
                "--",
                &full_ref,
            ],
        )?;
        let up = up_raw
            .lines()
            .find_map(|line| {
                let (refname, upstream) = line.split_once('\0')?;
                (refname == full_ref).then_some(upstream.trim_ascii())
            })
            .filter(|s| !s.is_empty());
        match up {
            None => false,
            Some(up) => {
                // After an upstream branch is deleted and pruned, `%(upstream)`
                // can still name the configured ref even though it no longer
                // exists locally; `git branch -d` then falls back to HEAD.
                let gone = passive_git(toplevel, &["show-ref", "--verify", "--quiet", up])
                    .is_some_and(|(code, _)| code == 1);
                if gone {
                    false
                } else {
                    let raw = run(
                        toplevel,
                        &[
                            "rev-list",
                            "--count",
                            &format!("{up}..{}", identity.tip),
                            "--",
                        ],
                    )?;
                    raw.trim()
                        .parse::<u64>()
                        .map_err(|_| raw.trim().to_string())?
                        > 0
                }
            }
        }
    };

    Ok(BranchDeleteCheck {
        identity,
        target,
        merge_state,
        unpushed_to_upstream,
    })
}

/// Delete local `branch` through `git branch -d/-D` after verifying that
/// `refs/heads/<branch>` still matches `expected` (same commit tip and
/// symbolic target) and, when `require_merged_head` is true, that
/// `expected.tip` is still merged into `HEAD`.
pub fn delete_branch(
    toplevel: &Folder,
    branch: &str,
    expected: &BranchRefIdentity,
    force: bool,
    require_merged_head: bool,
) -> Result<(), DeleteBranchError> {
    let full_ref = format!("refs/heads/{branch}");
    if let Some(current) =
        read_branch_identity(toplevel, &full_ref).map_err(DeleteBranchError::Failed)?
        && current != *expected
    {
        return Err(DeleteBranchError::Changed);
    }

    if require_merged_head {
        let head_range = format!("HEAD..{}", expected.tip);
        let unmerged = git(toplevel, &["rev-list", "--count", &head_range, "--"])
            .and_then(|raw| raw.trim().parse::<u64>().ok());
        if unmerged != Some(0) {
            return Err(DeleteBranchError::Changed);
        }
    }

    let flag = if force { "-D" } else { "-d" };
    run(toplevel, &["branch", flag, "--", branch])
        .map(drop)
        .map_err(DeleteBranchError::Failed)
}

/// Check out a commit on a detached HEAD.
pub fn checkout_detached(toplevel: &Folder, hash: &str) -> Result<(), String> {
    run(toplevel, &["switch", "--detach", hash]).map(drop)
}

/// Apply `hash`'s changes as a new commit on HEAD; a merge takes its first
/// parent's side.
pub fn cherry_pick(toplevel: &Folder, hash: &str, merge: bool) -> Result<(), String> {
    let mut args = vec!["cherry-pick"];
    if merge {
        args.extend(["-m", "1"]);
    }
    args.push(hash);
    run(toplevel, &args).map(drop)
}

/// A new commit undoing `hash`; a merge is undone against its first parent.
pub fn revert(toplevel: &Folder, hash: &str, merge: bool) -> Result<(), String> {
    let mut args = vec!["revert", "--no-edit"];
    if merge {
        args.extend(["-m", "1"]);
    }
    args.push(hash);
    run(toplevel, &args).map(drop)
}

/// Move the current branch to `hash`.
pub fn reset(toplevel: &Folder, hash: &str, mode: ResetMode) -> Result<(), String> {
    run(toplevel, &["reset", mode.flag(), hash]).map(drop)
}

/// Replace HEAD's message, leaving its changes (and the index) alone.
pub fn reword_head(toplevel: &Folder, message: &str) -> Result<(), String> {
    let message = message.trim();
    if message.is_empty() {
        return Err("Write a message first".into());
    }
    run(toplevel, &["commit", "--amend", "--only", "-m", message]).map(drop)
}

/// A commit's full message.
pub fn message(toplevel: &Folder, hash: &str) -> Option<String> {
    git(toplevel, &["log", "-1", "--format=%B", hash]).map(|m| m.trim_end().to_string())
}

/// The files `hash` changed against its first parent.
pub fn commit_files(toplevel: &Folder, hash: &str, parent: Option<&str>) -> Vec<CommitFile> {
    let read = |kind| git(toplevel, &diff_tree_args(kind, hash, parent)).unwrap_or_default();
    parse_commit_files(&read("--name-status"), &read("--numstat"))
}

pub fn add_remote(toplevel: &Folder, name: &str, url: &str) -> Result<(), String> {
    let (name, url) = (name.trim(), url.trim());
    if name.is_empty() || url.is_empty() {
        return Err("Write the remote's name and URL".into());
    }
    run(toplevel, &["remote", "add", "--", name, url]).map(drop)
}

/// Push one tag to `remote`.
pub fn push_tag(toplevel: &Folder, remote: &str, tag: &str) -> Result<(), String> {
    run(toplevel, &["push", remote, &format!("refs/tags/{tag}")]).map(drop)
}

pub fn delete_tag(toplevel: &Folder, tag: &str) -> Result<(), String> {
    run(toplevel, &["tag", "-d", "--", tag]).map(drop)
}

/// Git LFS is installed for this repository's git.
pub fn lfs_available(toplevel: &Folder) -> bool {
    git(toplevel, &["lfs", "version"]).is_some()
}

/// The Git LFS commands the pane offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lfs {
    Checkout,
    Pull,
    Push,
    Prune,
}

impl Lfs {
    pub const ALL: [Lfs; 4] = [Lfs::Checkout, Lfs::Pull, Lfs::Push, Lfs::Prune];

    /// Its name in the menu and in the operation's status line, in the
    /// interface language (`language::text`).
    pub fn label_key(self) -> &'static str {
        match self {
            Lfs::Checkout => "history.lfs.checkout",
            Lfs::Pull => "history.lfs.pull",
            Lfs::Push => "history.lfs.push",
            Lfs::Prune => "history.lfs.prune",
        }
    }
}

pub fn lfs(toplevel: &Folder, op: Lfs, remote: Option<&str>) -> Result<(), String> {
    match op {
        Lfs::Checkout => run(toplevel, &["lfs", "checkout"]),
        Lfs::Pull => run(toplevel, &["lfs", "pull"]),
        Lfs::Push => {
            let remote = remote.ok_or("This repository has no remote to push to")?;
            run(toplevel, &["lfs", "push", "--all", remote])
        }
        Lfs::Prune => run(toplevel, &["lfs", "prune"]),
    }
    .map(drop)
}

pub fn continue_in_progress(toplevel: &Folder, op: InProgress) -> Result<(), String> {
    run(toplevel, &op.continue_args()).map(drop)
}

pub fn abort_in_progress(toplevel: &Folder, op: InProgress) -> Result<(), String> {
    run(toplevel, &op.abort_args()).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo() -> Option<Folder> {
        pi_rpc::command("git").arg("--version").output().ok()?;
        let dir = Folder::here(std::env::temp_dir().join(format!(
            "gentle-git-ops-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        )));
        std::fs::create_dir_all(dir.path()).unwrap();
        let git = |args: &[&str]| run(&dir, args).unwrap();
        git(&["init", "-q", "-b", "main"]);
        git(&["config", "user.email", "t@example.com"]);
        git(&["config", "user.name", "T"]);
        git(&["config", "commit.gpgsign", "false"]);
        Some(dir)
    }

    fn commit(dir: &Folder, file: &str, text: &str, subject: &str) -> String {
        std::fs::write(dir.join(file), text).unwrap();
        run(dir, &["add", "--", file]).unwrap();
        run(dir, &["commit", "-q", "-m", subject]).unwrap();
        run(dir, &["rev-parse", "HEAD"]).unwrap().trim().to_string()
    }

    /// A conflicting cherry-pick is detected and can be abandoned; the
    /// other commit actions land where they should.
    #[test]
    fn commit_actions_against_a_temp_repo() {
        let Some(dir) = repo() else { return };
        let base = commit(&dir, "a.txt", "one\n", "base");
        let second = commit(&dir, "a.txt", "two\n", "second");

        // Branch and tag at the first commit; names git refuses fail early.
        create_branch(&dir, "side", &base, true).unwrap();
        assert!(create_branch(&dir, "bad name", &base, false).is_err());
        assert!(create_tag(&dir, "  ", &base, "").is_err());
        create_tag(&dir, "v1", &base, "first release").unwrap();
        assert_eq!(
            run(&dir, &["cat-file", "-t", "v1"]).unwrap().trim(),
            "tag",
            "a message makes an annotated tag"
        );

        // On `side`, picking `second` conflicts with a change of its own.
        commit(&dir, "a.txt", "three\n", "side change");
        assert!(cherry_pick(&dir, &second, false).is_err());
        assert_eq!(
            super::super::log::in_progress(&dir),
            Some(InProgress::CherryPick)
        );
        abort_in_progress(&dir, InProgress::CherryPick).unwrap();
        assert_eq!(super::super::log::in_progress(&dir), None);

        // Revert makes a commit without an editor; reset moves the branch back.
        let before = run(&dir, &["rev-parse", "HEAD"]).unwrap();
        revert(&dir, before.trim(), false).unwrap();
        reset(&dir, before.trim(), ResetMode::DiscardChanges).unwrap();
        assert_eq!(run(&dir, &["rev-parse", "HEAD"]).unwrap(), before);

        reword_head(&dir, "side change, reworded").unwrap();
        assert_eq!(
            message(&dir, "HEAD").as_deref(),
            Some("side change, reworded")
        );

        let files = commit_files(&dir, &second, Some(&base));
        assert_eq!(files.len(), 1);
        assert_eq!(
            (files[0].status, files[0].added, files[0].removed),
            ('M', Some(1), Some(1))
        );
        // The root commit compares with nothing.
        assert_eq!(commit_files(&dir, &base, None)[0].status, 'A');

        let _ = std::fs::remove_dir_all(dir.path());
    }

    #[test]
    fn delete_branch_against_a_temp_repo() {
        let Some(dir) = repo() else { return };
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(dir.path().to_path_buf());

        let base = commit(&dir, "a.txt", "base\n", "base");

        // 1. Merged branch with no upstream: safe delete (`-d`) succeeds.
        create_branch(&dir, "merged", &base, true).unwrap();
        let merged_tip = commit(&dir, "merged.txt", "merged\n", "merged commit");
        switch(&dir, "main").unwrap();
        run(&dir, &["merge", "--no-edit", "merged"]).unwrap();
        let check = branch_delete_check(&dir, "merged").unwrap();
        assert_eq!(
            check,
            BranchDeleteCheck {
                identity: BranchRefIdentity {
                    tip: merged_tip,
                    symref: None,
                },
                target: "main".into(),
                merge_state: BranchMergeState::Commits(0),
                unpushed_to_upstream: false,
            }
        );
        assert!(!check.force());
        assert!(check.requires_merged_head());
        delete_branch(
            &dir,
            "merged",
            &check.identity,
            check.force(),
            check.requires_merged_head(),
        )
        .unwrap();
        assert!(
            !super::super::refs_snapshot(&dir)
                .unwrap()
                .branches
                .iter()
                .any(|b| b.name == "merged")
        );

        // 2. Tracked branch merged into `main` with an unpushed commit against
        //    its upstream: `force` is true (`-D`) while `requires_merged_head`
        //    stays true. Advancing the branch after preflight is refused with
        //    `Changed` so the new commit is never deleted without re-confirming.
        let remote = std::env::temp_dir().join(format!(
            "gentle-git-ops-remote-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&remote).unwrap();
        let _cleanup_remote = Cleanup(remote.clone());
        run(&Folder::here(&remote), &["init", "--bare", "-q"]).unwrap();
        add_remote(&dir, "origin", &remote.to_string_lossy()).unwrap();

        create_branch(&dir, "tracked", &base, true).unwrap();
        commit(&dir, "t1.txt", "t1\n", "tracked initial");
        run(&dir, &["push", "-u", "-q", "origin", "tracked"]).unwrap();
        let tracked_tip = commit(&dir, "t2.txt", "t2\n", "unpushed local commit");
        switch(&dir, "main").unwrap();
        run(&dir, &["merge", "--no-edit", "--no-ff", "tracked"]).unwrap();

        let check = branch_delete_check(&dir, "tracked").unwrap();
        assert_eq!(
            check,
            BranchDeleteCheck {
                identity: BranchRefIdentity {
                    tip: tracked_tip,
                    symref: None,
                },
                target: "main".into(),
                merge_state: BranchMergeState::Commits(0),
                unpushed_to_upstream: true,
            }
        );
        assert!(check.force());
        assert!(check.requires_merged_head());
        // Simulate another process advancing `tracked` after the check:
        // deletion bound to the old identity must refuse with `Changed` and
        // keep the new commit intact.
        switch(&dir, "tracked").unwrap();
        let moved_tip = commit(&dir, "t3.txt", "t3\n", "commit added after check");
        switch(&dir, "main").unwrap();
        assert_eq!(
            delete_branch(&dir, "tracked", &check.identity, true, true),
            Err(DeleteBranchError::Changed)
        );
        // Re-check sees the new unmerged commit and deletes when confirmed.
        let recheck = branch_delete_check(&dir, "tracked").unwrap();
        assert_eq!(
            recheck,
            BranchDeleteCheck {
                identity: BranchRefIdentity {
                    tip: moved_tip,
                    symref: None,
                },
                target: "main".into(),
                merge_state: BranchMergeState::Commits(1),
                unpushed_to_upstream: true,
            }
        );
        assert!(recheck.force());
        assert!(!recheck.requires_merged_head());
        assert_eq!(
            delete_branch(&dir, "tracked", &recheck.identity, false, true),
            Err(DeleteBranchError::Changed)
        );
        delete_branch(
            &dir,
            "tracked",
            &recheck.identity,
            recheck.force(),
            recheck.requires_merged_head(),
        )
        .unwrap();
        assert!(
            !super::super::refs_snapshot(&dir)
                .unwrap()
                .branches
                .iter()
                .any(|b| b.name == "tracked")
        );
        assert!(
            git(
                &dir,
                &["config", "--local", "--get", "branch.tracked.remote"]
            )
            .is_none()
        );

        // 3. Unmerged branch: non-forced refuses, forced deletes it.
        create_branch(&dir, "unmerged", &base, true).unwrap();
        let unmerged_tip = commit(&dir, "u.txt", "u\n", "unmerged commit");
        switch(&dir, "main").unwrap();
        let check = branch_delete_check(&dir, "unmerged").unwrap();
        assert_eq!(
            check,
            BranchDeleteCheck {
                identity: BranchRefIdentity {
                    tip: unmerged_tip,
                    symref: None,
                },
                target: "main".into(),
                merge_state: BranchMergeState::Commits(1),
                unpushed_to_upstream: false,
            }
        );
        assert!(check.force());
        assert!(matches!(
            delete_branch(&dir, "unmerged", &check.identity, false, false),
            Err(DeleteBranchError::Failed(_))
        ));
        delete_branch(
            &dir,
            "unmerged",
            &check.identity,
            check.force(),
            check.requires_merged_head(),
        )
        .unwrap();
        assert!(
            !super::super::refs_snapshot(&dir)
                .unwrap()
                .branches
                .iter()
                .any(|b| b.name == "unmerged")
        );

        // 4. Symbolic branch pointing to `main`: deletes only the alias and
        //    leaves `main` intact.
        run(
            &dir,
            &["symbolic-ref", "refs/heads/alias", "refs/heads/main"],
        )
        .unwrap();
        let alias_check = branch_delete_check(&dir, "alias").unwrap();
        assert_eq!(
            alias_check.identity.symref.as_deref(),
            Some("refs/heads/main")
        );
        delete_branch(
            &dir,
            "alias",
            &alias_check.identity,
            alias_check.force(),
            alias_check.requires_merged_head(),
        )
        .unwrap();
        assert!(
            git(
                &dir,
                &["rev-parse", "--verify", "--quiet", "refs/heads/alias"]
            )
            .is_none()
        );
        assert!(
            git(
                &dir,
                &["rev-parse", "--verify", "--quiet", "refs/heads/main"]
            )
            .is_some()
        );

        // 5. Deleting the current branch fails even with `force = true`.
        let main_id = branch_delete_check(&dir, "main").unwrap().identity;
        assert!(matches!(
            delete_branch(&dir, "main", &main_id, true, false),
            Err(DeleteBranchError::Failed(_))
        ));

        // 6. Missing branch fails `branch_delete_check` instead of escalating to force,
        //    even when a descendant branch shares its prefix (`topic/sub`).
        assert!(branch_delete_check(&dir, "does-not-exist").is_err());
        create_branch(&dir, "topic/sub", &base, false).unwrap();
        assert!(branch_delete_check(&dir, "topic").is_err());
        let sub_check = branch_delete_check(&dir, "topic/sub").unwrap();
        delete_branch(
            &dir,
            "topic/sub",
            &sub_check.identity,
            sub_check.force(),
            sub_check.requires_merged_head(),
        )
        .unwrap();

        // 6b. Merged branch whose upstream tracking ref was deleted and pruned:
        //     preflight falls back to HEAD instead of failing on the gone upstream.
        create_branch(&dir, "pruned", &base, true).unwrap();
        commit(&dir, "p.txt", "p\n", "pruned branch commit");
        run(&dir, &["push", "-u", "-q", "origin", "pruned"]).unwrap();
        switch(&dir, "main").unwrap();
        run(&dir, &["merge", "--no-edit", "--no-ff", "pruned"]).unwrap();
        run(&dir, &["push", "-q", "origin", "--delete", "pruned"]).unwrap();
        run(&dir, &["fetch", "-q", "--prune", "origin"]).unwrap();
        let pruned_check = branch_delete_check(&dir, "pruned").unwrap();
        assert_eq!(pruned_check.merge_state, BranchMergeState::Commits(0));
        assert!(!pruned_check.unpushed_to_upstream);
        assert!(!pruned_check.force());
        delete_branch(
            &dir,
            "pruned",
            &pruned_check.identity,
            pruned_check.force(),
            pruned_check.requires_merged_head(),
        )
        .unwrap();

        // 7. Branch checked out in another worktree cannot be deleted even with force.
        create_branch(&dir, "in-wt", &base, false).unwrap();
        let wt_path = super::super::add_worktree(&dir, "in-wt", false).unwrap();
        let _cleanup_wt = Cleanup(wt_path);
        let wt_check = branch_delete_check(&dir, "in-wt").unwrap();
        assert!(matches!(
            delete_branch(&dir, "in-wt", &wt_check.identity, true, false),
            Err(DeleteBranchError::Failed(_))
        ));

        // 8. Branch reserved by a paused rebase (detached HEAD in worktree)
        //    cannot be deleted even with `force = true`.
        create_branch(&dir, "rebasing", &base, true).unwrap();
        commit(&dir, "conflict.txt", "branch side\n", "branch conflict");
        switch(&dir, "main").unwrap();
        commit(&dir, "conflict.txt", "main side\n", "main conflict");
        switch(&dir, "rebasing").unwrap();
        assert!(run(&dir, &["rebase", "main"]).is_err());
        let rebase_check = branch_delete_check(&dir, "rebasing").unwrap();
        assert!(matches!(
            delete_branch(&dir, "rebasing", &rebase_check.identity, true, false),
            Err(DeleteBranchError::Failed(_))
        ));
        run(&dir, &["rebase", "--abort"]).unwrap();
        switch(&dir, "main").unwrap();

        // 9. Unborn HEAD is explicitly distinguished from a failed read.
        let main_ref = git(&dir, &["rev-parse", "--verify", "refs/heads/main"])
            .unwrap()
            .trim()
            .to_string();
        create_branch(&dir, "side", &main_ref, false).unwrap();
        run(&dir, &["symbolic-ref", "HEAD", "refs/heads/unborn-branch"]).unwrap();
        let unborn_check = branch_delete_check(&dir, "side").unwrap();
        assert_eq!(unborn_check.merge_state, BranchMergeState::UnbornHead);
        assert!(unborn_check.force());
    }
}
