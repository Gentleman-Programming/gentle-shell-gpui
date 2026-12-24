//! The Git pane's operations: the arguments each one hands `git`, the
//! sequence git stops in when one conflicts, and a commit's changed files.

use std::collections::BTreeMap;

use super::status::parse_numstat;

/// How Pull brings the upstream's commits in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PullMode {
    /// Fast-forward when possible, else a merge commit.
    #[default]
    Merge,
    /// Only a fast-forward; refuses when the branches diverged.
    FastForwardOnly,
    /// Replay local commits on top of the upstream.
    Rebase,
}

impl PullMode {
    pub const ALL: [PullMode; 3] = [PullMode::Merge, PullMode::FastForwardOnly, PullMode::Rebase];

    /// Its name in the pull menu, in the interface language (`language::text`).
    pub fn label_key(self) -> &'static str {
        match self {
            PullMode::Merge => "history.pull_mode.merge",
            PullMode::FastForwardOnly => "history.pull_mode.fast_forward_only",
            PullMode::Rebase => "history.pull_mode.rebase",
        }
    }

    /// `git pull` with this mode; never opens an editor.
    pub fn args(self) -> &'static [&'static str] {
        match self {
            PullMode::Merge => &["pull", "--no-rebase", "--no-edit"],
            PullMode::FastForwardOnly => &["pull", "--ff-only"],
            PullMode::Rebase => &["pull", "--rebase"],
        }
    }
}

/// What Reset keeps when it moves the current branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetMode {
    /// The commits' changes and the work tree stay, unstaged (`--mixed`).
    KeepChanges,
    /// The work tree and the index match the commit (`--hard`).
    DiscardChanges,
}

impl ResetMode {
    pub fn flag(self) -> &'static str {
        match self {
            ResetMode::KeepChanges => "--mixed",
            ResetMode::DiscardChanges => "--hard",
        }
    }
}

/// How a local branch's commits compare to `HEAD` before deletion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BranchMergeState {
    /// `HEAD` points to a commit and the branch has this many commits not in `HEAD`.
    Commits(u64),
    /// `HEAD` has no commits yet (unborn); deletion requires force.
    UnbornHead,
}

/// Exact identity of a local branch ref captured during preflight so deletion
/// can verify the ref did not move or change between check and confirmation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchRefIdentity {
    /// Full commit OID `refs/heads/<branch>` resolved to when checked.
    pub tip: String,
    /// Target ref when `refs/heads/<branch>` is a symbolic ref, `None` for an
    /// ordinary local branch ref.
    pub symref: Option<String>,
}

/// What git says about a local branch before deletion: its checked identity,
/// the `HEAD` target it was compared against, how it compares to `HEAD`, and
/// whether `git branch -d` would still refuse because of unpushed commits
/// against its configured upstream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchDeleteCheck {
    pub identity: BranchRefIdentity,
    /// Current branch name at `HEAD` when checked, or `"HEAD"` if detached.
    pub target: String,
    /// How the branch compares to `HEAD`.
    pub merge_state: BranchMergeState,
    /// True when the branch tracks an upstream missing some of its commits.
    pub unpushed_to_upstream: bool,
}

/// Title, body, confirm button label and `-D` flag for the delete-branch
/// confirmation dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchDeletePrompt {
    pub title: String,
    pub description: String,
    pub ok: String,
    pub force: bool,
}

impl BranchDeleteCheck {
    /// Whether `git branch -D` is needed so deletion does not get blocked by
    /// unmerged commits, an unborn `HEAD`, or an unpushed upstream.
    pub fn force(&self) -> bool {
        !matches!(self.merge_state, BranchMergeState::Commits(0)) || self.unpushed_to_upstream
    }

    /// Whether the confirmation presented the branch as already merged into
    /// `HEAD` (so deletion must re-verify `HEAD..tip == 0` even when `-D` is
    /// needed for an unpushed upstream).
    pub fn requires_merged_head(&self) -> bool {
        matches!(self.merge_state, BranchMergeState::Commits(0))
    }

