//! `gentle-secret`: an agent asking the user for a secret (or a yes/no on a
//! command that will receive one) in a native dialog of this app, so the
//! value never passes through the conversation. The shim runs
//! `gentle-shell-gpui --secret --json '<request>'`; `cli` hands the request
//! to the app that started the agent and prints its answer, the only place
//! the value goes. The requests and answers are `gentle_core::secret`.

pub mod cli;

/// Which of `backends` (each conversation's agent process) the command
/// `pid` runs under, walking up the real process tree.
pub fn owner(pid: u32, backends: &[u32]) -> Option<usize> {
    gentle_core::secret::owner(pid, backends, crate::features::screen::parent)
}
