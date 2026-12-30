//! Where a very long answer is cut so each piece renders on its own.

use gentle_core::markdown::{Slice, slice_source};

/// The slices put back together are the source, byte for byte.
fn assert_rebuilds(source: &str, slices: &[Slice]) {
    let rebuilt: String = slices.iter().map(|s| &source[s.range.clone()]).collect();
    assert_eq!(rebuilt, source);
}

fn paragraphs(count: usize) -> String {
    (0..count)
        .map(|i| format!("Paragraph {i} says something of an ordinary length for prose.\n\n"))
        .collect()
}

#[test]
fn an_ordinary_answer_is_not_cut() {
    assert!(slice_source("").is_empty());
    assert!(slice_source(&paragraphs(40)).is_empty());
}

#[test]
fn a_long_answer_is_cut_between_its_blocks() {
    let source = paragraphs(1000);
    let slices = slice_source(&source);
    assert!(slices.len() > 5, "{} slices", slices.len());
    assert_rebuilds(&source, &slices);
    for slice in &slices {
        assert!(!slice.continues);
        assert!(source[slice.range.clone()].starts_with("Paragraph "));
        assert!(slice.range.len() < 12_000, "{:?}", slice.range);
    }
}

#[test]
fn many_short_paragraphs_weigh_more_than_their_bytes() {
    // The message that froze the conversation: few bytes, thousands of lines.
    let source = "Now.\n\nGo.\n\nEmit.\n\n".repeat(1800);
    let slices = slice_source(&source);
    assert_rebuilds(&source, &slices);
    let longest = slices
        .iter()
        .map(|s| source[s.range.clone()].lines().count())
        .max();
    assert!(longest.is_some_and(|lines| lines < 250), "{longest:?}");
}

#[test]
fn a_huge_paragraph_is_cut_at_its_line_breaks() {
    let source = "a line of one endless paragraph\n".repeat(2500);
    let slices = slice_source(&source);
    assert!(slices.len() > 5);
    assert_rebuilds(&source, &slices);
    assert!(!slices[0].continues);
    assert!(slices[1..].iter().all(|s| s.continues));
}

#[test]
fn a_paragraph_is_never_cut_where_the_next_line_would_read_as_something_else() {
    // Inside the paragraph these lines are plain text; first in a slice they
    // would be a numbered list and an indented code block.
    for lines in [
        "text\n2. not a list item here\n",
        "text\n      deeply indented\n",
    ] {
        let source = lines.repeat(2500);
        let slices = slice_source(&source);
        assert!(slices.len() > 5);
        assert_rebuilds(&source, &slices);
        for slice in slices.iter().skip(1) {
            let text = &source[slice.range.clone()];
            assert!(text.starts_with("text\n"), "{:?}", &text[..12]);
        }
    }
}

#[test]
fn emphasis_that_spans_lines_stays_in_one_slice() {
    let source = format!("**{}end**\n", "bold words on this line\n".repeat(2500));
    assert!(slice_source(&source).is_empty());
}

#[test]
fn lists_tables_quotes_and_code_stay_whole() {
    let filler = paragraphs(400);
    let blocks = [
        format!("1. first\n{}", "1. next item\n".repeat(900)),
        format!("| a | b |\n| --- | --- |\n{}", "| 1 | 2 |\n".repeat(900)),
        "> quoted words\n>\n> more of it\n".repeat(400),
        format!("```rust\n{}```\n", "let x = 1;\n\n".repeat(900)),
    ];
    for block in blocks {
        let source = format!("{filler}{block}\n{filler}");
        let slices = slice_source(&source);
        assert!(slices.len() > 2);
        assert_rebuilds(&source, &slices);
        let (start, end) = (filler.len(), filler.len() + block.trim_end().len());
        for slice in &slices {
            let cut = slice.range.start;
            assert!(cut <= start || cut >= end, "cut at {cut} in {start}..{end}");
        }
    }
}

#[test]
fn emphasis_far_into_a_huge_paragraph_is_never_cut() {
    let words = "plain words on this line\n".repeat(1000);
    let bold = format!("**{}**", words.trim_end());
    let source = format!("{words}{bold} and\n{words}");
    let slices = slice_source(&source);
    assert!(slices.len() > 5);
    assert_rebuilds(&source, &slices);
    let inside = words.len() + 1..words.len() + bold.len();
    for slice in &slices {
        assert!(!inside.contains(&slice.range.start), "{:?}", slice.range);
    }
}

