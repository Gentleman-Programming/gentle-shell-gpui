//! Sending the review's notes to an agent: what the review asks of the
//! workspace, which agent may get them, and marking the notes sent only once
//! the agent was handed the prompt.

use std::path::{Path, PathBuf};

use gpui_kit::{App, Entity};

use super::ReviewView;

/// Where the prompt goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendMode {
    /// Straight to the agent: a prompt, or a steer while it runs.
    Send,
    /// Into the agent's composer, to read and edit before sending.
    Insert,
}

/// The waiting notes, composed for an agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotesToSend {
    pub mode: SendMode,
    pub text: String,
    /// The notes `text` holds; those that did not fit the cap are not here.
    pub ids: Vec<String>,
    /// How many notes were waiting, fitted or not.
    pub total: usize,
    pub batch: u32,
    /// The review's repository, to tell which agents work in it.
    pub root: PathBuf,
}

/// What to do with an agent whose folder is `cwd`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// No agent is open.
    NoAgent,
    /// The agent works in the repository.
    Use,
    /// It works elsewhere: the reviewer decides.
    Ask,
}

fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Whether the active agent (working in `cwd`, when there is one) may get
/// the notes of the repository at `root`.
pub fn target(cwd: Option<&Path>, root: &Path) -> Target {
    match cwd {
        None => Target::NoAgent,
        Some(cwd) if inside(cwd, root) => Target::Use,
        Some(_) => Target::Ask,
    }
}

/// Whether `folder` is the repository `root` or a folder in it.
pub fn inside(folder: &Path, root: &Path) -> bool {
    canonical(folder).starts_with(canonical(root))
}

/// The prompt was `handed` over (or not): only when it was, the notes in it
/// are marked sent. A failed hand over leaves every note as it was.
pub fn deliver(
    review: &Entity<ReviewView>,
    send: &NotesToSend,
    handed: bool,
    cx: &mut App,
) -> bool {
    if handed {
        review.update(cx, |review, cx| review.notes_sent(send, cx));
    }
    handed
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{Target, inside, target};

    #[test]
    fn no_agent_open_means_nothing_to_send_to() {
        assert_eq!(target(None, Path::new("/repo")), Target::NoAgent);
    }

    #[test]
    fn an_agent_in_the_repository_or_below_it_gets_the_notes() {
        assert_eq!(
            target(Some(Path::new("/repo")), Path::new("/repo")),
            Target::Use
        );
        assert_eq!(
            target(Some(Path::new("/repo/crates/app")), Path::new("/repo")),
            Target::Use
        );
    }

    #[test]
    fn an_agent_elsewhere_is_asked_about_even_when_the_name_starts_the_same() {
        assert_eq!(
            target(Some(Path::new("/other")), Path::new("/repo")),
            Target::Ask
        );
        assert_eq!(
            target(Some(Path::new("/repo-two")), Path::new("/repo")),
            Target::Ask
        );
        assert!(!inside(Path::new("/"), Path::new("/repo")));
    }
}
