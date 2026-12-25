//! What the Command center reads of a session and sends to it without opening
//! its tab. The reads take only what the tab already holds: none of them
//! starts, wakes or asks its agent.

use std::collections::HashSet;
use std::time::Instant;

use gentle_core::transcript::{Block, Dirty, Item};
use gpui_kit::*;
use pi_rpc::UiMethod;
use pi_rpc::remote::relay::SessionInfo;

use super::SessionView;
use super::state::BackendStatus;
use super::submit::shell_command;
use super::view::checkbox_option;
use crate::shared::language;

/// The windows that show the Command center now.
#[derive(Default)]
struct Showing(HashSet<WindowId>);

impl Global for Showing {}

/// `window` shows the Command center now, or doesn't.
pub(crate) fn command_center_shows(shows: bool, window: &Window, cx: &mut App) {
    let id = window.window_handle().window_id();
    let showing = cx.default_global::<Showing>();
    if shows {
        showing.0.insert(id);
    } else {
        showing.0.remove(&id);
    }
}

/// What a session asks the user now.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SessionQuestion {
    /// Names it in [`SessionView::answer_question`].
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) kind: QuestionKind,
    /// When this tab received it, in Unix milliseconds.
    pub(crate) asked_at: u64,
    /// When it was asked, when that is known: not of one that already waited
    /// when the tab got to its session.
    pub(crate) since: Option<u64>,
}

/// How a question is answered.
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
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SessionSubagent {
    pub(crate) id: String,
    /// The agent it runs (`explore`).
    pub(crate) agent: String,
    /// What it was started for, when that is known.
    pub(crate) label: Option<String>,
    pub(crate) state: SubagentState,
    /// The last step it reported, unless it only repeats its state.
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

/// When a session that took a message sends it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Taken {
    Now,
    /// Once its agent is up, or its machine sent its conversation.
    OnceUp,
}

/// Why a session didn't take a message: nothing was sent or kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NotTaken {
    /// It says nothing: blank, or a `!` with no command.
    Empty,
    /// It opens another conversation, or a queued message is being edited.
    Busy,
    /// An earlier one still waits for its agent.
    OneWaits,
    /// Its machine is out of reach.
    Away,
    /// Its agent stopped or couldn't start.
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
                asked_at: sections.question_since()?,
                since: gentle_core::sessions::parse_iso_ms(&question.opened_at)
                    .and_then(|opened| opened.try_into().ok()),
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
            asked_at: dialog.asked_at,
            since: dialog.known.then_some(dialog.asked_at),
        })
    }

    /// Whether the Command center shows in its window, and so what the session
    /// asks, its tasks and how it ended: no toast repeats it.
    pub(super) fn told_by_command_center(&self, cx: &App) -> bool {
        let window = self.window_handle.window_id();
        cx.try_global::<Showing>()
            .is_some_and(|showing| showing.0.contains(&window))
    }

    /// The conversation its backend shows, by an id of this tab that is never
    /// reused. One being opened isn't it yet ([`Self::conversation`]).
    pub(crate) fn conversation_shown(&self) -> u64 {
        self.identity.shown()
    }

    /// Whether its agent stopped or couldn't start: it asks nothing more.
    pub(crate) fn stopped(&self) -> bool {
        matches!(
            self.backend.status,
            BackendStatus::Failed(_) | BackendStatus::Exited(_) | BackendStatus::FolderMissing
        )
    }

    /// Whether a message it took waits for its agent to be up.
    pub(crate) fn message_waits(&self) -> bool {
        self.holds_message() && !self.stopped()
    }

    /// Whether it has a message its agent didn't get, up or not.
    pub(crate) fn holds_message(&self) -> bool {
        self.backend.pending_prompt.is_some()
    }

    /// Take back the message that waits for its agent: it gets it no more.
    pub(crate) fn take_waiting_message(&mut self) -> Option<String> {
        self.backend.pending_prompt.take()
    }

    /// The error its last turn ended in. None while another one runs or was
    /// asked for, and none for a turn the user stopped.
    pub(super) fn turn_error(&self) -> Option<&str> {
        let transcript = self.history.live().unwrap_or(&self.transcript);
        if transcript.running {
            return None;
        }
        let mut items = transcript.items.iter().rev();
        items.find_map(|item| match item {
            // How the transcript keeps a message the user cut short.
            Item::Assistant { error, .. } => {
                Some(error.as_deref().filter(|error| *error != "Aborted"))
            }
            Item::User { .. } => Some(None),
            _ => None,
        })?
    }

    /// What its tab calls starting its agent again, when it offers that.
    pub(crate) fn restart_label(&self) -> Option<&'static str> {
        match self.backend.status {
            BackendStatus::Exited(_) => Some("session.view.restart"),
            BackendStatus::Failed(_) | BackendStatus::FolderMissing => {
                Some("session.view.try_again")
            }
            BackendStatus::Starting | BackendStatus::Ready(_) => None,
        }
    }

    /// Start its agent again, as its tab's button does.
    pub(crate) fn start_again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.backend.status, BackendStatus::FolderMissing) {
            self.retry_start(window, cx);
        } else {
            self.restart_stopped(window, cx);
        }
    }

    pub(crate) fn subagents(&self) -> Vec<SessionSubagent> {
        self.helpers()
            .iter()
            .map(|helper| SessionSubagent {
                id: helper.id().to_string(),
                agent: helper.agent().to_string(),
                label: helper.label().map(str::to_string),
                state: SubagentState::of(helper.status()),
                doing: helper
                    .last_step()
                    .filter(|step| *step != helper.status().replace('_', " ")),
            })
            .collect()
    }

    /// The last text the assistant wrote, also while it is still writing it.
    /// Reading it looks at one message ([`Self::sync_last_said`] finds it).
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
    /// An error says why it can't take it: nothing was sent or kept.
    pub(crate) fn send_message(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Taken, NotTaken> {
        let text = text.trim();
        let no_command = |command| shell_command(command).is_none();
        if text.is_empty() || text.strip_prefix('!').is_some_and(no_command) {
            return Err(NotTaken::Empty);
        }
        let switching = self.conversation() != self.conversation_shown();
        if switching || self.fork_pending || self.edit_waiting() {
            return Err(NotTaken::Busy);
        }
        if self.backend.pending_prompt.is_some() {
            return Err(NotTaken::OneWaits);
        }
        if self.reconnecting && !self.attach_deferred(cx) {
            return Err(NotTaken::Away);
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
                | BackendStatus::FolderMissing => return Err(NotTaken::Stopped),
            };
        if !waits {
            self.run_text(text.to_string(), cx);
            return Ok(Taken::Now);
        }
        self.backend.pending_prompt = Some(text.to_string());
        self.ensure_started(window, cx);
        if matches!(
            self.backend.status,
            BackendStatus::Failed(_) | BackendStatus::FolderMissing
        ) {
            self.backend.pending_prompt = None;
            return Err(NotTaken::Stopped);
        }
        Ok(Taken::OnceUp)
    }
}

/// Why the session its server lists as failed did.
pub(crate) fn listed_failure(info: &SessionInfo, cx: &App) -> String {
    let stopped = || language::text(cx, "session.view.stopped");
    info.error.clone().unwrap_or_else(stopped)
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
