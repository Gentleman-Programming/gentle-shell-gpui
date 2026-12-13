//! Modifier-click links in terminal output.
//!
//! The rule favors opening nothing over guessing: an OSC 8 hyperlink opens
//! its explicit destination, and plain text opens only a whole
//! whitespace-delimited token that is unmistakably a single HTTP(S) URL.

use super::Listener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::{Term, cell::Flags};

/// An absolute HTTP(S) URL with a well-formed authority. A host outside
/// ASCII never opens: the authority parser rejects it. Its punycode form,
/// an `xn--` host, is plain ASCII and opens.
fn valid_http(uri: &str) -> bool {
    let scheme = uri
        .get(..8)
        .is_some_and(|s| s.eq_ignore_ascii_case("https://"))
        || uri
            .get(..7)
            .is_some_and(|s| s.eq_ignore_ascii_case("http://"));
    if !scheme
        || uri
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '\\' | '"' | '<' | '>'))
    {
        return false;
    }
    let authority = authority(uri);
    let Ok(parsed) = authority.parse::<ureq::http::uri::Authority>() else {
        return false;
    };
    let host = parsed.host();
    if host.is_empty() {
        return false;
    }
    if host.starts_with('[')
        && host
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .and_then(|s| s.parse::<std::net::Ipv6Addr>().ok())
            .is_none()
    {
        return false;
    }
    let host_port = authority.rsplit('@').next().unwrap_or("");
    let port = if host_port.starts_with('[') {
        host_port
            .split_once(']')
            .and_then(|(_, tail)| tail.strip_prefix(':'))
    } else {
        host_port.split_once(':').map(|(_, port)| port)
    };
    port.is_none_or(|port| !port.is_empty() && port.parse::<u16>().is_ok())
}

fn authority(uri: &str) -> &str {
    uri.split_once("://").map_or("", |(_, rest)| {
        rest.split(['/', '?', '#']).next().unwrap_or("")
    })
}

/// A whole plain-text token that can only mean one destination. Trailing
/// punctuation and wrapper characters could belong to the surrounding prose,
/// a second scheme could start a competing link, and userinfo can disguise
/// the real host, so any of them leaves the token inactive.
fn plain_url(token: &str) -> bool {
    let lower = token.to_ascii_lowercase();
    let schemes = lower.matches("http://").count() + lower.matches("https://").count();
    (lower.starts_with("http://") || lower.starts_with("https://"))
        && schemes == 1
        && !token.ends_with(['.', ',', ';', ':', '!', '?', '\'', '"', ')', ']', '}', '>'])
        && !token.contains(['<', '>', '"', '`', '{', '}', '|', '\\', '\0'])
        && !authority(token).contains('@')
        && valid_http(token)
}

