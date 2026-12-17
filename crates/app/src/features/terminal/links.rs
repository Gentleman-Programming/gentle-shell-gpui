//! Modifier-click links in terminal output.
//!
//! The rule favors opening nothing over guessing: an OSC 8 hyperlink
//! opens its explicit destination — unless any word of its visible
//! label names, after `://`, a host other than the destination's,
//! where the pane shows one site and would open another — and plain
//! text opens only a whole whitespace-delimited token that is
//! unmistakably a single HTTP(S) URL. These pure URL rules live here rather than in gentle-core
//! because they parse with the `http` crate's authority type, which
//! core doesn't depend on.

use super::Listener;
use rio_vt::ansi::graphics::KITTY_PLACEHOLDER;
use rio_vt::crosswords::Crosswords;
use rio_vt::crosswords::grid::Dimensions as _;
use rio_vt::crosswords::pos::{Column, Line, Pos};
use rio_vt::crosswords::square::{Hyperlink, Square, Wide};
use rio_vt::crosswords::style::StyleFlags;

/// An absolute HTTP(S) URL with a well-formed authority. A host outside
/// ASCII never opens: the authority parser rejects it. Its punycode form,
/// an `xn--` host, is plain ASCII and opens. An authority carrying `@`
/// (userinfo) never opens either: it can disguise the real host. The
/// scheme reads lowercase only, as the browser routing that opens the
/// link accepts it.
fn valid_http(uri: &str) -> bool {
    let scheme = uri.starts_with("https://") || uri.starts_with("http://");
    if !scheme
        || uri
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '\\' | '"' | '<' | '>'))
    {
        return false;
    }
    let authority = authority(uri);
    if authority.contains('@') {
        return false;
    }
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
    // The authority carries no `@` (rejected above), so it is itself
    // the host and port.
    if authority.starts_with('[') {
        // The address itself, or one followed by a `:port`: anything else
        // after `]` (`https://[::1]foo/x`) is not a host the way it reads.
        return match authority.split_once(']') {
            Some((_, "")) => true,
            Some((_, tail)) => tail.strip_prefix(':').is_some_and(valid_port),
            None => false,
        };
    }
    authority
        .split_once(':')
        .is_none_or(|(_, port)| valid_port(port))
}

/// A port reads as digits only: `+80` parses as a u16, but it is not a
/// port the way it reads.
fn valid_port(port: &str) -> bool {
    !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) && port.parse::<u16>().is_ok()
}

fn authority(uri: &str) -> &str {
    uri.split_once("://").map_or("", |(_, rest)| {
        rest.split(['/', '?', '#']).next().unwrap_or("")
    })
}

/// The lowercase host a valid HTTP(S) URL points at — its punycode
/// form is ASCII already; ports, paths and a `user@` part are not part
/// of it, and an IPv6 host keeps its brackets. `www.` is not stripped:
/// it names another site as much as any other label does.
fn http_host(uri: &str) -> Option<String> {
    authority(uri)
        .parse::<ureq::http::uri::Authority>()
        .ok()
        .map(|parsed| parsed.host().to_ascii_lowercase())
}

/// The host a `://` in a label names, read the way `http_host` reads
/// one: the authority runs to the first `/ ? #` or whitespace, any
/// `user@` part drops at its last `@`, a `[` runs through its `]` and
/// anything else stops at `:`, with prose that cannot end a host trimmed
/// away — so `dest.test:password@other.test` names `other.test` and the
/// `)` in `dest.test)` is prose, not part of the host.
fn label_host(after_scheme: &str) -> &str {
    let authority = after_scheme
        .split(|c: char| matches!(c, '/' | '?' | '#') || c.is_whitespace())
        .next()
        .unwrap_or("");
    let host = match authority.rsplit_once('@') {
        Some((_, after_user)) => after_user,
        None => authority,
    };
    if host.starts_with('[') {
        return match host.find(']') {
            Some(end) => &host[..=end],
            None => host,
        };
    }
    host.split(':')
        .next()
        .unwrap_or("")
        .trim_end_matches(|c: char| {
            matches!(
                c,
                ')' | ']'
                    | '>'
                    | ','
                    | '.'
                    | ';'
                    | ':'
                    | '!'
                    | '?'
                    | '\''
                    | '"'
                    | '、'
                    | '。'
                    | '，'
                    | '．'
                    | '：'
                    | '；'
                    | '！'
                    | '？'
                    | '」'
                    | '』'
                    | '）'
                    | '】'
                    | '〉'
                    | '》'
            )
        })
}

/// A whole plain-text token that can only mean one destination. Trailing
/// punctuation and wrapper characters could belong to the surrounding prose
/// and a second scheme could start a competing link, so any of them leaves
/// the token inactive — save for a `]` the token ends in that closes its own
/// bracketed IPv6 host (`http://[::1]`, validated with the rest): that one
/// belongs to the address, not the prose around it — and it closes the host
/// only when the token is the scheme and the bracketed address alone, a
/// port aside, with nothing after it: a `]` after the token's path, or the
/// address repeated in that path (`http://[::1]/x[::1]`), reads as prose.
fn plain_url(token: &str) -> bool {
    let lower = token.to_ascii_lowercase();
    let schemes = lower.matches("http://").count() + lower.matches("https://").count();
    // The `]` closes the host only when the token is the scheme and the
    // bracketed address alone — nothing after it, so the text after the
    // scheme is the authority itself — and `valid_http` below then
    // validates it as an IPv6 address. A `]` after the path
    // (`http://[::1]/x]`, `http://[::1]/x[::1]`), doubled
    // (`http://[::1]]`, which `valid_http` rejects anyway) or wrapped
    // around the URL stays the prose it reads as.
    let closes_ipv6 = token.ends_with(']') && {
        let rest = token.split_once("://").map_or("", |(_, rest)| rest);
        rest.starts_with('[') && rest == authority(token)
    };
    (lower.starts_with("http://") || lower.starts_with("https://"))
        && schemes == 1
        && (closes_ipv6
            || !token.ends_with([
                '.', ',', ';', ':', '!', '?', '\'', ')', ']', '…', '”', '’', '»', '」', '』', '）',
                '】', '．', '，', '；', '：', '！', '？', '。', '、', '｡', '､',
            ]))
        && !token.contains(['<', '>', '"', '`', '{', '}', '|', '\\', '\0'])
        && !token
            .chars()
            .any(|c| ('\u{2500}'..='\u{259F}').contains(&c))
        && valid_http(token)
}

