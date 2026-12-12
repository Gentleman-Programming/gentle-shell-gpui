//! A name the person gives a conversation (the tab menu's Rename, `/name`):
//! the tab shows it at once, before its agent has taken it, and keeps it
//! while the agent isn't up yet to take it. Until the agent answers, what
//! the agent says of its old name (a state read, an event) doesn't take it
//! back; a refusal does.

/// The name chosen for a conversation and not yet answered by its agent.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PendingName {
    name: Option<String>,
    /// Sent, and its answer still on its way.
    sent: bool,
}

impl PendingName {
    /// The person chose `name`: trimmed, an empty one is no name and
    /// changes nothing. A later choice replaces one still waiting.
    pub fn choose(&mut self, name: &str) -> bool {
        let name = name.trim();
        if name.is_empty() {
            return false;
        }
        self.name = Some(name.to_string());
        self.sent = false;
        true
    }

    /// The name the tab shows over the agent's own, until the agent answers.
    pub fn shown(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// The name to send now: one waiting and not on its way already.
    pub fn take_to_send(&mut self) -> Option<String> {
        if self.sent {
            return None;
        }
        let name = self.name.clone()?;
        self.sent = true;
        Some(name)
    }

    /// The agent answered the request that sent `name`, taking it or not:
    /// it no longer waits, unless another name was chosen meanwhile.
    pub fn answered(&mut self, name: &str) {
        if self.name.as_deref() == Some(name) {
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

    #[test]
    fn a_chosen_name_shows_at_once_and_is_sent_once() {
        let mut pending = PendingName::default();
        assert!(pending.choose("  Plan del sprint "));
        assert_eq!(pending.shown(), Some("Plan del sprint"));
        assert_eq!(pending.take_to_send().as_deref(), Some("Plan del sprint"));
        assert_eq!(pending.take_to_send(), None, "already on its way");
        assert_eq!(pending.shown(), Some("Plan del sprint"));
        pending.answered("Plan del sprint");
        assert_eq!(pending.shown(), None);
        assert_eq!(pending.take_to_send(), None);
    }

    #[test]
    fn an_empty_name_changes_nothing() {
        let mut pending = PendingName::default();
        assert!(!pending.choose("   "));
        assert_eq!(pending, PendingName::default());
        pending.choose("Plan");
        assert!(!pending.choose(""));
        assert_eq!(pending.shown(), Some("Plan"));
    }

    #[test]
    fn a_later_name_outlives_the_answer_to_an_earlier_one() {
        let mut pending = PendingName::default();
        pending.choose("First");
        assert_eq!(pending.take_to_send().as_deref(), Some("First"));
        pending.choose("Second");
        pending.answered("First");
        assert_eq!(pending.shown(), Some("Second"));
        assert_eq!(pending.take_to_send().as_deref(), Some("Second"));
    }

    #[test]
    fn a_name_sent_to_a_backend_that_went_away_is_sent_again() {
        let mut pending = PendingName::default();
        pending.choose("Plan");
        pending.take_to_send();
        pending.resend();
        assert_eq!(pending.take_to_send().as_deref(), Some("Plan"));
    }
}