/// The destination a modifier-click at `point` opens, `None` when the cell
/// isn't a link. A plain-text URL is a whole whitespace-delimited token; a
/// logical line wrapped over more than 64 grid rows (minified logs), or one
/// whose rebuilt text would exceed 16,384 cells (the cap that binds first
/// on very wide panes), is too long to rebuild safely, so nothing anywhere
/// inside it opens.
pub(super) fn link_at(term: &Term<Listener>, point: Point) -> Option<String> {
    let grid = term.grid();
    let cell = &grid[point];
    let link = cell.hyperlink().or_else(|| {
        (cell.flags.contains(Flags::WIDE_CHAR_SPACER) && point.column.0 > 0)
            .then(|| grid[Point::new(point.line, Column(point.column.0 - 1))].hyperlink())
            .flatten()
    });
    if let Some(link) = link {
        return valid_http(link.uri()).then(|| link.uri().to_string());
    }
    let columns = grid.columns();
    let mut first = point.line.0;
    let mut last = first;
    while first > grid.topmost_line().0
        && grid[Point::new(Line(first - 1), Column(columns - 1))]
            .flags
            .contains(Flags::WRAPLINE)
    {
        first -= 1;
        if last - first >= 64 {
            return None;
        }
    }
    while last < grid.bottommost_line().0
        && grid[Point::new(Line(last), Column(columns - 1))]
            .flags
            .contains(Flags::WRAPLINE)
    {
        last += 1;
        if last - first >= 64 {
            return None;
        }
    }
    if columns.saturating_mul((last - first + 1) as usize) > 16_384 {
        return None;
    }
    // Rebuild the soft-wrapped line. A linked cell is another link's text, not
    // plain text: linked whitespace still separates tokens, and anything else
    // becomes `\0`, which keeps a token touching it from opening.
    let mut text = String::new();
    let mut clicked = None;
    let mut previous = 0;
    for row in first..=last {
        for col in 0..columns {
            let p = Point::new(Line(row), Column(col));
            let cell = &grid[p];
            if cell.flags.contains(Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                if p == point {
                    clicked = Some(previous);
                }
                continue;
            }
            previous = text.len();
            if p == point {
                clicked = Some(previous);
            }
            if cell.hyperlink().is_some() {
                text.push(if cell.c.is_whitespace() { cell.c } else { '\0' });
            } else {
                text.push(cell.c);
                if let Some(extra) = cell.zerowidth() {
                    text.extend(extra);
                }
            }
        }
    }
    let clicked = clicked?;
    if text[clicked..].starts_with(char::is_whitespace) {
        return None;
    }
    let start = text[..clicked]
        .char_indices()
        .rfind(|(_, c)| c.is_whitespace())
        .map_or(0, |(i, c)| i + c.len_utf8());
    let end = text[clicked..]
        .find(char::is_whitespace)
        .map_or(text.len(), |i| clicked + i);
    let token = &text[start..end];
    plain_url(token).then(|| token.to_owned())
}

