//! Cutting a very long answer into pieces the conversation can lay out one
//! at a time. A piece renders on its own, so a cut only falls where both
//! sides read the same apart as together.

use std::ops::Range;

use markdown::mdast::Node;

/// Below this an answer renders whole (see [`cost`]).
const SLICE_MIN: usize = 12_288;
/// What a slice aims for.
const SLICE_TARGET: usize = 6_144;
/// How much is parsed at a time: the parser takes more than twice as long
/// for twice the lines.
const WINDOW: usize = 4 * SLICE_TARGET;
/// How far to look for the end of one block before leaving the text whole:
/// the search would take longer than it saves.
const WINDOW_MAX: usize = 4 * WINDOW;
/// A line costs its layout, however few its characters.
const LINE_COST: usize = 32;

/// One piece of a long Markdown text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slice {
    /// Its bytes in the source. The slices are contiguous and cover it.
    pub range: Range<usize>,
    /// It starts inside the paragraph the slice before it ends with.
    pub continues: bool,
}

/// About how much `text` takes to lay out, in characters of prose.
fn cost(text: &str) -> usize {
    text.len() + LINE_COST * text.bytes().filter(|&b| b == b'\n').count()
}

/// The end of the first lines of `text` that cost at least `budget`.
fn lines_worth(text: &str, budget: usize) -> usize {
    let mut spent = 0;
    let mut end = 0;
    for line in text.split_inclusive('\n') {
        if spent >= budget {
            break;
        }
        spent += cost(line);
        end += line.len();
    }
    end
}

/// Cut `source` between its top-level blocks, and a paragraph too long for
/// one slice at its own line breaks. Empty when it is short enough to render
/// whole, or when it can't be cut without changing how it reads: a part of
/// it is defined or closed in another (link definitions, footnotes, `<div>`),
/// or one list, table, quote or code block takes most of it.
pub fn slice_source(source: &str) -> Vec<Slice> {
    if cost(source) < SLICE_MIN {
        return Vec::new();
    }
    let mut slices: Vec<Slice> = Vec::new();
    let mut open = Slice {
        range: 0..0,
        continues: false,
    };
    let mut window = WINDOW;
    loop {
        let start = open.range.start;
        let end = start + lines_worth(&source[start..], window);
        let Some(cuts) = window_cuts(&source[start..end], &source[end..]) else {
            return Vec::new();
        };
        for (at, continues) in cuts {
            let at = start + at;
            if cost(&source[open.range.start..at]) >= SLICE_TARGET {
                open.range.end = at;
                slices.push(open);
                open = Slice {
                    range: at..at,
                    continues,
                };
            }
        }
        if end == source.len() {
            break;
        }
        if open.range.start > start {
            window = WINDOW;
        } else if window < WINDOW_MAX {
            // One block fills the window: look further for its end.
            window *= 2;
        } else {
            return Vec::new();
        }
    }
    if slices.is_empty() {
        return slices;
    }
    open.range.end = source.len();
    slices.push(open);
    slices
}

/// Where `text` can be cut, in order, and whether each cut is inside a
/// paragraph. `text` starts at a cut and ends with a line, not always with
/// a block: its last one may go on in the `rest` of the source. `None` when
/// the source can't be cut anywhere.
fn window_cuts(text: &str, rest: &str) -> Option<Vec<(usize, bool)>> {
    let root = markdown::to_mdast(text, &markdown::ParseOptions::gfm()).ok()?;
    let blocks = root.children()?;
    let mut cuts = Vec::new();
    for (ix, block) in blocks.iter().enumerate() {
        if spans_blocks(block) {
            return None;
        }
        let position = block.position()?;
        let (start, end) = (position.start.offset, position.end.offset);
        // From the start of its line: the indentation belongs to the block.
        let line = text[..start].rfind('\n').map_or(0, |at| at + 1);
        if line > 0 {
            cuts.push((line, false));
        }
        if let Node::Paragraph(paragraph) = block
            && cost(&text[start..end]) >= SLICE_MIN
        {
            let complete = rest.is_empty() || ix + 1 < blocks.len();
            if complete || !underlined(rest) {
                let breaks = line_breaks(text, &paragraph.children, complete);
                cuts.extend(breaks.into_iter().map(|at| (at, true)));
            }
        }
    }
    Some(cuts)
}

/// Whether the paragraph that goes on in `rest` turns out to be a heading:
/// it has an underline further down, before anything ends it.
fn underlined(rest: &str) -> bool {
    // A line that starts with a letter never ends a paragraph. Without them
    // there is little left to parse, and it reads the same.
    let mut lines = String::from("x\n");
    // Only spaces and tabs make a blank line: other white space is text.
    let blank = [' ', '\t'];
    let text = |line: &&str| !line.trim_matches(blank).is_empty();
    for line in rest.lines().take_while(text) {
        if line.trim_start().starts_with(char::is_alphabetic) {
            continue;
        }
        lines.push_str(line);
        lines.push('\n');
        // The first one decides: what comes after it is another block.
        let mark = line.trim_matches(blank);
        let indented = line.starts_with("    ") || line.trim_end().contains('\t');
        if !indented && (mark.bytes().all(|b| b == b'=') || mark.bytes().all(|b| b == b'-')) {
            let root = markdown::to_mdast(&lines, &markdown::ParseOptions::gfm());
            return root.is_ok_and(|root| {
                let first = root.children().and_then(|blocks| blocks.first());
                matches!(first, Some(Node::Heading(_)))
            });
        }
    }
    false
}

/// Whether `node` ties its document's blocks together: what it defines is
/// used in others, or it opens or closes a `<div>` around them. References
/// alone don't: without a definition they are plain text.
fn spans_blocks(node: &Node) -> bool {
    match node {
        Node::Definition(_) | Node::FootnoteDefinition(_) => true,
        Node::Html(html) => {
            let html = html.value.to_ascii_lowercase();
            html.contains("<div") || html.contains("</div")
        }
        _ => node
            .children()
            .is_some_and(|children| children.iter().any(spans_blocks)),
    }
}

/// Where the lines of a paragraph start that still read as its text when
/// they come first: breaks in its plain text (not inside emphasis, a link or
/// a code span), before a line that starts with a letter. In a paragraph
/// that isn't `complete`, up to the first mark that could still open one of
/// those and close after what is parsed.
fn line_breaks(text: &str, children: &[Node], complete: bool) -> Vec<usize> {
    let mut breaks = Vec::new();
    for child in children {
        let (Node::Text(_), Some(position)) = (child, child.position()) else {
            continue;
        };
        for at in position.start.offset..position.end.offset {
            match text.as_bytes()[at] {
                b'\n' if text[at + 1..].starts_with(char::is_alphabetic) => breaks.push(at + 1),
                b'*' | b'_' | b'~' | b'`' | b'[' | b'<' if !complete => return breaks,
                _ => {}
            }
        }
    }
    breaks
}