/// The first and last grid row of the soft-wrapped logical line that
/// `point` sits on: a line wrapped over more than 64 grid rows (minified
/// logs) is too long to rebuild safely, so `None`. A token the click
/// opens is rebuilt across the whole span, and an OSC 8 label is read
/// across it the same way, but the pane's painted check compares only
/// the rows the token itself ends up on — and, at each soft-wrap
/// boundary the token touches, the row beyond it whose cells delimit
/// it.
fn wrapped_span(term: &Crosswords<Listener>, point: Pos) -> Option<(Line, Line)> {
    let grid = &term.grid;
    let columns = term.columns();
    let mut first = point.row.0;
    let mut last = first;
    while first > grid.topmost_line().0
        && grid[Pos::new(Line(first - 1), Column(columns - 1))].wrapline()
    {
        first -= 1;
        if last - first >= 64 {
            return None;
        }
    }
    while last < term.bottommost_line().0
        && grid[Pos::new(Line(last), Column(columns - 1))].wrapline()
    {
        last += 1;
        if last - first >= 64 {
            return None;
        }
    }
    Some((Line(first), Line(last)))
}

/// A link a modifier-click opens: the destination it opens and the rows
/// the pane's painted check compares it against. `first` and `last` are
/// the rows the link itself spans — the rows the token occupies, the
/// label's own for an OSC 8 link, plus the row beyond it at each
/// soft-wrap boundary it touches, whose cells delimit it: the row above
/// a token or label starting at the left edge of a row the row above
/// wraps into, the row below one ending at a wrapping row's right edge.
/// `token_first` and `token_last` are the rows
/// the token's own first and last characters sit on, unwidened — the
/// label's own first and last rows, for an OSC 8 link: the boundaries
/// coming into and out of them are the ones the pane compares.
/// `start_col` and `end_col` are the columns those boundaries sit at on
/// them — for an OSC 8 label,
/// its own first column less the one cell before it, one further left
/// when a wide character's spacer stands there, and the column just
/// past its last cell, margins a rewrite that shrank or grew the run
/// before the repaint shows in — which with
/// them pick the window each row of the span is compared in.
pub(super) struct FoundLink {
    pub(super) url: String,
    pub(super) first: Line,
    pub(super) last: Line,
    pub(super) token_first: Line,
    /// The column the leading delimiter character starts at on
    /// `token_first`: just left of the token's first character — and one
    /// further left when the cell beside it is a wide character's
    /// spacer, because the delimiter is the wide character occupying
    /// it, whose lead cell the window must cover.
    pub(super) start_col: usize,
    /// The column the trailing delimiter sits at on `token_last`: just
    /// past the token's last character's full width — one past a narrow
    /// character, and a wide one's lead is followed by its spacer, so
    /// two past it.
    pub(super) end_col: usize,
    /// The token's own last row, unwidened: the row the span widens to
    /// past it, when the token ends at a wrapping row's right edge, is
    /// one below it.
    pub(super) token_last: Line,
    /// Whether the widened leading row — the row above the link's own
    /// first, which a soft wrap into its left edge widens the span
    /// past — ends in a wide character's spacer: the character at that
    /// row's right edge bounds the link, and a wide one's lead sits one
    /// column further left, which its window must cover.
    lead_spacer: bool,
}

impl FoundLink {
    /// The columns of `line` — one of the span's rows, `first` through
    /// `last` — that the painted check compares: the link's own
    /// characters and the delimiter character beside each end of it,
    /// covering a wide delimiter's lead and reaching past a wide
    /// character's spacer to the trailing delimiter, so a write
    /// elsewhere on the row — a clock, another pane sharing it —
    /// leaves the link alone. The token's first row compares from the
    /// leading delimiter's own start column and its last row through
    /// the trailing delimiter's column, the rows between compare whole
    /// (every character on them belongs to the token), and the rows a
    /// soft-wrap boundary widens the span past compare only the
    /// character at their edge that bounds the token — reaching one
    /// column further left on the leading row when that character is
    /// wide, since its spacer, which the painted-row reader skips,
    /// stands in the edge cell and only its lead shows a rewrite. An
    /// OSC 8 label, whose
    /// run lives in its own cells' hyperlinks, compares its own bounds
    /// — from the cell before its first cell, through a wide
    /// character's lead when its spacer stands beside it, to the cell
    /// just past its last — on its first and last rows, and the rows a
    /// soft wrap widens it past at either edge: a rewrite can shrink or
    /// grow that run at either end before the repaint, and the margin
    /// cells are what make the shrunken or grown run differ from the
    /// one the frame painted.
    pub(super) fn window(&self, line: Line, columns: usize) -> (usize, usize) {
        if line.0 < self.token_first.0 {
            // The widened leading row: the token starts at the left edge
            // of the row below, so only this row's bounding character —
            // the one at its right edge, which wraps into it — bounds
            // it, and a wide one's spacer standing in that edge cell
            // leaves its lead one column further left, which the window
            // must cover too.
            (
                if self.lead_spacer {
                    columns.saturating_sub(2)
                } else {
                    columns.saturating_sub(1)
                },
                usize::MAX,
            )
        } else if line.0 > self.token_last.0 {
            // The widened trailing row: the token ends at the right edge
            // of the row above, so only this row's first cell bounds it.
            (0, 0)
        } else if line.0 == self.token_first.0 && line.0 == self.token_last.0 {
            (self.start_col, self.end_col)
        } else if line.0 == self.token_first.0 {
            (self.start_col, usize::MAX)
        } else if line.0 == self.token_last.0 {
            (0, self.end_col)
        } else {
            (0, usize::MAX)
        }
    }
}

/// Whether a cell paints blank — the space the renderer shows in its
/// place: an unwritten cell (`\0`), a tab, one carrying only a
/// background, or a Kitty image placeholder (U+10EEEE), which paints
/// its image and, without one, nothing at all. The plain-text rebuild
/// and the OSC 8 blank-run rule — grid side and painted-frame side
/// alike — share this one rule, so a placeholder reads as the blank it
/// paints everywhere: a delimiter to a plain-text token, and no text
/// a press can point at inside an OSC 8 run.
pub(super) fn paints_blank(square: &Square) -> bool {
    square.is_bg_only() || matches!(square.c(), ' ' | '\0' | '\t' | KITTY_PLACEHOLDER)
}

