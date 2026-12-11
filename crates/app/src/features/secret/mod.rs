//! `gentle-secret`: an agent asking the user for a secret (or a yes/no on a
//! command that will receive one) in a native dialog of this app, so the
//! value never passes through the conversation. The shim runs
//! `gentle-shell-gpui --secret --json '<request>'`; `cli` hands the request
//! to the app that started the agent and prints its answer, the only place
//! the value goes. The requests and answers are `gentle_core::secret`.
//! Under an agent this machine's `gentle-shell-server` started, the
//! request goes through that server instead (`server`), by the token it
//! gave the agent; elsewhere, to the app over its instance record.

pub mod cli;
mod server;

/// The command `pid` and the processes above it, nearest first, read from
/// the real process tree. Slow on macOS (`ps` per level): the app calls it
/// off its UI thread and finds the conversation with
/// `gentle_core::secret::owner`.
pub fn ancestors(pid: u32) -> Vec<u32> {
    gentle_core::secret::ancestors(pid, crate::features::screen::parent)
}