    /// Build the localized confirmation dialog copy and force flag for deleting
    /// `branch` against the checked `HEAD` target (`self.target`).
    pub fn prompt(
        &self,
        branch: &str,
        text: &dyn Fn(&'static str) -> String,
    ) -> BranchDeletePrompt {
        let target = self.target.as_str();
        let force = self.force();
        let (title, description, ok) = match self.merge_state {
            BranchMergeState::Commits(0) => (
                format!(
                    "{} \u{201c}{branch}\u{201d}?",
                    text("history.confirm.delete_branch_title_prefix")
                ),
                format!(
                    "{} {target}. {}",
                    text("history.confirm.delete_branch_merged_prefix"),
                    text("history.confirm.delete_branch_remote_note")
                ),
                text("history.confirm.delete_branch_ok"),
            ),
            BranchMergeState::Commits(n) => (
                format!(
                    "{} \u{201c}{branch}\u{201d}?",
                    text("history.confirm.delete_branch_unmerged_title_prefix")
                ),
                format!(
                    "{} {n} {} {target}. {}",
                    text("history.confirm.delete_branch_unmerged_prefix"),
                    text(if n == 1 {
                        "history.confirm.delete_branch_unmerged_one"
                    } else {
                        "history.confirm.delete_branch_unmerged_other"
                    }),
                    text("history.confirm.delete_branch_unmerged_remote_note")
                ),
                text("history.confirm.delete_branch_force_ok"),
            ),
            BranchMergeState::UnbornHead => (
                format!(
                    "{} \u{201c}{branch}\u{201d}?",
                    text("history.confirm.delete_branch_title_prefix")
                ),
                text("history.confirm.delete_branch_why"),
                text("history.confirm.delete_branch_force_ok"),
            ),
        };
        BranchDeletePrompt {
            title,
            description,
            ok,
            force,
        }
    }
}

/// A command git stopped in the middle of, waiting on the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InProgress {
    Rebase,
    Merge,
    CherryPick,
    Revert,
}

impl InProgress {
    /// What git leaves in its directory while each one is under way. A
    /// rebase is asked first: it may also leave `CHERRY_PICK_HEAD` behind.
    const MARKERS: [(&'static str, InProgress); 5] = [
        ("rebase-merge", InProgress::Rebase),
        ("rebase-apply", InProgress::Rebase),
        ("MERGE_HEAD", InProgress::Merge),
        ("CHERRY_PICK_HEAD", InProgress::CherryPick),
        ("REVERT_HEAD", InProgress::Revert),
    ];

    /// The command in progress, from which entries exist in the git
    /// directory.
    pub fn detect(exists: impl Fn(&str) -> bool) -> Option<InProgress> {
        Self::MARKERS
            .iter()
            .find(|(name, _)| exists(name))
            .map(|(_, op)| *op)
    }

    /// The command's name in the banner and its confirmation, in the
    /// interface language (`language::text`).
    pub fn label_key(self) -> &'static str {
        match self {
            InProgress::Rebase => "history.in_progress.rebase",
            InProgress::Merge => "history.in_progress.merge",
            InProgress::CherryPick => "history.in_progress.cherry_pick",
            InProgress::Revert => "history.in_progress.revert",
        }
    }

    fn command(self) -> &'static str {
        match self {
            InProgress::Rebase => "rebase",
            InProgress::Merge => "merge",
            InProgress::CherryPick => "cherry-pick",
            InProgress::Revert => "revert",
        }
    }

    /// Carry on once the conflicts are resolved and staged. The editor is
    /// `true`, so git keeps the message it prepared.
    pub fn continue_args(self) -> Vec<&'static str> {
        vec!["-c", "core.editor=true", self.command(), "--continue"]
    }

    /// Give up and go back to where it started.
    pub fn abort_args(self) -> Vec<&'static str> {
        vec![self.command(), "--abort"]
    }
}

/// A file a commit changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitFile {
    pub path: String,
    /// The path before a rename or copy.
    pub old_path: Option<String>,
    /// `A`, `M`, `D`, `R`, `C`, `T`.
    pub status: char,
    /// `None` for binary files.
    pub added: Option<u64>,
    pub removed: Option<u64>,
}

