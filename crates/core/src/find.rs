//! Find in view: case-insensitive literal matches of a query in a text and
//! the position of the current match among them.

use std::ops::Range;

/// The byte ranges in `text` where `query` appears, ignoring case, in order
/// and without overlap. An empty query matches nothing.
pub fn matches(text: &str, query: &str) -> Vec<Range<usize>> {
    Matcher::new(query).matches(text)
}

/// A query compiled once, to find it in many texts (every line of a diff,
/// every block of a conversation) without compiling it again for each.
pub struct Matcher(Option<regex::Regex>);

impl Matcher {
    pub fn new(query: &str) -> Self {
        Self((!query.is_empty()).then(|| {
            regex::RegexBuilder::new(&regex::escape(query))
                .case_insensitive(true)
                .build()
                .expect("an escaped query is a valid pattern")
        }))
    }

    /// As [`matches`], for this matcher's query.
    pub fn matches(&self, text: &str) -> Vec<Range<usize>> {
        self.0.as_ref().map_or_else(Vec::new, |pattern| {
            pattern.find_iter(text).map(|found| found.range()).collect()
        })
    }
}

/// The current match among `count`: none until there are matches; moving
/// wraps around both ends.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cursor {
    pub current: usize,
    pub count: usize,
}

impl Cursor {
    /// A cursor over `count` matches on the first one.
    pub fn new(count: usize) -> Self {
        Self { current: 0, count }
    }

    /// The next match, back to the first after the last.
    pub fn next(self) -> Self {
        match self.count {
            0 => self,
            count => Self {
                current: (self.current + 1) % count,
                count,
            },
        }
    }

    /// The previous match, to the last before the first.
    pub fn previous(self) -> Self {
        match self.count {
            0 => self,
            count => Self {
                current: (self.current + count - 1) % count,
                count,
            },
        }
    }

    /// The current match, when there is one.
    pub fn index(self) -> Option<usize> {
        (self.current < self.count).then_some(self.current)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_ignore_case_and_return_byte_ranges_in_the_text() {
        assert_eq!(matches("Foo foo FOO", "foo"), vec![0..3, 4..7, 8..11]);
        assert_eq!(matches("ÁRBOL árbol", "árbol"), vec![0..6, 7..13]);
    }

    #[test]
    fn matches_treat_the_query_as_literal_text() {
        assert_eq!(matches("a.b axb", "a.b"), vec![0..3]);
        assert_eq!(matches("(x) [y]", "[y]"), vec![4..7]);
    }

    #[test]
    fn an_empty_query_or_no_occurrence_matches_nothing() {
        assert!(matches("anything", "").is_empty());
        assert!(matches("anything", "zzz").is_empty());
    }

    #[test]
    fn matches_do_not_overlap() {
        assert_eq!(matches("aaaa", "aa"), vec![0..2, 2..4]);
    }

    #[test]
    fn the_cursor_starts_on_the_first_match_and_wraps_both_ways() {
        let cursor = Cursor::new(3);
        assert_eq!(cursor.index(), Some(0));
        assert_eq!(cursor.next().index(), Some(1));
        assert_eq!(cursor.next().next().next().index(), Some(0));
        assert_eq!(cursor.previous().index(), Some(2));
    }

    #[test]
    fn a_cursor_without_matches_has_no_current_one() {
        let cursor = Cursor::new(0);
        assert_eq!(cursor.index(), None);
        assert_eq!(cursor.next().index(), None);
        assert_eq!(cursor.previous().index(), None);
    }
}
