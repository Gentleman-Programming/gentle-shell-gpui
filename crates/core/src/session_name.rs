//! A name the person gives a conversation (the tab menu's Rename, `/name`):
//! the tab shows it at once, before its agent has taken it, and keeps it
//! while the agent isn't up yet to take it. Until the agent answers, what
//! the agent says of its old name (a state read, an event) doesn't take it
//! back; a refusal does.
//!
//! The name belongs to the conversation it was given in, counted as the tab
//! counts them: once the tab shows another one on the same backend, the name
//! is neither shown nor sent there. Restarting the same conversation keeps
//! its count, so the name still waits for it.

/// The name chosen for a conversation and not yet answered by its agent.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PendingName {
    name: Option<String>,
    /// The conversation it names.
    conversation: u64,
    /// Sent, and its answer still on its way.
    sent: bool,
}

impl PendingName {
    /// The person chose `name` for `conversation`: trimmed, an empty one is
    /// no name and changes nothing. A later choice replaces one still
    /// waiting, whichever conversation that one named.
    pub fn choose(&mut self, conversation: u64, name: &str) -> bool {
        let name = name.trim();
        if name.is_empty() {
            return false;
        }
        *self = Self {
            name: Some(name.to_string()),
            conversation,
            sent: false,
        };
        true
    }

    /// The name `conversation` shows over the agent's own, until the agent
    /// answers.
    pub fn shown(&self, conversation: u64) -> Option<&str> {
        self.name
            .as_deref()
            .filter(|_| self.conversation == conversation)
    }

    /// The name to send now to the agent showing `conversation`: one waiting
    /// for it and not on its way already.
    pub fn take_to_send(&mut self, conversation: u64) -> Option<String> {
        if self.sent {
            return None;
        }
        let name = self.shown(conversation)?.to_string();
        self.sent = true;
        Some(name)
    }

    /// The agent answered the request that sent `name` for `conversation`,
    /// taking it or not: it no longer waits, unless another name was chosen
    /// meanwhile.
    pub fn answered(&mut self, conversation: u64, name: &str) {
        if self.shown(conversation) == Some(name) {
            *self = Self::default();
        }
    }

    /// The backend it was sent to went away before answering (a restart):
    /// the name waits to be sent to the next one.
    pub fn resend(&mut self) {
        self.sent = false;
    }
}

#[cfg(test)]
mod tests {
    use super::PendingName;

    /// The conversation the tab shows in these tests.
    const A: u64 = 3;
    /// Another one on the same backend.
    const B: u64 = 4;

    #[test]
    fn a_chosen_name_shows_at_once_and_is_sent_once() {
        let mut pending = PendingName::default();
        assert!(pending.choose(A, "  Plan del sprint "));
        assert_eq!(pending.shown(A), Some("Plan del sprint"));
        assert_eq!(pending.take_to_send(A).as_deref(), Some("Plan del sprint"));
        assert_eq!(pending.take_to_send(A), None, "already on its way");
        assert_eq!(pending.shown(A), Some("Plan del sprint"));
        pending.answered(A, "Plan del sprint");
        assert_eq!(pending.shown(A), None);
        assert_eq!(pending.take_to_send(A), None);
    }

    #[test]
    fn an_empty_name_changes_nothing() {
        let mut pending = PendingName::default();
        assert!(!pending.choose(A, "   "));
        assert_eq!(pending, PendingName::default());
        pending.choose(A, "Plan");
        assert!(!pending.choose(A, ""));
        assert_eq!(pending.shown(A), Some("Plan"));
    }

    #[test]
    fn a_later_name_outlives_the_answer_to_an_earlier_one() {
        let mut pending = PendingName::default();
        pending.choose(A, "First");
        assert_eq!(pending.take_to_send(A).as_deref(), Some("First"));
        pending.choose(A, "Second");
        pending.answered(A, "First");
        assert_eq!(pending.shown(A), Some("Second"));
        assert_eq!(pending.take_to_send(A).as_deref(), Some("Second"));
    }

    #[test]
    fn a_name_sent_to_a_backend_that_went_away_is_sent_again() {
        let mut pending = PendingName::default();
        pending.choose(A, "Plan");
        pending.take_to_send(A);
        pending.resend();
        assert_eq!(pending.take_to_send(A).as_deref(), Some("Plan"));
    }

    #[test]
    fn a_name_is_neither_shown_nor_sent_in_another_conversation() {
        let mut pending = PendingName::default();
        pending.choose(A, "Plan A");
        assert_eq!(pending.shown(B), None);
        assert_eq!(pending.take_to_send(B), None);
        // Still A's, should the tab go back to it.
        assert_eq!(pending.take_to_send(A).as_deref(), Some("Plan A"));
    }

    #[test]
    fn an_answer_for_another_conversation_leaves_the_name_waiting() {
        let mut pending = PendingName::default();
        pending.choose(A, "Plan");
        pending.take_to_send(A);
        pending.answered(B, "Plan");
        assert_eq!(pending.shown(A), Some("Plan"));
        pending.answered(A, "Plan");
        assert_eq!(pending.shown(A), None);
    }
}