/// `git diff-tree` arguments for a commit's changes against its first
/// parent (`parent`), or against nothing for a root commit. `kind` is
/// `--name-status` or `--numstat`.
pub fn diff_tree_args<'a>(kind: &'a str, hash: &'a str, parent: Option<&'a str>) -> Vec<&'a str> {
    let mut args = vec!["diff-tree", "-r", "-M", "-z", "--no-commit-id", kind];
    match parent {
        Some(parent) => args.extend([parent, hash]),
        None => args.extend(["--root", hash]),
    }
    args
}

/// Join `diff-tree -z --name-status` and `diff-tree -z --numstat` output.
pub fn parse_commit_files(name_status: &str, numstat: &str) -> Vec<CommitFile> {
    let counts: BTreeMap<String, (Option<u64>, Option<u64>)> = parse_numstat(numstat);
    let mut fields = name_status.split('\0').filter(|f| !f.is_empty());
    let mut files = Vec::new();
    while let Some(code) = fields.next() {
        let Some(status) = code.chars().next() else {
            continue;
        };
        // Renames and copies name the old path, then the new one.
        let (old_path, path) = if matches!(status, 'R' | 'C') {
            let old = fields.next();
            (old.map(str::to_string), fields.next())
        } else {
            (None, fields.next())
        };
        let Some(path) = path else { break };
        let (added, removed) = counts.get(path).copied().unwrap_or((None, None));
        files.push(CommitFile {
            path: path.to_string(),
            old_path,
            status,
            added,
            removed,
        });
    }
    files
}

/// What the agent is asked when the user wants a commit explained.
pub fn explain_prompt(short: &str, subject: &str) -> String {
    format!(
        "Explain commit {short} (\"{subject}\") in this repository: what it changes and why. \
         Read it with `git show {short}` and the code around it. Don't change any files."
    )
}

