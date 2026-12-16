//! The one status slot a tab shows for its agent: which state owns it
//! (needs you > running > finished unseen), and when a run that ended while
//! nobody was looking stays marked until its pane is seen.

/// The states that can own a tab's status slot, in priority order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabStatus {
    /// A dialog only the user can answer.
    NeedsYou,
    /// A run in progress.
    Running,
    /// A run ended while the pane was not on screen, and hasn't been seen.
    DoneUnseen,
}

/// Which state owns the slot: needs you > running > finished unseen.
/// `None` for an idle tab whose last run was seen.
pub fn tab_status(needs_you: bool, running: bool, done_unseen: bool) -> Option<TabStatus> {
    if needs_you {
        Some(TabStatus::NeedsYou)
    } else if running {
        Some(TabStatus::Running)
    } else if done_unseen {
        Some(TabStatus::DoneUnseen)
    } else {
        None
    }
}

/// The "finished, unseen" flag after re-reading an agent's state: a run
/// that just ended marks it, and it stays until the window sees the pane
/// (which clears it directly). A new run keeps the flag; the spinner
/// outranks it meanwhile, and a question outranks both.
pub fn finished_unseen(was_running: bool, running: bool, unseen: bool) -> bool {
    unseen || (was_running && !running)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_slot_follows_needs_you_running_done_priority() {
        // Every combination of the three states, in the issue's priority.
        assert_eq!(tab_status(false, false, false), None);
        assert_eq!(tab_status(false, false, true), Some(TabStatus::DoneUnseen));
        assert_eq!(tab_status(false, true, false), Some(TabStatus::Running));
        assert_eq!(tab_status(false, true, true), Some(TabStatus::Running));
        assert_eq!(tab_status(true, false, false), Some(TabStatus::NeedsYou));
        assert_eq!(tab_status(true, false, true), Some(TabStatus::NeedsYou));
        assert_eq!(tab_status(true, true, false), Some(TabStatus::NeedsYou));
        assert_eq!(tab_status(true, true, true), Some(TabStatus::NeedsYou));
    }

    #[test]
    fn a_run_that_ends_marks_the_tab_and_the_mark_stays() {
        // The falling edge of a run marks it finished unseen.
        assert!(finished_unseen(true, false, false));
        // Still idle, still unseen: the mark stays.
        assert!(finished_unseen(false, false, true));
        // A new run keeps the mark (the spinner outranks it meanwhile).
        assert!(finished_unseen(false, true, true));
        assert!(finished_unseen(true, true, true));
    }

    #[test]
    fn nothing_else_marks_the_tab() {
        // Idle all along: nothing finished.
        assert!(!finished_unseen(false, false, false));
        // A run in progress, or just started: not finished.
        assert!(!finished_unseen(false, true, false));
        assert!(!finished_unseen(true, true, false));
    }
}
