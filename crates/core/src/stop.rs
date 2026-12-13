//! A stop in flight: the two commands it sends to the agent and what came
//! back. Pure: the app sends the commands and applies the outcome.
//!
//! A stop sends `clear_queue` and `abort` at once, in that order, and never
//! waits for the queue's answer before sending the abort: chained behind it,
//! the abort never reached an agent busy inside a tool call, and the turn ran
//! on. The two answers may come in any order, and the stop is over when both
//! are in.

/// What the messages the agent had queued do once the stop is over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Queued {
    /// The agent had nothing queued.
    None,
    /// The messages wait in the composer, unsent, ahead of the draft.
    Composer,
    /// The messages go out as a new prompt of the user's, never as a steer.
    Prompt,
}

/// What a finished stop does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    /// Where the messages the agent had queued go.
    pub queued: Queued,
    /// Whether the agent took the abort.
    pub taken: bool,
}

/// A stop in flight.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stop {
    /// Whether the messages go back as a new prompt (the second Esc) or
    /// wait in the composer, unsent (the Stop button, ⌘.).
    send_queued: bool,
    /// The messages the agent had queued, once it answered `clear_queue`.
    queued: Option<String>,
    /// Whether the agent took the abort, once it answered.
    aborted: Option<bool>,
}

impl Stop {
    /// A stop that asks for `send_queued` (the messages go out as a new
    /// prompt once the agent stopped) or not (they wait in the composer).
    pub fn new(send_queued: bool) -> Self {
        Self {
            send_queued,
            queued: None,
            aborted: None,
        }
    }

    /// The agent answered `clear_queue` with the messages it had queued.
    pub fn queued(&mut self, queued: String) {
        self.queued = Some(queued);
    }

    /// The agent answered `abort`: `taken` is whether it took it.
    pub fn aborted(&mut self, taken: bool) {
        self.aborted = Some(taken);
    }

    /// Whether the abort was refused, so the turn may still run: the line
    /// that says "stopping…" must not wait for a turn that never ends.
    pub fn refused(&self) -> bool {
        self.aborted == Some(false)
    }

    /// What the stop does, once both answers are in. `None` while one of
    /// them is still missing: the abort alone does not tell whether the
    /// agent had messages queued, and taking that for "none" would drop
    /// them.
    pub fn outcome(&self) -> Option<Outcome> {
        let aborted = self.aborted?;
        let queued = self.queued.as_deref()?;
        let queued = if queued.trim().is_empty() {
            Queued::None
        } else if aborted && self.send_queued {
            Queued::Prompt
        } else {
            Queued::Composer
        };
        Some(Outcome {
            queued,
            taken: aborted,
        })
    }

    /// The messages the agent had queued, once it answered.
    pub fn queued_text(&self) -> Option<&str> {
        self.queued.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_decided_until_both_answers_are_in() {
        let mut stop = Stop::new(false);
        assert_eq!(stop.outcome(), None);
        stop.queued(String::new());
        assert_eq!(stop.outcome(), None, "the abort is still missing");
        stop.aborted(true);
        assert_eq!(
            stop.outcome(),
            Some(Outcome {
                queued: Queued::None,
                taken: true
            })
        );
    }

    #[test]
    fn the_answers_may_come_in_any_order() {
        let mut stop = Stop::new(false);
        stop.aborted(true);
        assert_eq!(stop.outcome(), None);
        stop.queued("change course".into());
        assert_eq!(
            stop.outcome(),
            Some(Outcome {
                queued: Queued::Composer,
                taken: true
            })
        );
    }

    #[test]
    fn the_queued_messages_wait_in_the_composer_unless_asked_for() {
        let mut stop = Stop::new(false);
        stop.queued("change course".into());
        stop.aborted(true);
        assert_eq!(stop.outcome().unwrap().queued, Queued::Composer);
    }

    #[test]
    fn they_go_out_as_a_new_prompt_when_asked_for_and_the_abort_took() {
        let mut stop = Stop::new(true);
        stop.queued("change course".into());
        stop.aborted(true);
        assert_eq!(stop.outcome().unwrap().queued, Queued::Prompt);
    }

    #[test]
    fn a_refused_abort_keeps_them_in_the_composer() {
        let mut stop = Stop::new(true);
        stop.queued("change course".into());
        stop.aborted(false);
        assert_eq!(stop.outcome().unwrap().queued, Queued::Composer);
        assert!(stop.refused(), "and the turn may still run");
    }

    #[test]
    fn nothing_queued_leaves_the_composer_alone() {
        let mut stop = Stop::new(true);
        stop.queued(String::new());
        stop.aborted(true);
        assert_eq!(stop.outcome().unwrap().queued, Queued::None);
        assert!(!stop.refused());
    }

    #[test]
    fn an_abort_that_took_is_not_a_refusal() {
        let mut stop = Stop::new(false);
        assert!(!stop.refused(), "nothing answered yet");
        stop.aborted(true);
        assert!(!stop.refused());
    }

    #[test]
    fn the_queued_text_is_readable_once_it_arrives() {
        let mut stop = Stop::new(false);
        assert_eq!(stop.queued_text(), None);
        stop.queued("change course".into());
        assert_eq!(stop.queued_text(), Some("change course"));
    }
}
