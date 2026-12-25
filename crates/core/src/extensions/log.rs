//! The lines an extension's `log(...)` wrote, shown in its details in
//! Configuration: the latest [`LOG_LINES`], each cut to [`LOG_LINE_MAX`]
//! characters, so a log call in a loop costs a fixed amount of memory.

use std::collections::VecDeque;

use super::truncate;

pub const LOG_LINES: usize = 200;
pub const LOG_LINE_MAX: usize = 500;

#[derive(Clone, Debug, Default)]
pub struct LogRing {
    lines: VecDeque<String>,
}

impl LogRing {
    /// Add `line` (cut with `…` past [`LOG_LINE_MAX`]); the oldest goes past
    /// [`LOG_LINES`].
    pub fn push(&mut self, line: &str) {
        if self.lines.len() == LOG_LINES {
            self.lines.pop_front();
        }
        self.lines.push_back(truncate(line, LOG_LINE_MAX));
    }

    /// Oldest first.
    pub fn lines(&self) -> impl Iterator<Item = &str> {
        self.lines.iter().map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_latest_200_lines_of_up_to_500_characters() {
        let mut log = LogRing::default();
        for i in 0..201 {
            log.push(&i.to_string());
        }
        let lines: Vec<_> = log.lines().collect();
        assert_eq!(lines.len(), 200);
        assert_eq!((lines[0], lines[199]), ("1", "200"));

        log.push(&"x".repeat(500));
        log.push(&"y".repeat(501));
        let last: Vec<_> = log.lines().skip(198).collect();
        assert_eq!(last[0], "x".repeat(500));
        assert_eq!(last[1], format!("{}…", "y".repeat(499)));
    }
}
