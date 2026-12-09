//! Quoting a selection into a message: the conversation's Reply pill puts
//! the selected text beside the composer as a quote card, and the prompt
//! carries each card as a Markdown quote ([`quote`]) ahead of the typed text
//! ([`message`]).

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

/// The message a prompt sends: each of `quotes` as a [`quote`], in order
/// (a blank line after each), then `text`. A quote with nothing in it adds
/// nothing; with no text the last quote ends the message, without the blank
/// line after it.
pub fn message(quotes: &[String], text: &str) -> String {
    let mut message: String = quotes.iter().map(|text| quote(text)).collect();
    if text.is_empty() {
        message.truncate(message.trim_end().len());
    } else {
        message.push_str(text);
    }
    message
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
    }

    #[test]
    fn one_quote_goes_before_the_text() {
        assert_eq!(
            message(&["fix the parser".into()], "why?"),
            "> fix the parser\n\nwhy?"
        );
    }

    #[test]
    fn several_quotes_go_in_order_each_with_a_blank_line() {
        assert_eq!(
            message(&["first".into(), "second".into()], "both?"),
            "> first\n\n> second\n\nboth?"
        );
    }

    #[test]
    fn a_multi_line_quote_quotes_every_line() {
        assert_eq!(
            message(&["one\r\n\ntwo\n".into()], "ok"),
            "> one\n>\n> two\n\nok"
        );
    }

    #[test]
    fn without_text_the_quotes_end_the_message() {
        assert_eq!(message(&["x".into(), "y".into()], ""), "> x\n\n> y");
        assert_eq!(message(&[], "plain"), "plain");
        assert_eq!(message(&[], ""), "");
        // A quote with nothing in it adds nothing.
        assert_eq!(message(&[" \n".into()], "hi"), "hi");
    }
}
