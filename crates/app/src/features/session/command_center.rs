//! What the Command center reads of a session and sends to it without opening
//! its tab. The reads take only what the tab already holds: none of them
//! starts, wakes or asks its agent.

use std::time::Instant;

use gentle_core::transcript::{Block, Dirty, Item};
use gpui_kit::*;
use pi_rpc::UiMethod;

use super::SessionView;
use super::state::BackendStatus;
use super::submit::shell_command;
use super::view::checkbox_option;

/// What a session asks the user now.
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SessionQuestion {
    /// Names it in [`SessionView::answer_question`].
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) kind: QuestionKind,
    /// When this tab received it.
    pub(crate) arrived: Instant,
}

/// How a question is answered.
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum QuestionKind {
    /// One of these, as [`pi_rpc::UiAnswer::Value`] and word for word.
    Choose(Vec<String>),
    /// Yes or no, as [`pi_rpc::UiAnswer::Confirmed`].
    Confirm { message: String },
    /// A line of text, as [`pi_rpc::UiAnswer::Value`].
    Write { placeholder: Option<String> },
    /// Only its own view takes the answer: a long text to edit, a list with
    /// several choices, or a question for the terminal.
    OpenSession,
}

/// One of a session's subagents.
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SessionSubagent {
    pub(crate) id: String,
    /// The agent it runs (`explore`).
    pub(crate) agent: String,
    /// What it was started for, when that is known.
    pub(crate) label: Option<String>,
    pub(crate) state: SubagentState,
    /// The last step it reported.
    pub(crate) doing: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SubagentState {
    Running,
    /// Queued, or waiting on something.
    Waiting,
    Finished,
    Failed,
    /// Cancelled before it finished.
    Stopped,
}

impl SubagentState {
    fn of(status: &str) -> Self {
        match status {
            "running" => Self::Running,
            "queued" | "waiting" => Self::Waiting,
            "failed" | "error" | "timed_out" | "interrupted" => Self::Failed,
            "cancelled" | "stopped" | "aborted" => Self::Stopped,
            // Any other word is no longer at work (`is_active_status`).
            _ => Self::Finished,
        }
    }
}

impl SessionView {
    /// What the session asks now, or `None` when it waits on no answer.
    pub(crate) fn question(&self) -> Option<SessionQuestion> {
        let Some(dialog) = self.extension.dialogs.front() else {
            let sections = self.desktop.sections();
            let question = sections.pending_question(Instant::now())?;
            return Some(SessionQuestion {
                id: question.opened_at.clone(),
                title: question.question.clone(),
                kind: QuestionKind::OpenSession,
                arrived: sections.question_since()?,
            });
        };
        let (title, kind) = match &dialog.method {
            UiMethod::Select { title, options } => {
                // Each choice of a multi-select asks the same list again.
                let kind = if options.iter().any(|o| checkbox_option(o).is_some()) {
                    QuestionKind::OpenSession
                } else {
                    QuestionKind::Choose(options.clone())
                };
                (title, kind)
            }
            UiMethod::Confirm { title, message } => (
                title,
                QuestionKind::Confirm {
                    message: message.clone(),
                },
            ),
            UiMethod::Input { title, placeholder } => (
                title,
                QuestionKind::Write {
                    placeholder: placeholder.clone(),
                },
            ),
            UiMethod::Editor { title, .. } => (title, QuestionKind::OpenSession),
            // Not dialogs: they never wait in the queue.
            _ => return None,
        };
        Some(SessionQuestion {
            id: dialog.id.clone(),
            title: title.clone(),
            kind,
            arrived: dialog.arrived,
        })
    }

    #[allow(dead_code)]
    pub(crate) fn subagents(&self) -> Vec<SessionSubagent> {
        self.helpers()
            .iter()
            .map(|helper| SessionSubagent {
                id: helper.id().to_string(),
                agent: helper.agent().to_string(),
                label: helper.label().map(str::to_string),
                state: SubagentState::of(helper.status()),
                doing: helper.last_step(),
            })
            .collect()
    }

    /// The last text the assistant wrote, also while it is still writing it.
    /// Reading it looks at one message ([`Self::sync_last_said`] finds it).
    #[allow(dead_code)]
    pub(crate) fn last_said(&self) -> Option<&str> {
        let transcript = self.history.live().unwrap_or(&self.transcript);
        said(transcript.items.get(self.said_at?)?)
    }

    /// Bring [`Self::last_said`] up to date with what changed in the
    /// conversation: `dirty` on screen, or in the live end while older pages
    /// are.
    pub(super) fn sync_last_said(&mut self, dirty: Option<Dirty>) {
        let (transcript, dirty) = match self.history.detached() {
            Some(live) => {
                let dirty = live.take_dirty();
                (&*live, dirty)
            }
            None => (&self.transcript, dirty),
        };
        let Some(dirty) = dirty else {
            return;
        };
        let find = |items: &[Item]| items.iter().rposition(|item| said(item).is_some());
        let from = dirty.from.min(transcript.items.len());
        let (before, changed) = transcript.items.split_at(from);
        self.said_at = match (find(changed), self.said_at) {
            (Some(ix), _) => Some(from + ix),
            (None, Some(ix)) if ix < from => Some(ix),
            // It was one of the changed ones, and says nothing any more.
            (None, Some(_)) => find(before),
            (None, None) => None,
        };
    }

    /// Send `text` as typing it in the composer would (a steer while a turn
    /// runs, a `!command`, a native command), leaving the composer as it is.
    /// A session not up yet starts, or attaches again, and gets it then.
    /// False when the session can't take it: nothing was sent or kept.
    #[allow(dead_code)]
    pub(crate) fn send_message(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let text = text.trim();
        let no_command = |command| shell_command(command).is_none();
        if text.is_empty()
            || text.strip_prefix('!').is_some_and(no_command)
            || self.fork_pending
            || self.edit_waiting()
            // One waits for the start already.
            || self.backend.pending_prompt.is_some()
        {
            return false;
        }
        if self.reconnecting && !self.attach_deferred(cx) {
            return false;
        }
        let waits = self.reconnecting
            || match self.backend.status {
                _ if !self.backend.started => true,
                BackendStatus::Starting => true,
                // Before its first snapshot the tab can't tell whether a turn
                // runs.
                BackendStatus::Ready(_) => {
                    self.awaiting_workspace_snapshot
                        || (self.remote.is_some() && self.remote_shown.is_none())
                }
                BackendStatus::Failed(_)
                | BackendStatus::Exited(_)
                | BackendStatus::FolderMissing => return false,
            };
        if !waits {
            self.run_text(text.to_string(), cx);
            return true;
        }
        self.backend.pending_prompt = Some(text.to_string());
        self.ensure_started(window, cx);
        if matches!(
            self.backend.status,
            BackendStatus::Failed(_) | BackendStatus::FolderMissing
        ) {
            self.backend.pending_prompt = None;
            return false;
        }
        true
    }
}

/// What an assistant message says: its last text that isn't blank.
fn said(item: &Item) -> Option<&str> {
    let Item::Assistant { blocks, .. } = item else {
        return None;
    };
    blocks.iter().rev().find_map(|block| match block {
        Block::Text(text) if !text.trim().is_empty() => Some(text.as_str()),
        _ => None,
    })
}
