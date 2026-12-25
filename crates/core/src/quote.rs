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
///
/// A `text` that starts with a skill's `/skill:name` keeps it first: Pi
/// expands the skill only when the prompt starts with it, and reads its name
/// up to the first space. So the reference, a space and a blank line go
/// ahead of the quotes, and the rest of the text follows them.
pub fn message(quotes: &[String], text: &str) -> String {
    let quoted: String = quotes.iter().map(|text| quote(text)).collect();
    match skill_reference(text).filter(|_| !quoted.is_empty()) {
        Some((reference, rest)) => format!("{reference} \n\n{}", join(quoted, rest)),
        None => join(quoted, text),
    }
}

/// `text` split into the `/skill:name` it starts with and what follows it
/// (without the whitespace between them), if it starts with one.
fn skill_reference(text: &str) -> Option<(&str, &str)> {
    let end = text.find(char::is_whitespace).unwrap_or(text.len());
    let reference = &text[..end];
    (reference.len() > "/skill:".len() && reference.starts_with("/skill:"))
        .then(|| (reference, text[end..].trim_start()))
}

/// The quoted block, then `text`; with no text, the block without the blank
/// line it ends with.
fn join(mut message: String, text: &str) -> String {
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

    #[test]
    fn a_skill_reference_stays_ahead_of_the_quotes() {
        // Pi expands `/skill:name` only at the start, up to the first space.
        assert_eq!(
            message(&["fix the parser".into()], "/skill:docs look"),
            "/skill:docs \n\n> fix the parser\n\nlook"
        );
        assert_eq!(
            message(&["a".into(), "b".into()], "/skill:docs\nlook\nagain"),
            "/skill:docs \n\n> a\n\n> b\n\nlook\nagain"
        );
        assert_eq!(message(&["x".into()], "/skill:docs"), "/skill:docs \n\n> x");
    }

    #[test]
    fn a_skill_reference_without_quotes_is_unchanged() {
        assert_eq!(message(&[], "/skill:docs look"), "/skill:docs look");
        assert_eq!(message(&[" \n".into()], "/skill:docs"), "/skill:docs");
    }

    #[test]
    fn a_skill_reference_later_in_the_text_is_not_moved() {
        assert_eq!(
            message(&["x".into()], "see /skill:docs"),
            "> x\n\nsee /skill:docs"
        );
        assert_eq!(message(&["x".into()], "/skill: hi"), "> x\n\n/skill: hi");
    }
}