#[cfg(test)]
mod tests {
    use super::link_at;
    use crate::features::terminal::{Listener, TermDims};
    use alacritty_terminal::index::{Column, Line, Point};
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};

    fn terminal(input: &str, columns: usize) -> Term<Listener> {
        let (tx, _) = async_channel::unbounded();
        let mut term = Term::new(
            Config::default(),
            &TermDims { columns, lines: 8 },
            Listener {
                events: tx,
                relay: false,
            },
        );
        let mut parser: Processor<StdSyncHandler> = Processor::new();
        parser.advance(&mut term, input.as_bytes());
        term
    }
    fn at(term: &Term<Listener>, row: i32, col: usize) -> Option<String> {
        link_at(term, Point::new(Line(row), Column(col)))
    }
    fn osc(destination: &str, label: &str) -> String {
        format!("\x1b]8;;{destination}\x1b\\{label}\x1b]8;;\x1b\\")
    }
    fn never_opens(text: &str) {
        let term = terminal(text, 120);
        for col in 0..text.chars().count() {
            assert_eq!(at(&term, 0, col), None, "{text:?} at {col}");
        }
    }

    #[test]
    fn bare_url_opens_exactly_from_every_column() {
        let url = "https://example.test/a,b;c!d?e=f'g(h)i";
        let text = format!("see {url} end");
        let term = terminal(&text, 120);
        for col in 0..text.len() {
            let expected = (4..4 + url.len()).contains(&col).then_some(url);
            assert_eq!(at(&term, 0, col).as_deref(), expected, "{col}");
        }
        for url in ["HTTP://Example.test/Path", "http://[::1]:8080/path"] {
            let term = terminal(url, 120);
            assert_eq!(at(&term, 0, 0).as_deref(), Some(url));
        }
    }

    #[test]
    fn trailing_punctuation_and_wrappers_never_open() {
        let url = "https://example.test/path";
        for suffix in ['.', ',', ';', ':', '!', '?', '\'', '"', ')', ']', '}', '>'] {
            never_opens(&format!("{url}{suffix}"));
            never_opens(&format!("See {url}{suffix} Next"));
        }
        for (open, close) in [
            ('(', ')'),
            ('[', ']'),
            ('<', '>'),
            ('\'', '\''),
            ('"', '"'),
            ('{', '}'),
            ('`', '`'),
        ] {
            never_opens(&format!("{open}{url}{close}"));
        }
    }

    #[test]
    fn competing_disguised_or_malformed_urls_never_open() {
        for text in [
            "https://outer.test/?next=https://inner.test/x",
            "https://one.test/a,http://two.test/b",
            "label:https://example.test/x",
            "https://user@example.test/x",
            "https://trusted.test)@other.test/path",
            "https://example.test:99999/x",
            "https://example.test:/x",
            "https://[::1/x",
            "https://example.test/a|b",
            "http://",
            "file:///etc/hosts",
            "javascript:alert(1)",
            "plain words only",
        ] {
            never_opens(text);
        }
    }

    #[test]
    fn osc_links_use_their_destination_only_when_safe() {
        let destination = "https://dest.test/it's?q=go!";
        let label = "https://label.test";
        let term = terminal(&osc(destination, label), 120);
        for col in 0..label.len() {
            assert_eq!(at(&term, 0, col).as_deref(), Some(destination), "{col}");
        }
        let term = terminal(&osc("file:///etc/hosts", label), 120);
        for col in 0..label.len() {
            assert_eq!(at(&term, 0, col), None, "{col}");
        }
        let term = terminal(
            &format!("{}x", " ".repeat(18) + &osc(destination, "日")),
            20,
        );
        for col in [18, 19] {
            assert_eq!(at(&term, 0, col).as_deref(), Some(destination), "{col}");
        }
    }

    #[test]
    fn linked_cells_bound_plain_text_without_joining_it() {
        let destination = "https://dest.test";
        let plain = "https://plain.test/build";
        let badge = osc(destination, "badge");
        for (input, plain_start, badge_start) in [
            (format!("{plain}{badge}"), 0, plain.len()),
            (format!("{badge}{plain}"), 5, 0),
        ] {
            let term = terminal(&input, 120);
            for col in plain_start..plain_start + plain.len() {
                assert_eq!(at(&term, 0, col), None, "{input:?} at {col}");
            }
            for col in badge_start..badge_start + 5 {
                assert_eq!(at(&term, 0, col).as_deref(), Some(destination));
            }
        }
        let linked_space = osc(destination, " ");
        for input in [
            format!("{plain} {badge}"),
            format!("{plain}{linked_space}word"),
            format!("word{linked_space}{plain}"),
        ] {
            let term = terminal(&input, 120);
            let start = if input.starts_with("word") { 5 } else { 0 };
            assert_eq!(at(&term, 0, start).as_deref(), Some(plain), "{input:?}");
        }
    }

    /// A link with a host outside ASCII never opens (the authority parser
    /// rejects it); its punycode form, an `xn--` host, is plain ASCII and
    /// opens.
    #[test]
    fn idn_hosts_open_only_in_punycode() {
        let punycode = "https://xn--espaa-rta.test/";
        let text = format!("see {punycode} end");
        let term = terminal(&text, 120);
        for col in 4..4 + punycode.len() {
            assert_eq!(at(&term, 0, col).as_deref(), Some(punycode), "{col}");
        }
        never_opens("see https://españa.test/ end");
        never_opens("https://café.test/x");
    }

    #[test]
    fn wrapped_and_wide_cells_resolve() {
        let url = "https://example.com/日path";
        let term = terminal(&format!("日 {url}"), 20);
        for (row, col) in [(0, 3), (0, 19), (1, 0), (1, 4), (1, 5)] {
            assert_eq!(at(&term, row, col).as_deref(), Some(url), "{row}:{col}");
        }
        assert_eq!(at(&term, 0, 1), None);
        assert_eq!(at(&term, 0, 2), None);
    }
}