/// `message` with its first line replaced by `subject`; the body stays.
pub fn replace_subject(message: &str, subject: &str) -> String {
    let body = message.split_once('\n').map_or("", |(_, rest)| rest).trim();
    if body.is_empty() {
        subject.trim().to_string()
    } else {
        format!("{}\n\n{body}", subject.trim())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn in_progress_prefers_rebase_and_reads_each_marker() {
        assert_eq!(InProgress::detect(|_| false), None);
        assert_eq!(
            InProgress::detect(|n| n == "MERGE_HEAD"),
            Some(InProgress::Merge)
        );
        // A rebase that stopped on a picked commit leaves CHERRY_PICK_HEAD too.
        assert_eq!(
            InProgress::detect(|n| n == "CHERRY_PICK_HEAD" || n == "rebase-merge"),
            Some(InProgress::Rebase)
        );
        assert_eq!(
            InProgress::detect(|n| n == "REVERT_HEAD"),
            Some(InProgress::Revert)
        );
    }

    #[test]
    fn replacing_the_subject_keeps_the_body() {
        assert_eq!(
            replace_subject(
                "old\n\nWhy it changed.\n\nCo-authored-by: X <x@y>\n",
                " new "
            ),
            "new\n\nWhy it changed.\n\nCo-authored-by: X <x@y>"
        );
        assert_eq!(replace_subject("old", "new"), "new");
    }

    #[test]
    fn commit_files_join_statuses_renames_and_counts() {
        let name_status = "M\0src/a.rs\0R087\0old/b.rs\0new/b.rs\0A\0logo.png\0D\0gone.txt\0";
        let numstat =
            "3\t1\tsrc/a.rs\x002\t2\t\0old/b.rs\0new/b.rs\0-\t-\tlogo.png\x000\t9\tgone.txt\0";
        let files = parse_commit_files(name_status, numstat);
        assert_eq!(files.len(), 4);
        assert_eq!(
            files[0],
            CommitFile {
                path: "src/a.rs".into(),
                old_path: None,
                status: 'M',
                added: Some(3),
                removed: Some(1),
            }
        );
        assert_eq!(files[1].status, 'R');
        assert_eq!(files[1].old_path.as_deref(), Some("old/b.rs"));
        assert_eq!(files[1].path, "new/b.rs");
        assert_eq!((files[1].added, files[1].removed), (Some(2), Some(2)));
        // Binary: no counts.
        assert_eq!((files[2].added, files[2].removed), (None, None));
        assert_eq!(files[3].status, 'D');
        // Truncated output stops instead of inventing a file.
        assert!(parse_commit_files("M\0", "").is_empty());
    }

    #[test]
    fn branch_delete_check_force_rules() {
        let id = BranchRefIdentity {
            tip: "0123456789abcdef0123456789abcdef01234567".to_string(),
            symref: None,
        };
        let merged = BranchDeleteCheck {
            identity: id.clone(),
            target: "main".into(),
            merge_state: BranchMergeState::Commits(0),
            unpushed_to_upstream: false,
        };
        assert!(!merged.force());
        assert!(merged.requires_merged_head());

        let tracked_unpushed = BranchDeleteCheck {
            identity: id.clone(),
            target: "main".into(),
            merge_state: BranchMergeState::Commits(0),
            unpushed_to_upstream: true,
        };
        assert!(tracked_unpushed.force());
        assert!(tracked_unpushed.requires_merged_head());

        let unmerged = BranchDeleteCheck {
            identity: id.clone(),
            target: "main".into(),
            merge_state: BranchMergeState::Commits(2),
            unpushed_to_upstream: false,
        };
        assert!(unmerged.force());
        assert!(!unmerged.requires_merged_head());

        let unborn = BranchDeleteCheck {
            identity: id,
            target: "main".into(),
            merge_state: BranchMergeState::UnbornHead,
            unpushed_to_upstream: false,
        };
        assert!(unborn.force());
        assert!(!unborn.requires_merged_head());
    }

    #[test]
    fn branch_delete_prompt_uses_real_catalogs_across_all_cases() {
        let catalog = crate::locale::Catalog::builtin();
        let id = BranchRefIdentity {
            tip: "0123456789abcdef0123456789abcdef01234567".to_string(),
            symref: None,
        };
        let cases = [
            (
                BranchDeleteCheck {
                    identity: id.clone(),
                    target: "main".into(),
                    merge_state: BranchMergeState::Commits(0),
                    unpushed_to_upstream: false,
                },
                false,
                "Delete",
                "Eliminar",
            ),
            (
                BranchDeleteCheck {
                    identity: id.clone(),
                    target: "main".into(),
                    merge_state: BranchMergeState::Commits(0),
                    unpushed_to_upstream: true,
                },
                true,
                "Delete",
                "Eliminar",
            ),
            (
                BranchDeleteCheck {
                    identity: id.clone(),
                    target: "main".into(),
                    merge_state: BranchMergeState::Commits(1),
                    unpushed_to_upstream: false,
                },
                true,
                "Force delete",
                "Forzar eliminación",
            ),
            (
                BranchDeleteCheck {
                    identity: id.clone(),
                    target: "main".into(),
                    merge_state: BranchMergeState::Commits(3),
                    unpushed_to_upstream: false,
                },
                true,
                "Force delete",
                "Forzar eliminación",
            ),
            (
                BranchDeleteCheck {
                    identity: id,
                    target: "main".into(),
                    merge_state: BranchMergeState::UnbornHead,
                    unpushed_to_upstream: false,
                },
                true,
                "Force delete",
                "Forzar eliminación",
            ),
        ];

        for (check, expected_force, en_ok, es_ok) in cases {
            let en = check.prompt("feat/x", &|k| catalog.text("en", k).to_string());
            assert_eq!(en.force, expected_force);
            assert_eq!(en.ok, en_ok);
            assert!(en.title.contains("feat/x"));
            assert!(!en.title.contains("history.confirm."));
            assert!(!en.description.contains("history.confirm."));

            let es = check.prompt("feat/x", &|k| catalog.text("es", k).to_string());
            assert_eq!(es.force, expected_force);
            assert_eq!(es.ok, es_ok);
            assert!(es.title.contains("feat/x"));
            assert!(!es.title.contains("history.confirm."));
            assert!(!es.description.contains("history.confirm."));
        }
    }
}
