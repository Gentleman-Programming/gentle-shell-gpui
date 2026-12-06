//! What the switcher reads from disk: files under the workspace root,
//! local git branches (with the worktree each is checked out in) and the
//! subfolders of a typed path; plus `git switch` for the branch rows.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use gentle_core::explorer::Entry;

/// At most this many entries of a typed path's folder are read.
const MAX_FOLDER_ENTRIES: usize = 5_000;

/// `dir`'s subfolders (symlinks to folders included); `None` when it can't
/// be read (missing, a file, no permission).
pub(super) fn list_folders(dir: &Path) -> Option<Vec<Entry>> {
    let entries = std::fs::read_dir(dir).ok()?;
    Some(
        entries
            .flatten()
            .take(MAX_FOLDER_ENTRIES)
            .filter(|item| item.path().is_dir())
            .map(|item| Entry {
                name: item.file_name().to_string_lossy().into_owned(),
                is_dir: true,
            })
            .collect(),
    )
}

/// Files under `root`, relative, honoring `.gitignore`; at most `cap`. The
/// switcher's file list and the composer's `@` search read the folder this
/// way, so both name the same files.
pub(crate) fn walk_files(root: &Path, cap: usize) -> Vec<String> {
    ignore::WalkBuilder::new(root)
        .build()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_some_and(|t| t.is_file()))
        .filter_map(|entry| {
            entry
                .path()
                .strip_prefix(root)
                .ok()
                .map(|p| p.to_string_lossy().into_owned())
        })
        .take(cap)
        .collect()
}

fn git_command(root: &Path) -> Command {
    let mut command = crate::features::backend::git(root, &[]);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

/// A local branch as the switcher lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Branch {
    pub name: String,
    /// Checked out here.
    pub current: bool,
    /// The folder of the other worktree it is checked out in (git keeps a
    /// branch in one at a time): choosing it opens an agent tab there.
    pub worktree: Option<PathBuf>,
    /// That worktree's folder is gone.
    pub missing: bool,
}

/// Local branches; empty outside a repository.
pub(super) fn list_branches(root: &Path) -> Vec<Branch> {
    let Ok(out) = git_command(root)
        .args([
            "branch",
            "--format=%(HEAD)%00%(worktreepath)%00%(refname:short)",
        ])
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    let mut branches = parse_branches(&String::from_utf8_lossy(&out.stdout));
    for branch in &mut branches {
        if let Some(folder) = &branch.worktree {
            let folder = crate::features::backend::host_path(root, &folder.to_string_lossy());
            branch.missing = !folder.exists();
            branch.worktree = Some(folder);
        }
    }
    branches
}

/// `git branch --format=%(HEAD)%00%(worktreepath)%00%(refname:short)`; a
/// detached HEAD's `(HEAD detached at …)` line is skipped.
fn parse_branches(raw: &str) -> Vec<Branch> {
    raw.lines()
        .filter_map(|line| {
            let mut fields = line.split('\0');
            let (head, folder, name) = (fields.next()?, fields.next()?, fields.next()?.trim());
            if name.is_empty() || name.starts_with('(') {
                return None;
            }
            let current = head == "*";
            Some(Branch {
                name: name.to_string(),
                current,
                worktree: (!current && !folder.is_empty()).then(|| PathBuf::from(folder)),
                missing: false,
            })
        })
        .collect()
}

/// `git switch <branch>` in `root`; the error is git's own message.
pub fn switch_branch(root: &Path, branch: &str) -> Result<(), String> {
    let out = git_command(root)
        .args(["switch", branch])
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{Branch, list_branches, parse_branches};

    #[test]
    fn branches_parse_with_the_current_one_and_worktrees_marked() {
        let raw = "*\0/code/shop\0main\n \0/code/shop.worktrees/login\0feature/login\n \0\0feature/x\n*\0/code/shop\0(HEAD detached at 1234)\n\n";
        let branch = |name: &str, current: bool, worktree: Option<&str>| Branch {
            name: name.to_string(),
            current,
            worktree: worktree.map(PathBuf::from),
            missing: false,
        };
        assert_eq!(
            parse_branches(raw),
            vec![
                branch("main", true, None),
                branch("feature/login", false, Some("/code/shop.worktrees/login")),
                branch("feature/x", false, None),
            ]
        );
    }

    /// Against a real repository: a branch in another worktree names its
    /// folder, and says when that folder is gone.
    #[test]
    fn branches_in_other_worktrees_against_temp_repo() {
        use crate::features::git::{add_worktree, run, toplevel};
        if pi_rpc::command("git").arg("--version").output().is_err() {
            return;
        }
        let dir = std::env::temp_dir().join(format!(
            "gs-palette-branches-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let sh = |args: &[&str]| run(&dir, args).unwrap();
        sh(&["init", "-q", "-b", "main"]);
        sh(&["config", "user.email", "t@example.com"]);
        sh(&["config", "user.name", "T"]);
        sh(&["config", "commit.gpgsign", "false"]);
        sh(&["commit", "-q", "--allow-empty", "-m", "first"]);
        sh(&["branch", "plain"]);
        let top = toplevel(&dir).unwrap();
        let login = add_worktree(&top, "login", true).unwrap();
        let gone = add_worktree(&top, "gone", true).unwrap();
        std::fs::remove_dir_all(&gone).unwrap();

        let branches = list_branches(&top);
        let find = |name: &str| branches.iter().find(|b| b.name == name).unwrap();
        assert!(find("main").current && find("main").worktree.is_none());
        assert_eq!(find("plain").worktree, None);
        assert_eq!(find("login").worktree.as_deref(), Some(login.as_path()));
        assert!(!find("login").missing);
        assert_eq!(find("gone").worktree.as_deref(), Some(gone.as_path()));
        assert!(find("gone").missing);
        // From the linked worktree, the main one's branch is the one elsewhere.
        let from_login = list_branches(&login);
        let main = from_login.iter().find(|b| b.name == "main").unwrap();
        assert_eq!(main.worktree.as_deref(), Some(top.as_path()));

        let _ = std::fs::remove_dir_all(login.parent().unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
