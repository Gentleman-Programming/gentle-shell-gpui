//! The composer's visual rows: which row the painted caret sits on, and
//! which rows let ↑/↓ recall prompt history instead of moving the caret.
//! A draft that wraps by width has more visual rows than logical lines; the
//! guard measures the rows the user sees, not the newline count (#599).

/// The visual row of a caret painted at `caret_top` inside text starting at
/// `text_top`, with rows `line_height` tall. The caret is drawn a little
/// inside its row, so whole rows below the text top count it. `None` when
/// the geometry cannot say: no positive row height, or a caret above the
/// text.
pub fn row_from_bounds(caret_top: f32, text_top: f32, line_height: f32) -> Option<usize> {
    if line_height <= 0. || caret_top < text_top {
        return None;
    }
    Some(((caret_top - text_top) / line_height).floor() as usize)
}

/// Whether ↑/↓ may recall history with the caret on visual `row` of `rows`:
/// ↑ only from the first row, ↓ only from the last and only while browsing
/// the recalled prompts. Rows in between move the caret as usual.
pub fn permits_recall(row: usize, rows: usize, up: bool, browsing: bool) -> bool {
    if up {
        row == 0
    } else {
        browsing && rows > 0 && row == rows - 1
    }
}

/// The row to guard on when the caret's offset sits on a soft-wrap boundary:
/// one offset shared by the end of one visual row and the start of the next.
/// The display map opens the next row (`row`); a caret painted on either
/// side decides which row the user sees. A painted row elsewhere is stale
/// and ignored.
pub fn wrap_boundary_row(row: usize, painted: Option<usize>) -> usize {
    match painted {
        Some(p) if p == row || p + 1 == row => p,
        _ => row,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_painted_caret_row_counts_whole_rows_below_the_text_top() {
        // The caret is centered in its row: a small offset inside the row.
        assert_eq!(row_from_bounds(101.5, 100., 20.), Some(0));
        assert_eq!(row_from_bounds(121.5, 100., 20.), Some(1));
        assert_eq!(row_from_bounds(140., 100., 20.), Some(2));
        assert_eq!(row_from_bounds(100., 100., 20.), Some(0));
        assert_eq!(row_from_bounds(99., 100., 20.), None, "above the text");
        assert_eq!(row_from_bounds(100., 100., 0.), None, "no row height");
        assert_eq!(row_from_bounds(100., 100., -5.), None);
    }

    #[test]
    fn only_the_first_row_recalls_older_and_the_last_newer() {
        assert!(permits_recall(0, 3, true, false));
        assert!(!permits_recall(1, 3, true, false));
        assert!(!permits_recall(2, 3, true, true));
        assert!(permits_recall(2, 3, false, true));
        assert!(
            !permits_recall(2, 3, false, false),
            "the draft's last row edits text"
        );
        assert!(!permits_recall(1, 3, false, true));
        // A single row is both first and last.
        assert!(permits_recall(0, 1, true, false));
        assert!(permits_recall(0, 1, false, true));
        assert!(!permits_recall(0, 1, false, false));
        // Nothing laid out yet: no rows, no recall.
        assert!(!permits_recall(0, 0, false, true));
    }

    #[test]
    fn a_wrap_boundary_takes_the_painted_side_when_it_is_one_of_the_two() {
        assert_eq!(
            wrap_boundary_row(1, Some(0)),
            0,
            "drawn at the end of the row above"
        );
        assert_eq!(
            wrap_boundary_row(1, Some(1)),
            1,
            "drawn at the start of this row"
        );
        assert_eq!(wrap_boundary_row(1, Some(5)), 1, "a stale painted row");
        assert_eq!(wrap_boundary_row(1, None), 1);
        assert_eq!(wrap_boundary_row(0, Some(0)), 0);
    }
}
