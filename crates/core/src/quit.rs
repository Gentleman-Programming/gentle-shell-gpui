//! Quitting while work is running: what would stop, and how the question
//! before quitting says it. Quitting stops every agent tab's backend that
//! runs in the app with its subagents and background jobs (SIGTERM, then
//! its process group; on Windows its process tree and the job object) and
//! closes every terminal's shell with what runs in it. An agent that runs
//! in this machine's server keeps running: the question says so.

/// What quitting now would interrupt or lose, across every workspace.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Running {
    /// Agents in the middle of a turn (a `!command` included).
    pub agents_working: usize,
    /// Agents waiting for an answer to one of their questions.
    pub agents_waiting: usize,
    /// Subagents still running.
    pub subagents: usize,
    /// Background jobs still running.
    pub jobs: usize,
    /// Terminals with a command running at their prompt.
    pub terminals: usize,
    /// Files with edits not saved.
    pub unsaved: usize,
    /// Agents at work or waiting in this machine's server: they go on.
    pub continuing: usize,
}

impl Running {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Whether quitting stops or loses anything (not only agents that go
    /// on in the server).
    pub fn interrupts(&self) -> bool {
        Self {
            continuing: 0,
            ..*self
        } != Self::default()
    }

    /// The question's text; none when quitting interrupts nothing and no
    /// agent goes on working.
    pub fn warning(&self) -> Option<String> {
        if self.is_empty() {
            return None;
        }
        let stops: Vec<String> = [
            (self.agents_working, "agent at work", "agents at work"),
            (
                self.agents_waiting,
                "agent waiting for your answer",
                "agents waiting for your answer",
            ),
            (self.subagents, "subagent", "subagents"),
            (self.jobs, "background job", "background jobs"),
            (
                self.terminals,
                "command running in a terminal",
                "commands running in terminals",
            ),
        ]
        .into_iter()
        .filter(|(n, ..)| *n > 0)
        .map(|(n, one, many)| format!("{n} {}", if n == 1 { one } else { many }))
        .collect();
        let mut sentences = Vec::new();
        if !stops.is_empty() {
            sentences.push(format!("Quitting stops {}.", join(&stops)));
        }
        if self.unsaved > 0 {
            let files = if self.unsaved == 1 { "file" } else { "files" };
            sentences.push(format!(
                "Unsaved edits in {} {files} are lost.",
                self.unsaved
            ));
        }
        if self.agents_working + self.agents_waiting + self.subagents + self.jobs > 0 {
            sentences.push("Conversations stay on disk.".to_string());
        }
        if self.continuing > 0 {
            // Closing a tab ends its agent: its server keeps it a few
            // minutes first, so reopening the tab brings it back.
            sentences.push(if self.continuing == 1 {
                "1 agent keeps working on this computer after you quit. To stop it, close its \
                 tab."
                    .to_string()
            } else {
                format!(
                    "{} agents keep working on this computer after you quit. To stop them, \
                     close their tabs.",
                    self.continuing
                )
            });
        }
        Some(sentences.join(" "))
    }
}

/// "a", "a and b", "a, b and c".
fn join(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_running_asks_nothing() {
        assert_eq!(Running::default().warning(), None);
    }

    #[test]
    fn the_warning_names_everything_that_stops() {
        let running = Running {
            agents_working: 2,
            agents_waiting: 1,
            subagents: 3,
            jobs: 1,
            terminals: 1,
            unsaved: 0,
            continuing: 0,
        };
        assert_eq!(
            running.warning().as_deref(),
            Some(
                "Quitting stops 2 agents at work, 1 agent waiting for your answer, 3 subagents, \
                 1 background job and 1 command running in a terminal. Conversations stay on disk."
            )
        );
    }

    #[test]
    fn terminals_and_unsaved_files_alone_say_nothing_of_conversations() {
        let running = Running {
            terminals: 2,
            unsaved: 1,
            ..Running::default()
        };
        assert_eq!(
            running.warning().as_deref(),
            Some(
                "Quitting stops 2 commands running in terminals. Unsaved edits in 1 file are lost."
            )
        );
        let unsaved = Running {
            unsaved: 3,
            ..Running::default()
        };
        assert_eq!(
            unsaved.warning().as_deref(),
            Some("Unsaved edits in 3 files are lost.")
        );
    }

    #[test]
    fn agents_in_the_server_are_said_to_go_on_and_interrupt_nothing() {
        let going_on = Running {
            continuing: 2,
            ..Running::default()
        };
        assert!(!going_on.interrupts());
        assert_eq!(
            going_on.warning().as_deref(),
            Some(
                "2 agents keep working on this computer after you quit. To stop them, close \
                 their tabs."
            )
        );
        let both = Running {
            terminals: 1,
            continuing: 1,
            ..Running::default()
        };
        assert!(both.interrupts());
        assert_eq!(
            both.warning().as_deref(),
            Some(
                "Quitting stops 1 command running in a terminal. 1 agent keeps working on \
                 this computer after you quit. To stop it, close its tab."
            )
        );
    }
}