#[test]
fn one_endless_block_leaves_the_answer_whole() {
    let table = format!("| a |\n| - |\n{}", "| 1 |\n".repeat(4000));
    let source = format!("{}{table}", paragraphs(200));
    assert!(slice_source(&source).is_empty());
}

/// The message is parsed a stretch at a time; its cuts are still between
/// the blocks the whole message has.
#[test]
fn cuts_are_where_the_whole_text_has_its_blocks() {
    let unit = "## Title\n\nSome *prose* here\nover two lines.\n\n- one\n\n  more of one\n- two\n\n\
                > quote\nlazy line\n\n```sh\n# not a title\n\nls\n```\n\n| a |\n| - |\n| 1 |\n\n\
                    indented code\n\nSetext\n===\n\n<br>\n\n";
    let source = unit.repeat(400);
    let whole = markdown::to_mdast(&source, &markdown::ParseOptions::gfm()).unwrap();
    let starts: std::collections::HashSet<usize> = whole
        .children()
        .unwrap()
        .iter()
        .map(|block| block.position().unwrap().start.offset)
        .map(|at| source[..at].rfind('\n').map_or(0, |at| at + 1))
        .collect();
    let slices = slice_source(&source);
    assert!(slices.len() > 10);
    assert_rebuilds(&source, &slices);
    for slice in &slices {
        assert!(!slice.continues && starts.contains(&slice.range.start));
    }
}

/// Tags a model leaks into its text are blocks of their own.
#[test]
fn stray_tags_do_not_keep_an_answer_whole() {
    let long = paragraphs(500);
    let source = format!("{long}<assistant channel=\"x\">\n{{\"code\": 1}}\n\n{long}");
    let slices = slice_source(&source);
    assert!(slices.len() > 5);
    assert_rebuilds(&source, &slices);
}

#[test]
fn an_answer_whose_parts_refer_to_each_other_is_not_cut() {
    let long = paragraphs(1000);
    for tail in [
        "See [the docs][d].\n\n[d]: https://example.com\n",
        "A claim.[^1]\n\n[^1]: Its source.\n",
        "<div align=\"center\">\n\ncentered\n\n</div>\n",
    ] {
        assert!(slice_source(&format!("{long}{tail}")).is_empty(), "{tail}");
    }
}

#[test]
fn cuts_fall_on_character_boundaries_and_keep_windows_line_ends() {
    let source = "Párrafo con acentos, ñ y 漢字.\r\n\r\n".repeat(1500);
    let slices = slice_source(&source);
    assert!(slices.len() > 2);
    assert_rebuilds(&source, &slices);
    assert!(
        slices
            .iter()
            .all(|s| source[s.range.clone()].starts_with("Párrafo"))
    );
}

/// Its underline can be far below what is parsed at a time: until then it
/// looks like a paragraph.
#[test]
fn a_huge_underlined_heading_is_never_cut() {
    let title = "words of one title line\n".repeat(1000);
    // A line with only a no-break space is text: it doesn't end the title.
    for underline in ["===", "  ---  ", "\u{a0}\n==="] {
        let source = format!("{title}{underline}\n\n{}", paragraphs(500));
        let slices = slice_source(&source);
        assert_rebuilds(&source, &slices);
        for slice in &slices {
            assert!(slice.range.start == 0 || slice.range.start >= title.len());
        }
    }
    // The same lines with no underline are a paragraph, and are cut.
    assert!(slice_source(&title).len() > 3);
}

/// A line of dashes past the paragraph's end is not its underline.
#[test]
fn dashes_after_a_huge_paragraph_do_not_keep_it_whole() {
    let paragraph = "a line of one endless paragraph\n".repeat(2500);
    for next in [
        "```text\n---\n```\n",
        "- item\n---\n",
        "> quote\n---\n",
        "# Title\nmore\n===\n",
        "***\n---\n",
    ] {
        let source = format!("{paragraph}{next}");
        let slices = slice_source(&source);
        assert!(slices.len() > 5, "{next:?}: {} slices", slices.len());
        assert_rebuilds(&source, &slices);
    }
    // These lines do not end it, so what follows still underlines it.
    for next in ["#tag\n---\n", "2. two\nmore\n===\n", "    ---\n===\n"] {
        let slices = slice_source(&format!("{paragraph}{next}"));
        assert!(slices.is_empty(), "{next:?}: {} slices", slices.len());
    }
}