/// The pressed cell's run: the stretch of cells on its row that carry
/// one and the same link — its id and destination both, since two
/// labels the program gave different ids are two links even when they
/// point the same way — as its first and last columns, or `None` when
/// the cell carries no link. A wide spacer resolves to the lead it
/// completes, the cell the user sees pressed there.
fn run_bounds(
    col: usize,
    columns: usize,
    hyperlink: impl Fn(usize) -> Option<Hyperlink>,
) -> Option<(usize, usize)> {
    let link = hyperlink(col)?;
    let mut first = col;
    while first > 0 && hyperlink(first - 1).is_some_and(|other| other == link) {
        first -= 1;
    }
    let mut last = col;
    while last + 1 < columns && hyperlink(last + 1).is_some_and(|other| other == link) {
        last += 1;
    }
    Some((first, last))
}

/// The blank-run rule for an OSC 8 press: whether the pressed cell's
/// run — the stretch of cells on its row that carry this very link,
/// its id and destination both, since two labels the program gave
/// different ids are two links even when they point the same way, so
/// a blank one beside a visible one never borrows its text — paints
/// something a press can point at. The run
/// is inert when every one of its cells paints nothing — blank or
/// concealed alike, so a space beside concealed text stays inert too.
///
/// The pane's painted-frame check runs the same rule over the frame's
/// own cells, so a rewrite that re-divides the row into runs — while
/// painting the very same characters and destinations — still
/// changes the verdict, and a blank-only run the frame painted stays
/// inert. `col` is the pressed column; `hyperlink` resolves each
/// column's link, `blank` and `concealed` how the pane paints the cell
/// it resolves to.
pub(super) fn run_painted(
    col: usize,
    columns: usize,
    hyperlink: impl Fn(usize) -> Option<Hyperlink>,
    blank: impl Fn(usize) -> bool,
    concealed: impl Fn(usize) -> bool,
) -> bool {
    let Some((first, last)) = run_bounds(col, columns, hyperlink) else {
        return false;
    };
    (first..=last).any(|col| !blank(col) && !concealed(col))
}

