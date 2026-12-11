//! Fence-safe chunking of oversized Markdown prose blocks so the app can
//! virtualize very long assistant answers across multiple list rows.

use std::ops::Range;

use super::{fence, fence_run, line_spans};

/// Threshold above which a settled assistant text block is split across
/// multiple virtualized list rows so scrolling and redraws stay bounded.
pub const CHUNK_MIN_BYTES: usize = 8_192;
pub const CHUNK_MIN_LINES: usize = 120;
const CHUNK_MAX_BYTES: usize = 4_096;
const CHUNK_MAX_LINES: usize = 80;
/// Lookahead lines to prefer a blank-line paragraph break when chunking.
const CHUNK_PARAGRAPH_SLACK: usize = 20;

/// Split an oversized Markdown text block into disjoint byte ranges at newline
/// boundaries outside fenced code blocks. Returns an empty vec when the text
/// fits in one normal row or cannot be split safely.
pub fn split_large_text(text: &str) -> Vec<Range<usize>> {
    if text.len() <= CHUNK_MIN_BYTES && text.lines().count() <= CHUNK_MIN_LINES {
        return Vec::new();
    }
    let mut ranges = Vec::new();
    let mut chunk_start = 0usize;
    let mut chunk_lines = 0usize;
    let mut open_fence: Option<(char, usize)> = None;

    for (start, raw_line) in line_spans(text) {
        let line_end = start + raw_line.len();
        let trimmed = raw_line.trim_end_matches(['\r', '\n']);

        match open_fence {
            None => {
                if let Some((ch, run, _)) = fence(raw_line) {
                    open_fence = Some((ch, run));
                }
            }
            Some((fch, flen)) => {
                if fence_run(raw_line).is_some_and(|(ch, run, rest)| {
                    ch == fch && run >= flen && rest.trim().is_empty()
                }) {
                    open_fence = None;
                }
            }
        }

        chunk_lines += 1;
        let chunk_bytes = line_end - chunk_start;
        let over_target = chunk_lines >= CHUNK_MAX_LINES || chunk_bytes >= CHUNK_MAX_BYTES;
        let over_hard = chunk_lines >= CHUNK_MAX_LINES + CHUNK_PARAGRAPH_SLACK
            || chunk_bytes >= CHUNK_MAX_BYTES + 1024;
        if open_fence.is_none()
            && line_end < text.len()
            && ((over_target && trimmed.trim().is_empty()) || over_hard)
        {
            ranges.push(chunk_start..line_end);
            chunk_start = line_end;
            chunk_lines = 0;
        }
    }

    if chunk_start < text.len() {
        ranges.push(chunk_start..text.len());
    }
    if ranges.len() <= 1 {
        Vec::new()
    } else {
        ranges
    }
}

#[cfg(test)]
mod tests {
    use super::split_large_text;

    #[test]
    fn short_text_stays_unsplit() {
        assert!(split_large_text("short message\n").is_empty());
    }

    #[test]
    fn oversized_short_lines_split_losslessly() {
        let short_lines = "Now.\nGo.\nEmit.\n".repeat(4667);
        let chunks = split_large_text(&short_lines);
        assert!(chunks.len() > 100, "got {} chunks", chunks.len());
        let rebuilt: String = chunks.iter().map(|r| &short_lines[r.clone()]).collect();
        assert_eq!(rebuilt, short_lines);
    }

    #[test]
    fn fenced_code_block_is_never_split_mid_fence() {
        let mut fenced = String::from("```rust\n");
        for i in 0..160 {
            fenced.push_str(&format!("let x_{i} = {i};\n"));
        }
        fenced.push_str("```\n\n");
        for i in 0..150 {
            fenced.push_str(&format!("prose line {i}\n"));
        }
        let chunks = split_large_text(&fenced);
        assert!(chunks.len() >= 2);
        let first = &fenced[chunks[0].clone()];
        assert!(first.starts_with("```rust\n"));
        assert!(
            first.contains("\n```\n"),
            "code fence must stay closed inside the same chunk"
        );
    }
}
