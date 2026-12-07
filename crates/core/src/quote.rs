//! Quoting a selection into a message: the conversation's Reply pill puts
//! the selected text in the composer as a Markdown quote ([`quote`]), on a
//! line of its own ([`insertion`]).

/// `text` as a Markdown quote: each line behind `> ` (a blank one as `>`),
/// then a blank line, so what follows starts a fresh paragraph below it.
/// Line ends may be `\n` or `\r\n`; blank lines around the selection and
/// spaces at the end of a line are left out (a line's indent stays).
/// Nothing to quote gives nothing.
pub fn quote(text: &str) -> String {
    let lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    let Some(first) = lines.iter().position(|line| !line.is_empty()) else {
        return String::new();
    };
    let last = lines
        .iter()
        .rposition(|line| !line.is_empty())
        .unwrap_or(first);
    let mut quoted = String::new();
    for line in &lines[first..=last] {
        if line.is_empty() {
            quoted.push_str(">\n");
        } else {
            quoted.push_str("> ");
            quoted.push_str(line);
            quoted.push('\n');
        }
    }
    quoted.push('\n');
    quoted
}

/// What to insert at the composer's caret, `before` being the text ahead of
/// it: the [`quote`] of `text`, on a new line when the caret isn't at the
/// start of one.
pub fn insertion(before: &str, text: &str) -> String {
    let quoted = quote(text);
    if quoted.is_empty() || before.is_empty() || before.ends_with('\n') {
        quoted
    } else {
        format!("\n{quoted}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_line_is_quoted_with_a_blank_line_after() {
        assert_eq!(quote("fix the parser"), "> fix the parser\n\n");
    }

    #[test]
    fn every_line_is_quoted() {
        assert_eq!(quote("first\nsecond"), "> first\n> second\n\n");
    }

    #[test]
    fn blank_lines_inside_keep_the_quote_going() {
        assert_eq!(quote("one\n\n  \ntwo"), "> one\n>\n>\n> two\n\n");
    }

    #[test]
    fn surrounding_blank_lines_and_spaces_are_left_out() {
        assert_eq!(quote("\n\n  hello  \n\n"), ">   hello\n\n");
        assert_eq!(quote("a selection\n"), "> a selection\n\n");
    }

    #[test]
    fn crlf_line_ends_are_quoted_like_lf() {
        assert_eq!(quote("first\r\nsecond\r\n"), "> first\n> second\n\n");
    }

    #[test]
    fn nothing_to_quote_gives_nothing() {
        assert_eq!(quote(""), "");
        assert_eq!(quote(" \n\r\n "), "");
        assert_eq!(insertion("hello", "  \n"), "");
    }

    #[test]
    fn insertion_starts_a_line_of_its_own() {
        assert_eq!(insertion("", "x"), "> x\n\n");
        assert_eq!(insertion("see:\n", "x"), "> x\n\n");
        assert_eq!(insertion("see:", "x"), "\n> x\n\n");
    }
}
