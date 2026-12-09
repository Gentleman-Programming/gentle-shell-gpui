//! The Changes tab's commit button: what it offers and whether it can act,
//! from what is staged, the summary and the Amend toggle.

/// The commit button's state. The button always stands for committing;
/// when it can't act, the state says why.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommitButton {
    /// Commit the `files` staged files with the summary written.
    Commit { files: usize },
    /// Files are staged but there is no summary yet: write one, or let the
    /// model write it (the submit key does that).
    NeedsSummary { files: usize },
    /// Nothing is staged while the working tree has changes.
    NothingStaged,
    /// The working tree is clean.
    NothingToCommit,
    /// Rewrite the last commit, with whatever is staged (possibly nothing:
    /// a new message alone).
    Amend,
}

/// What the submit key (Cmd/Ctrl+Enter) does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Submit {
    Commit,
    /// Write the message from the staged diff first.
    Generate,
    Nothing,
}

impl CommitButton {
    /// `changes` counts every changed file, `staged` those with staged
    /// changes.
    pub fn new(changes: usize, staged: usize, has_summary: bool, amend: bool) -> Self {
        match (amend, staged, has_summary) {
            (true, _, _) => CommitButton::Amend,
            (false, 0, _) if changes == 0 => CommitButton::NothingToCommit,
            (false, 0, _) => CommitButton::NothingStaged,
            (false, files, false) => CommitButton::NeedsSummary { files },
            (false, files, true) => CommitButton::Commit { files },
        }
    }

    /// Whether a click commits.
    pub fn enabled(self) -> bool {
        matches!(self, CommitButton::Commit { .. } | CommitButton::Amend)
    }

    pub fn submit(self) -> Submit {
        match self {
            CommitButton::Commit { .. } | CommitButton::Amend => Submit::Commit,
            CommitButton::NeedsSummary { .. } => Submit::Generate,
            CommitButton::NothingStaged | CommitButton::NothingToCommit => Submit::Nothing,
        }
    }

    /// The staged files the label counts, when it counts them.
    pub fn files(self) -> Option<usize> {
        match self {
            CommitButton::Commit { files } | CommitButton::NeedsSummary { files } => Some(files),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{CommitButton, Submit};

    #[test]
    fn a_staged_file_with_a_summary_commits() {
        let button = CommitButton::new(5, 2, true, false);
        assert_eq!(button, CommitButton::Commit { files: 2 });
        assert!(button.enabled());
        assert_eq!(button.submit(), Submit::Commit);
        assert_eq!(button.files(), Some(2));
    }

    #[test]
    fn without_a_summary_the_button_waits_and_the_key_writes_one() {
        let button = CommitButton::new(5, 2, false, false);
        assert_eq!(button, CommitButton::NeedsSummary { files: 2 });
        assert!(!button.enabled());
        assert_eq!(button.submit(), Submit::Generate);
        assert_eq!(button.files(), Some(2));
    }

    #[test]
    fn nothing_staged_tells_a_dirty_tree_from_a_clean_one() {
        let dirty = CommitButton::new(3, 0, true, false);
        assert_eq!(dirty, CommitButton::NothingStaged);
        assert!(!dirty.enabled());
        assert_eq!(dirty.submit(), Submit::Nothing);
        let clean = CommitButton::new(0, 0, false, false);
        assert_eq!(clean, CommitButton::NothingToCommit);
        assert!(!clean.enabled());
        assert_eq!(clean.submit(), Submit::Nothing);
    }

    #[test]
    fn amend_acts_with_or_without_staged_files_and_summary() {
        for (changes, staged, summary) in [(0, 0, false), (3, 0, true), (3, 2, false)] {
            let button = CommitButton::new(changes, staged, summary, true);
            assert_eq!(button, CommitButton::Amend);
            assert!(button.enabled());
            assert_eq!(button.submit(), Submit::Commit);
            assert_eq!(button.files(), None);
        }
    }
}