/// The destination a modifier-click at `point` opens, with the rows
/// the pane's painted check compares — the rows the token occupies,
/// the label's own for an OSC 8 link, plus the row beyond it at each
/// soft-wrap boundary it touches, whose cells delimit it — `None`
/// when the cell isn't a link. A plain-text URL is a whole
/// whitespace-delimited token; a logical line wrapped over more than 64
/// grid rows (minified logs), or one whose rebuilt text would exceed
/// 16,384 cells (the cap that binds first on very wide panes), is too
/// long to rebuild safely, so nothing anywhere inside it opens.
pub(super) fn link_at(term: &Crosswords<Listener>, point: Pos) -> Option<FoundLink> {
    let grid = &term.grid;
    let square = grid[point];
    let link = term.cell_hyperlink(point.row, point.col).or_else(|| {
        (square.wide() == Wide::Spacer && point.col.0 > 0)
            .then(|| term.cell_hyperlink(point.row, Column(point.col.0 - 1)))
            .flatten()
    });
    if let Some(link) = link {
        // A concealed label (SGR 8 inside the OSC 8) paints nothing where
        // it sits: the user presses a cell that shows nothing, so the
        // destination it carries never opens — the same rule that keeps
        // such a cell from joining a plain-text token. A label of only
        // blank cells (spaces) paints nothing either — but a blank cell
        // inside a label that paints something, the space in `click
        // here`, is part of what the pane shows, so it opens like any
        // other cell of the label: the label is inert only when every
        // cell of its contiguous run on the row paints nothing — blank
        // or concealed alike, so a space beside concealed text stays
        // inert too.
        let concealed = |pos: Pos| grid.style_of(&grid[pos]).flags.contains(StyleFlags::HIDDEN);
        let wide_lead = square.wide() == Wide::Spacer && point.col.0 > 0;
        let lead = wide_lead.then(|| Pos::new(point.row, Column(point.col.0 - 1)));
        if concealed(point) || lead.is_some_and(concealed) {
            return None;
        }
        // The label is inert only when every cell of its contiguous run
        // on the row paints nothing — the blank-run rule
        // ([`run_painted`]), shared with the pane's painted-frame check
        // so the two verdicts cannot drift apart.
        let destination = link.uri();
        let resolved = |row: i32, col: usize| {
            let pos = Pos::new(Line(row), Column(col));
            if grid[pos].wide() == Wide::Spacer && col > 0 {
                Pos::new(Line(row), Column(col - 1))
            } else {
                pos
            }
        };
        let hyperlink_at = |col: usize| {
            let pos = resolved(point.row.0, col);
            term.cell_hyperlink(pos.row, pos.col)
        };
        if !run_painted(
            point.col.0,
            term.columns(),
            hyperlink_at,
            |col| paints_blank(&grid[resolved(point.row.0, col)]),
            |col| {
                grid.style_of(&grid[resolved(point.row.0, col)])
                    .flags
                    .contains(StyleFlags::HIDDEN)
            },
        ) {
            return None;
        }
        if !valid_http(destination) {
            return None;
        }
        // Anti-spoofing, fail closed: the label the rule reads is
        // every cell of the logical line — across the soft wraps a
        // narrow pane cuts a URL over — that carries this very
        // destination, whatever id the program split it into, and is
        // contiguous with the pressed run; concealed and blank cells
        // read as the spaces they paint. Every `://` that label shows
        // names a host: an empty one, or any other than the
        // destination's own host ([`http_host`], compared lowercase),
        // shows one site on the pane and would open another, so
        // nothing opens. A label with no `://` at all — plain words —
        // keeps opening the destination it carries.
        // The label's own bounds — its first row and column, its last
        // row and the column just past its last cell — which the scan
        // below walks and the found link reports for its window: the
        // label's cells plus the one beside each end of them — across
        // a soft wrap, the cell the row beyond its edge holds, the way
        // a plain-text token's delimiter row does — so a run that
        // shrank or grew before the repaint differs from the one the
        // frame painted in that margin cell.
        let columns = term.columns();
        // The whole logical line, soft wraps included: a line too
        // long to bound (over 64 grid rows) leaves the label the
        // user sees unestablished, so nothing opens.
        let (top, bottom) = wrapped_span(term, point)?;
        let label_span;
        {
            let carries = |row: i32, col: usize| {
                let pos = resolved(row, col);
                term.cell_hyperlink(pos.row, pos.col)
                    .is_some_and(|other| other.uri() == destination)
            };
            // The label's cells, as reading order: the pressed row's
            // contiguous stretch of this destination, then the runs it
            // continues into across each soft wrap it touches.
            let mut segments = Vec::new();
            let mut first = point.col.0;
            while first > 0 && carries(point.row.0, first - 1) {
                first -= 1;
            }
            let mut last = point.col.0;
            while last + 1 < columns && carries(point.row.0, last + 1) {
                last += 1;
            }
            segments.push((point.row.0, first, last));
            while let Some(&(row, _, run_last)) = segments.last() {
                if row >= bottom.0 || run_last + 1 != columns || !carries(row + 1, 0) {
                    break;
                }
                let mut run_last = 0;
                while run_last + 1 < columns && carries(row + 1, run_last + 1) {
                    run_last += 1;
                }
                segments.push((row + 1, 0, run_last));
            }
            while let Some(&(row, run_first, _)) = segments.first() {
                if row <= top.0 || run_first != 0 || !carries(row - 1, columns - 1) {
                    break;
                }
                let mut run_first = columns - 1;
                while run_first > 0 && carries(row - 1, run_first - 1) {
                    run_first -= 1;
                }
                segments.insert(0, (row - 1, run_first, columns - 1));
            }
            label_span = (
                segments[0].0,
                segments[0].1,
                segments[segments.len() - 1].0,
                segments[segments.len() - 1].2,
            );
            let mut label = String::new();
            for &(row, from, to) in &segments {
                for col in from..=to {
                    let square = grid[Pos::new(Line(row), Column(col))];
                    match square.wide() {
                        Wide::LeadingSpacer | Wide::Spacer => continue,
                        _ => {}
                    }
                    if grid.style_of(&square).flags.contains(StyleFlags::HIDDEN)
                        || paints_blank(&square)
                    {
                        label.push(' ');
                    } else {
                        label.push(square.c());
                        if let Some(extra) = square
                            .extras_id_checked()
                            .and_then(|id| grid.extras_table.get(id))
                        {
                            label.extend(extra.zerowidth.iter().copied());
                        }
                    }
                }
            }
            // Every `://` the label shows, lowercased, names a host:
            // the first one in each word, read the way `http_host`
            // reads one — the later ones in a word belong to the path
            // the first already vouched for. A word ends at whitespace
            // and at any character that is neither ASCII graphic nor
            // a letter or number — a Braille blank or a `│` divider
            // sets two URLs apart the way a space does — while a
            // letter or number that is not ASCII graphic (U+3007
            // `〇`) is a hostname character: it stays in its word,
            // the trim never strips it, and the host it sits in is
            // not the destination's. A fully qualified hostname
            // ends in the DNS root dot, so one trailing `.` leaves
            // both hosts before they are compared.
            let dest_host = http_host(destination);
            let dest = dest_host
                .as_deref()
                .map(|h| h.strip_suffix('.').unwrap_or(h));
            let lower = label.to_ascii_lowercase();
            for word in lower.split(|c: char| {
                c.is_whitespace() || (!c.is_ascii_graphic() && !c.is_alphanumeric())
            }) {
                let Some(at) = word.find("://") else { continue };
                let host = label_host(&word[at + 3..]);
                let host = host.strip_suffix('.').unwrap_or(host);
                if host.is_empty() || Some(host) != dest {
                    return None;
                }
            }
        }
        // The margins cross the soft wraps a narrow pane cut the label
        // over, exactly as a plain-text token's delimiters do: when the
        // label's first cell sits at column 0 of a row the row above
        // wraps into, that row's last cell bounds it — the span widens
        // to the row, whose window covers the cell, and a wide
        // character standing in it through its lead, one column
        // further left — and when its last cell fills a wrapping
        // row's right edge, the row below's first cell bounds it the
        // same way. A rewrite of those cells the pane hasn't painted
        // changes what the label runs through, so the press disarms.
        let first = if label_span.1 == 0 && label_span.0 > top.0 {
            Line(label_span.0 - 1)
        } else {
            Line(label_span.0)
        };
        let last = if label_span.3 + 1 == columns && label_span.2 < bottom.0 {
            Line(label_span.2 + 1)
        } else {
            Line(label_span.2)
        };
        let lead_spacer = first.0 < label_span.0
            && grid[Pos::new(Line(label_span.0 - 1), Column(columns - 1))].wide() == Wide::Spacer;
        // The leading margin on the label's own first row is the
        // character just left of its first cell, resolved to the lead a
        // wide character's spacer completes when one stands there: the
        // character occupying the margin — whose lead cell sits one
        // column further left — is the one the window must cover, like
        // the plain-text token's leading delimiter.
        let start_col = if label_span.1 >= 2
            && grid[Pos::new(Line(label_span.0), Column(label_span.1 - 1))].wide() == Wide::Spacer
        {
            label_span.1 - 2
        } else {
            label_span.1.saturating_sub(1)
        };
        return Some(FoundLink {
            url: destination.to_string(),
            first,
            last,
            token_first: Line(label_span.0),
            start_col,
            end_col: label_span.3 + 1,
            token_last: Line(label_span.2),
            lead_spacer,
        });
    }
    let columns = term.columns();
    let (first, last) = wrapped_span(term, point)?;
    if columns.saturating_mul((last.0 - first.0 + 1) as usize) > 16_384 {
        return None;
    }
    // Rebuild the soft-wrapped line. A linked cell is another link's text, not
    // plain text: linked whitespace still separates tokens, and anything else
    // becomes `\0`, which keeps a token touching it from opening. A cell the
    // pane paints as blank — never written (`\0`), a tab, one carrying only
    // a background, or a Kitty image placeholder, which paints its image
    // and, without one, a blank — shows a space, so it reads as the space it
    // shows.
    // A concealed cell (SGR 8, drawn transparent) becomes `\0` as well: the
    // characters it holds are invisible, so they never join a token — a
    // visible URL followed by concealed ones would otherwise open a
    // destination the user can't see — and never separate tokens either,
    // because the gap it stands for is invisible too.
    let mut text = String::new();
    let mut clicked = None;
    let mut previous = 0;
    // The byte offset each row of the span starts at, so the token the
    // click opens maps back to the rows it occupies.
    let mut row_starts = Vec::with_capacity((last.0 - first.0 + 1) as usize);
    // The byte offset each cell's character starts at, with its column,
    // so the token maps back to the columns its own first and last
    // characters sit in.
    let mut cell_offsets = Vec::new();
    for row in first.0..=last.0 {
        row_starts.push(text.len());
        for col in 0..columns {
            let p = Pos::new(Line(row), Column(col));
            let square = grid[p];
            match square.wide() {
                Wide::LeadingSpacer => continue,
                Wide::Spacer => {
                    if p == point {
                        clicked = Some(previous);
                    }
                    continue;
                }
                _ => {}
            }
            cell_offsets.push((text.len(), col));
            previous = text.len();
            if p == point {
                clicked = Some(previous);
            }
            let c = if paints_blank(&square) {
                ' '
            } else {
                square.c()
            };
            if grid.style_of(&square).flags.contains(StyleFlags::HIDDEN) {
                text.push('\0');
            } else if square.has_hyperlink() {
                text.push(if c.is_whitespace() { c } else { '\0' });
            } else {
                text.push(c);
                if let Some(extra) = square
                    .extras_id_checked()
                    .and_then(|id| grid.extras_table.get(id))
                {
                    text.extend(extra.zerowidth.iter().copied());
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
    if !plain_url(token) {
        return None;
    }
    // The rows the painted check compares: the rows the token itself
    // occupies — the row its first character was rebuilt from and the
    // row its last one was, so a URL whole on one row of a long wrapped
    // line opens while that row shows what the frame painted, wherever
    // the rest of the line has scrolled — widened by one at each
    // soft-wrap boundary the token touches, because the cells that
    // delimit it sit there: the row above when the token starts at
    // column 0 (that row wraps into it, or the span would have ended
    // sooner), the row below when it ends at a wrapping row's right
    // edge. A rewrite of those cells the pane hasn't painted moves the
    // token's ends, so the press disarms instead of opening a shorter
    // or longer URL than the one the pane shows.
    let first_row = row_starts.partition_point(|offset| offset <= &start) - 1;
    let last_row = row_starts.partition_point(|offset| offset < &end) - 1;
    let token_first = if first_row > 0 && start == row_starts[first_row] {
        first_row - 1
    } else {
        first_row
    };
    let token_last = if last_row + 1 < row_starts.len() && end == row_starts[last_row + 1] {
        last_row + 1
    } else {
        last_row
    };
    // The columns the token's own first and last characters sit in: every
    // cell's character starts at the byte offset recorded for it, so the
    // token's first cell is the last one recorded at or before `start`,
    // and its last the last one recorded before `end` — the delimiter's.
    let first_col =
        cell_offsets[cell_offsets.partition_point(|&(offset, _)| offset <= start) - 1].1;
    let last_col = cell_offsets[cell_offsets.partition_point(|&(offset, _)| offset < end) - 1].1;
    // The columns the delimiter characters beside the token start at,
    // the bounds of the window its own first and last rows compare in.
    // The leading delimiter is the character just left of the token's
    // first one: a wide character's spacer may stand in that cell, and
    // the character occupying it — whose lead cell sits one column
    // further left — is the one the window must cover. The trailing
    // delimiter sits just past the token's last character's full width:
    // one column past a narrow one, and a wide one's lead is followed
    // by its spacer, so the delimiter is two past it.
    let start_col = if first_col >= 2
        && grid[Pos::new(Line(first.0 + first_row as i32), Column(first_col - 1))].wide()
            == Wide::Spacer
    {
        first_col - 2
    } else {
        first_col.saturating_sub(1)
    };
    let end_col =
        if grid[Pos::new(Line(first.0 + last_row as i32), Column(last_col))].wide() == Wide::Wide {
            last_col + 2
        } else {
            last_col + 1
        };
    // Whether the widened leading row ends in a wide character's
    // spacer: the character at that row's right edge bounds the token,
    // and a wide one's lead sits one column further left, which its
    // window must cover. The row above only widens the span past the
    // token's own first when it wraps into it, and a wide character
    // ending it puts its spacer in that edge cell.
    let lead_spacer = token_first < first_row
        && grid[Pos::new(Line(first.0 + token_first as i32), Column(columns - 1))].wide()
            == Wide::Spacer;
    Some(FoundLink {
        url: token.to_owned(),
        first: Line(first.0 + token_first as i32),
        last: Line(first.0 + token_last as i32),
        token_first: Line(first.0 + first_row as i32),
        start_col,
        end_col,
        token_last: Line(first.0 + last_row as i32),
        lead_spacer,
    })
}

#[cfg(test)]
mod tests {
    use super::super::{DEFAULT_CURSOR, Listener, SCROLLBACK_LINES};
    use super::link_at;
    use rio_vt::crosswords::pos::{Column, Line, Pos};
    use rio_vt::crosswords::{Crosswords, CrosswordsSize};
    use rio_vt::event::WindowId;
    use rio_vt::performer::handler::Processor;

    fn terminal(input: &str, columns: usize) -> Crosswords<Listener> {
        let (tx, _) = async_channel::unbounded();
        let mut term = Crosswords::new(
            CrosswordsSize::new(columns, 8),
            DEFAULT_CURSOR,
            Listener {
                events: tx,
                relay: false,
            },
            WindowId::from(0),
            0,
            SCROLLBACK_LINES,
        );
        Processor::default().advance(&mut term, input.as_bytes());
        term
    }
    fn at(term: &Crosswords<Listener>, row: i32, col: usize) -> Option<String> {
        link_at(term, Pos::new(Line(row), Column(col))).map(|link| link.url)
    }
    /// The rows a link at `row`/`col` gives the pane's painted check:
    /// the widened comparison span, then the token's own first row.
    fn rows(term: &Crosswords<Listener>, row: i32, col: usize) -> Option<(i32, i32, i32)> {
        link_at(term, Pos::new(Line(row), Column(col)))
            .map(|link| (link.first.0, link.last.0, link.token_first.0))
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
        for url in ["http://[::1]:8080/path", "http://[::1]/x"] {
            let term = terminal(url, 120);
            assert_eq!(at(&term, 0, 0).as_deref(), Some(url));
        }
    }

    /// The scheme reads lowercase only, as the browser routing that opens
    /// the link accepts it: an uppercase `HTTP://` is not a link anywhere
    /// in the app, so it stays inert.
    #[test]
    fn an_uppercase_scheme_stays_inert() {
        never_opens("HTTP://example.test/");
        never_opens("see HTTPS://Example.test/x end");
        let term = terminal(&osc("HTTP://example.test/", "click"), 120);
        for col in 0..5 {
            assert_eq!(at(&term, 0, col), None, "{col}");
        }
    }

    /// A `]` the token ends in is the closing bracket of its own IPv6
    /// host when the token is the scheme and the address alone — its
    /// port may follow — with nothing after it: `http://[::1]` opens.
    /// The same bracket wrapped around the URL, doubled, dangling after
    /// its path, or the address repeated in that path belongs to the
    /// prose and stays inert.
    #[test]
    fn a_closing_bracket_that_ends_an_ipv6_host_opens() {
        for (text, start) in [("http://[::1]", 0), ("see http://[::1] end", 4)] {
            let term = terminal(text, 120);
            for col in 0..text.len() {
                let expected = (start..start + "http://[::1]".len())
                    .contains(&col)
                    .then_some("http://[::1]");
                assert_eq!(at(&term, 0, col).as_deref(), expected, "{text:?} at {col}");
            }
        }
        for text in [
            "[http://[::1]]",
            "http://[::1]]",
            "http://[::1]/x]",
            "http://[::1]foo/x",
            "(http://[::1])",
            // The path repeats the authority, so the token ends in the
            // host's own closing bracket — but the URL is not the bare
            // address, so the bracket is prose and stays inert.
            "http://[::1]/x[::1]",
        ] {
            never_opens(text);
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

    /// The same closing punctuation in other scripts, and the ellipsis, read
    /// as prose around a quoted URL, so a plain token ending in one of them
    /// stays inert; inside the token the character is just part of the path.
    #[test]
    fn unicode_trailing_punctuation_never_opens() {
        let url = "https://example.test/build";
        for suffix in [
            '…', '”', '’', '»', '」', '』', '）', '】', '．', '，', '；', '：', '！', '？', '。',
            '、', '｡', '､',
        ] {
            never_opens(&format!("{url}{suffix}"));
            never_opens(&format!("See {url}{suffix} Next"));
        }
        for mid in ["https://example.test/a…b", "https://example.test/x”y"] {
            let term = terminal(mid, 120);
            assert_eq!(at(&term, 0, 0).as_deref(), Some(mid));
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
            "https://example.test:+80/x",
            "https://example.test:/x",
            "https://[::1/x",
            "https://[::1]foo/x",
            "https://example.test/a|b",
            "https://example.test/pa│user@host:~$",
            "https://example.test/a▎b",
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
        // A label that is itself a URL on another host than the hidden
        // destination shows one site and would open another, so nothing
        // opens (see `an_osc_label_url_pointing_elsewhere_opens_nothing`).
        let term = terminal(&osc(destination, label), 120);
        for col in 0..label.len() {
            assert_eq!(at(&term, 0, col), None, "{col}");
        }
        let term = terminal(&osc("file:///etc/hosts", label), 120);
        for col in 0..label.len() {
            assert_eq!(at(&term, 0, col), None, "{col}");
        }
        // Userinfo can disguise the real host whatever the label reads: an
        // OSC 8 destination carrying a `user@` part opens nothing, exactly
        // like the plain-text token that carries one.
        let disguised = "https://github.com@evil.test/";
        let term = terminal(&osc(disguised, "https://github.com/login"), 120);
        for col in 0.."https://github.com/login".len() {
            assert_eq!(at(&term, 0, col), None, "{col}");
        }
        // A port is digits only: `+80` parses as a u16, but it is not a
        // port the way it reads.
        let term = terminal(&osc("https://example.test:+80/x", "click"), 120);
        for col in 0..5 {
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

    /// Anti-spoofing: an OSC 8 label that is itself a valid HTTP(S) URL
    /// pointing at another host than the hidden destination shows one
    /// site on the pane and would open another, so nothing opens — the
    /// click could never prove it meant the destination. A label of
    /// plain words, or a URL on the same host — paths and ports aside,
    /// hosts compared lowercase, `www.` kept as part of the host —
    /// opens the destination it carries.
    #[test]
    fn an_osc_label_url_pointing_elsewhere_opens_nothing() {
        let destination = "https://dest.test/it's?q=go!";
        let term = terminal(&osc("https://evil.test/", "https://github.com/login"), 120);
        for col in 0..24 {
            assert_eq!(at(&term, 0, col), None, "{col}");
        }
        // `www.` is part of the host: it names another site, so nothing
        // opens.
        let term = terminal(&osc(destination, "https://www.dest.test"), 120);
        for col in 0.."https://www.dest.test".len() {
            assert_eq!(at(&term, 0, col), None, "{col}");
        }
        // The blanks the run paints around the label trim away — the
        // plain-text rules read blanks as spaces — so the label still
        // reads as the URL it shows.
        let term = terminal(
            &osc("https://evil.test/", " https://github.com/login "),
            120,
        );
        for col in 0..26 {
            assert_eq!(at(&term, 0, col), None, "{col}");
        }
        // The same host under another path, the host spelled in
        // uppercase, or a plain word: the destination it carries opens.
        for label in [
            "https://dest.test/other",
            "https://DEST.test/other",
            "click",
        ] {
            let term = terminal(&osc(destination, label), 120);
            for col in 0..label.len() {
                assert_eq!(
                    at(&term, 0, col).as_deref(),
                    Some(destination),
                    "{label} at {col}"
                );
            }
        }
        // A port is not part of the host: the same site opens.
        let term = terminal(&osc("https://dest.test/x", "https://dest.test:8443/y"), 120);
        for col in 0.."https://dest.test:8443/y".len() {
            assert_eq!(
                at(&term, 0, col).as_deref(),
                Some("https://dest.test/x"),
                "{col}"
            );
        }
    }

    /// Anti-spoofing, fail closed: the label the rule reads is every
    /// cell of the logical line — across the soft wrap a narrow pane
    /// cuts a URL over — that carries the same destination as the
    /// pressed run, whatever id the program split it into, and is
    /// contiguous with it; a concealed cell reads as the space it
    /// paints. Every `://` that label shows names a host: an empty
    /// one, or any other than the destination's own, shows one site on
    /// the pane and would open another, so nothing opens — however the
    /// URL is disguised: wrapped, concealed-padded, split into runs,
    /// uppercase, carrying a `user@`, or followed by another word. A
    /// label with no `://` at all, or one whose every `://` names the
    /// destination's own host, keeps opening the destination.
    #[test]
    fn a_spoofed_osc_8_label_opens_nothing_however_it_reads() {
        // Soft wrap: the URL the pane shows spans two rows, so a press
        // on either row still reads the whole label.
        let term = terminal(&osc("https://evil.test/", "https://github.com/login"), 12);
        for row in 0..2 {
            for col in 0..12 {
                assert_eq!(at(&term, row, col), None, "{row} {col}");
            }
        }
        // A concealed cell beside the URL reads as the space it paints,
        // so the label still reads as the URL it shows.
        let term = terminal(
            "\x1b]8;;https://evil.test/\x1b\\\x1b[8mx\x1b[28mhttps://github.com/login\x1b]8;;\x1b\\",
            120,
        );
        for col in 0..25 {
            assert_eq!(at(&term, 0, col), None, "{col}");
        }
        // Two runs with different ids but the same destination are one
        // label: neither half opens.
        let split = format!(
            "{}{}",
            osc("https://evil.test/", "https://"),
            osc("https://evil.test/", "github.com/login")
        );
        let term = terminal(&split, 120);
        for col in 0..24 {
            assert_eq!(at(&term, 0, col), None, "{col}");
        }
        // An uppercase scheme, a `user@` part, a trailing word: none of
        // them makes the label unreadable to the rule.
        for label in [
            "HTTPS://github.com/x",
            "https://user@github.com/",
            "https://github.com/login ↗",
        ] {
            let term = terminal(&osc("https://evil.test/", label), 120);
            for col in 0..label.chars().count() {
                assert_eq!(at(&term, 0, col), None, "{label} at {col}");
            }
        }
        // A URL on the destination's own host — a trailing word aside
        // — and a label of plain words keep opening the destination.
        let term = terminal(&osc("https://dest.test/x", "https://dest.test/x ↗"), 120);
        for col in 0..21 {
            assert_eq!(
                at(&term, 0, col).as_deref(),
                Some("https://dest.test/x"),
                "{col}"
            );
        }
        let term = terminal(&osc("https://dest.test/x", "sign in here"), 120);
        for col in 0..12 {
            assert_eq!(
                at(&term, 0, col).as_deref(),
                Some("https://dest.test/x"),
                "{col}"
            );
        }
    }

    #[test]
    fn a_password_in_the_userinfo_names_its_last_host() {
        // The label reads like the destination up to the `@`, but the
        // host it names is the one after it.
        let label = "https://dest.test:password@other.test/";
        let term = terminal(&osc("https://dest.test/", label), 120);
        for col in 0..label.chars().count() {
            assert_eq!(at(&term, 0, col), None, "{col}");
        }
    }

    #[test]
    fn a_bracketed_ipv6_label_names_its_own_host() {
        // A `:` inside the address is part of it, not a port cut.
        let label = "http://[::1]:8080/path";
        let term = terminal(&osc(label, label), 120);
        for col in 0..label.chars().count() {
            assert_eq!(at(&term, 0, col).as_deref(), Some(label), "{col}");
        }
    }

    #[test]
    fn prose_wrapped_around_a_label_host_still_opens_it() {
        // The `)` and the `,` belong to the sentence, not the host.
        for label in ["Docs (https://dest.test)", "see https://dest.test, then"] {
            let term = terminal(&osc("https://dest.test/", label), 120);
            for col in 0..label.chars().count() {
                assert_eq!(
                    at(&term, 0, col).as_deref(),
                    Some("https://dest.test/"),
                    "{label} at {col}"
                );
            }
        }
    }

    #[test]
    fn an_archive_url_names_only_its_own_host() {
        // The second `://` is part of the path the first one already
        // vouched for, not a competing link.
        let label = "https://web.archive.org/web/2020/https://example.com/";
        let term = terminal(&osc(label, label), 120);
        for col in 0..label.chars().count() {
            assert_eq!(at(&term, 0, col).as_deref(), Some(label), "{col}");
        }
    }

    #[test]
    fn a_query_with_its_own_scheme_stays_the_same_host() {
        let label = "https://app.test/x?next=https://app.test/";
        let term = terminal(&osc("https://app.test/x", label), 120);
        for col in 0..label.chars().count() {
            assert_eq!(
                at(&term, 0, col).as_deref(),
                Some("https://app.test/x"),
                "{col}"
            );
        }
    }

    #[test]
    fn a_braille_blank_run_separates_label_words() {
        // U+2800 paints no blank and is no whitespace, so the row
        // shows two URLs set apart; a word ends at anything the
        // terminal cannot print as ASCII graphic, so the second URL
        // is its own word and names its own host.
        let label = "a://evil.test/\u{2800}\u{2800}\u{2800}https://good.bank/login";
        let term = terminal(&osc("https://evil.test/", label), 120);
        for col in 0..label.chars().count() {
            assert_eq!(at(&term, 0, col), None, "{col}");
        }
    }

    #[test]
    fn a_visual_divider_separates_label_words() {
        // The URLs read as two — a `\u{2502}` divider is no ASCII
        // graphic — so the second one must name the destination too;
        // the port on the first is not part of its host.
        let label = "https://dest.test:443\u{2502}https://other.test/";
        let term = terminal(&osc("https://dest.test/", label), 120);
        for col in 0..label.chars().count() {
            assert_eq!(at(&term, 0, col), None, "{col}");
        }
    }

    #[test]
    fn an_ideographic_number_zero_is_part_of_the_host() {
        // U+3007 `\u{3007}` is a hostname character, not prose
        // punctuation, so the host it ends is not the destination's.
        let label = "https://dest.test\u{3007}/";
        let term = terminal(&osc("https://dest.test/", label), 120);
        for col in 0..label.chars().count() {
            assert_eq!(at(&term, 0, col), None, "{col}");
        }
    }

    #[test]
    fn a_trailing_dns_root_dot_opens_its_own_label() {
        // A fully qualified hostname ends in the DNS root dot: the
        // same host with it as without, on either side of the
        // comparison.
        let label = "https://example.test./";
        let term = terminal(&osc(label, label), 120);
        for col in 0..label.chars().count() {
            assert_eq!(at(&term, 0, col).as_deref(), Some(label), "{col}");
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

    /// Concealed characters (SGR 8, which the renderer draws transparent)
    /// never join a plain-text token: a visible URL followed by concealed
    /// ones would open a destination the user can't see, and a concealed
    /// cell never separates tokens either — the gap it stands for is
    /// invisible, so the token the user sees is the one that counts.
    #[test]
    fn concealed_cells_never_join_a_token() {
        never_opens("https://example.test/a\x1b[8mevil\x1b[28m");
        never_opens("see https://example.test/a\x1b[8mevil\x1b[28m end");
        // Concealment inside the token, and a concealed run before a URL
        // standing where the eye sees nothing: both glue the token to
        // what the user sees around it.
        never_opens("https://ex\x1b[8mample.test/x\x1b[28m");
        never_opens("one\x1b[8m two\x1b[28mhttps://example.test/x");
    }

    /// A Kitty image placeholder (U+10EEEE) paints the image it carries,
    /// or nothing when its pixels never arrived: the renderer shows a
    /// blank either way, so it reads as the space it paints — a
    /// delimiter to a plain-text token, never an invisible character
    /// inside the URL that opens. The visible token before it opens
    /// exactly what the user sees; the placeholder's own cell and the
    /// token after it never do.
    #[test]
    fn a_kitty_placeholder_delimits_a_plain_token_like_the_blank_it_paints() {
        let url = "https://example.test/a";
        let text = format!("{url}\u{10EEEE}b");
        let term = terminal(&text, 120);
        for col in 0..url.len() {
            assert_eq!(at(&term, 0, col).as_deref(), Some(url), "{col}");
        }
        for col in url.len()..text.chars().count() {
            assert_eq!(at(&term, 0, col), None, "{col}");
        }
    }

    /// An OSC 8 label made only of Kitty image placeholders paints
    /// nothing a press can point at — each cell shows its image, or a
    /// blank when its pixels never arrived — so it opens nothing,
    /// exactly like a label of spaces; a placeholder inside a label the
    /// user can see is part of what the pane paints, so it opens like
    /// the space in `click here`.
    #[test]
    fn a_placeholder_only_osc_8_label_opens_nothing() {
        let term = terminal(&osc("https://dest.test/x", "\u{10EEEE}\u{10EEEE}"), 120);
        for col in 0..2 {
            assert_eq!(at(&term, 0, col), None, "{col}");
        }
        let term = terminal(&osc("https://dest.test/x", "a\u{10EEEE}b"), 120);
        for col in 0..3 {
            assert_eq!(
                at(&term, 0, col).as_deref(),
                Some("https://dest.test/x"),
                "{col}"
            );
        }
    }

    /// An OSC 8 label made only of blank cells paints nothing a click
    /// can point at, so it opens nothing; a label the user can see keeps
    /// opening its destination.
    #[test]
    fn a_blank_only_osc_8_label_opens_nothing() {
        let term = terminal(&osc("https://dest.test/x", "   "), 120);
        for col in 0..3 {
            assert_eq!(at(&term, 0, col), None, "{col}");
        }
        let term = terminal(&osc("https://dest.test/x", "click"), 120);
        assert_eq!(at(&term, 0, 0).as_deref(), Some("https://dest.test/x"));
    }

    /// A blank cell inside an OSC 8 label the user can see is part of
    /// what the pane paints — the space in `click here` — so it opens
    /// the destination like the characters around it: only a label whose
    /// whole run of cells on the row is blank paints nothing to click.
    #[test]
    fn a_blank_cell_inside_an_osc_8_label_opens_it() {
        let term = terminal(&osc("https://dest.test/x", "click here"), 120);
        for col in 0..10 {
            assert_eq!(
                at(&term, 0, col).as_deref(),
                Some("https://dest.test/x"),
                "{col}"
            );
        }
    }

    /// A concealed OSC 8 label (SGR 8 inside the link) paints nothing
    /// where it sits: the user presses a cell that shows blank, so its
    /// destination never opens — the rule the plain-text side already
    /// follows, where a concealed cell never joins a token. The visible
    /// cells of a partly concealed label still open: the user sees what
    /// they press there.
    #[test]
    fn a_concealed_osc_8_label_opens_nothing() {
        let term = terminal(
            "\x1b]8;;https://dest.test/x\x1b\\\x1b[8mhidden\x1b[28m\x1b]8;;\x1b\\",
            120,
        );
        for col in 0..6 {
            assert_eq!(at(&term, 0, col), None, "{col}");
        }
        // A space beside the concealed run paints nothing either: the
        // whole label shows an empty stretch, so the space the user can
        // press opens nothing, exactly like the concealed cells do.
        let term = terminal(
            "\x1b]8;;https://dest.test/x\x1b\\ \x1b[8mhidden\x1b[28m\x1b]8;;\x1b\\",
            120,
        );
        for col in 0..7 {
            assert_eq!(at(&term, 0, col), None, "{col}");
        }
        let term = terminal(
            "\x1b]8;;https://dest.test/x\x1b\\vi\x1b[8msible\x1b[28m\x1b]8;;\x1b\\",
            120,
        );
        for col in 0..7 {
            let expected = (col < 2).then_some("https://dest.test/x");
            assert_eq!(at(&term, 0, col).as_deref(), expected, "{col}");
        }
    }

    /// Two adjacent labels with the same destination but different OSC 8
    /// ids are two links, not one: the run a press scans is the stretch
    /// of cells carrying this very link — its id and destination — so a
    /// blank label beside a visible one never borrows its text, and only
    /// the visible one opens.
    #[test]
    fn adjacent_labels_with_the_same_destination_and_other_ids_stay_separate() {
        let destination = "https://dest.test/x";
        let screen = format!(
            "\x1b]8;id=one;{destination}\x1b\\Go\x1b]8;;\x1b\\\
             \x1b]8;id=two;{destination}\x1b\\   \x1b]8;;\x1b\\"
        );
        let term = terminal(&screen, 120);
        for col in 0..2 {
            assert_eq!(at(&term, 0, col).as_deref(), Some(destination), "{col}");
        }
        for col in 2..5 {
            assert_eq!(at(&term, 0, col), None, "{col}");
        }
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

    /// The rows a wrapped token hands the pane's painted check: a token
    /// that starts at column 0 carries the row above — whose last cell
    /// says where it starts — and one that ends at a wrapping row's
    /// right edge carries the row below, while the token's own first row
    /// stays unwidened for the incoming-wrap boundary; a token touching
    /// no boundary compares its own row alone.
    #[test]
    fn wrapped_token_rows_widen_to_the_delimiter_rows() {
        let url = "https://example.test/x";
        // Row 0 ends in the space the URL starts from at row 1's column
        // 0, and the URL fills row 1's right edge, wrapping into row 2.
        let term = terminal(
            &format!("{} {url} end", "a".repeat(url.len() - 1)),
            url.len(),
        );
        for col in [0, url.len() - 1] {
            assert_eq!(rows(&term, 1, col), Some((0, 2, 1)), "{col}");
        }
        assert_eq!(at(&term, 1, 0).as_deref(), Some(url));
        // A URL whole on one row of an unwrapped line compares that row
        // alone, in the span and in its own first row.
        let text = format!("see {url} end");
        let term = terminal(&text, 120);
        for col in 0..text.len() {
            let expected = (4..4 + url.len()).contains(&col).then_some((0, 0, 0));
            assert_eq!(rows(&term, 0, col), expected, "{col}");
        }
    }
}
