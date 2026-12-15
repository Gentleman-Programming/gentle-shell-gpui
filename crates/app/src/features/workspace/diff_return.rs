//! Where closing a file editor goes back to when a diff's ✎ opened it.

use std::path::{Path, PathBuf};

/// What closing the editor brings back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ReturnTo {
    /// The file's diff, in the pane the editor took over.
    Diff(PathBuf),
    /// The review of the repository `cwd` is in, with `path` selected.
    Review { cwd: PathBuf, path: PathBuf },
}

impl ReturnTo {
    fn path(&self) -> &Path {
        match self {
            ReturnTo::Diff(path) | ReturnTo::Review { path, .. } => path,
        }
    }
}

/// An editor opened by a ✎: what it returns to, and which view it was
/// (`EntityId::as_u64`), so a pane that later shows another view, even of the
/// same file, no longer belongs to it.
#[derive(Clone, Debug)]
pub(super) struct EditorOrigin {
    pub(super) target: ReturnTo,
    pub(super) view: u64,
}

/// Why a pane is closing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CloseReason {
    /// The pane alone (its ✕, the close command), its tab stays.
    Pane,
    /// Its tab, workspace, window or the app goes with it.
    Whole,
}

/// What to bring back after the pane showing `view` of `path` closes.
pub(super) fn return_after_close(
    origin: Option<&EditorOrigin>,
    view: u64,
    path: Option<&Path>,
    reason: CloseReason,
) -> Option<ReturnTo> {
    let origin = origin?;
    (reason == CloseReason::Pane && origin.view == view && path == Some(origin.target.path()))
        .then(|| origin.target.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn origin(target: ReturnTo) -> EditorOrigin {
        EditorOrigin { target, view: 7 }
    }

    #[test]
    fn closing_the_editor_a_diff_opened_returns_to_that_diff() {
        let back = ReturnTo::Diff("/r/a.rs".into());
        assert_eq!(
            return_after_close(
                Some(&origin(back.clone())),
                7,
                Some(Path::new("/r/a.rs")),
                CloseReason::Pane
            ),
            Some(back)
        );
    }

    #[test]
    fn closing_the_editor_the_review_opened_reopens_the_review_on_that_file() {
        let back = ReturnTo::Review {
            cwd: "/r".into(),
            path: "/r/a.rs".into(),
        };
        assert_eq!(
            return_after_close(
                Some(&origin(back.clone())),
                7,
                Some(Path::new("/r/a.rs")),
                CloseReason::Pane
            ),
            Some(back)
        );
    }

    #[test]
    fn an_editor_opened_any_other_way_returns_nowhere() {
        assert_eq!(
            return_after_close(None, 7, Some(Path::new("/r/a.rs")), CloseReason::Pane),
            None
        );
    }

    #[test]
    fn navigating_the_pane_to_another_file_or_view_drops_the_return() {
        let o = origin(ReturnTo::Diff("/r/a.rs".into()));
        assert_eq!(
            return_after_close(Some(&o), 7, Some(Path::new("/r/b.rs")), CloseReason::Pane),
            None
        );
        // The same file reopened from the tree in the same pane: another view.
        assert_eq!(
            return_after_close(Some(&o), 8, Some(Path::new("/r/a.rs")), CloseReason::Pane),
            None
        );
        assert_eq!(
            return_after_close(Some(&o), 7, None, CloseReason::Pane),
            None
        );
    }

    #[test]
    fn closing_the_pane_that_is_alone_in_its_tab_still_returns() {
        // The pane's own close is a pane close however many panes the tab has.
        let back = ReturnTo::Diff("/r/a.rs".into());
        assert_eq!(
            return_after_close(
                Some(&origin(back.clone())),
                7,
                Some(Path::new("/r/a.rs")),
                CloseReason::Pane
            ),
            Some(back)
        );
    }

    #[test]
    fn closing_the_tab_window_or_app_returns_nowhere() {
        let o = origin(ReturnTo::Diff("/r/a.rs".into()));
        assert_eq!(
            return_after_close(Some(&o), 7, Some(Path::new("/r/a.rs")), CloseReason::Whole),
            None
        );
    }
}
