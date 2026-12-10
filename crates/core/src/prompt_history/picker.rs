//! The selector's pure rules over the drained prompts: the record it
//! shows, its filter, the selection, the preview's scroll and the lazy
//! window the extension loads the list in. The rules are the extension's
//! (`selector-helpers.ts`), so the panel counts and pages the same way.

use super::identity;

/// The most prompts a filter returns.
pub const MAX_RESULTS: usize = 10_000;
/// Rows loaded when the panel opens; a small store opens fully loaded.
pub const INITIAL_BATCH: usize = 10;
/// Rows each growth step loads.
pub const BATCH_SIZE: usize = 10;
/// The window grows while the cursor sits this close to its last loaded row.
pub const PRELOAD_BUFFER: usize = 3;
/// Rows a page step moves.
pub const PAGE: usize = 10;

/// Where a prompt came from: the store, or a session transcript through the seed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Editor,
    Session,
}

/// One prompt as the selector lists it.
#[derive(Debug, Clone, PartialEq)]
pub struct PromptRecord {
    pub text: String,
    /// The prompt lowercased: what the filter searches.
    pub search_text: String,
    pub source: Option<Source>,
    /// When it was captured, in epoch milliseconds.
    pub ts: Option<f64>,
}

impl PromptRecord {
    pub fn new(text: impl Into<String>) -> Self {
        let text = text.into();
        let search_text = text.to_lowercase();
        Self {
            text,
            search_text,
            source: None,
            ts: None,
        }
    }

    pub fn captured(text: impl Into<String>, source: Source, ts: Option<f64>) -> Self {
        let mut record = Self::new(text);
        record.source = Some(source);
        record.ts = ts;
        record
    }
}

/// The prompts that match `query`: every word must appear, in any case.
pub fn filter_prompts<'a>(records: &'a [PromptRecord], query: &str) -> Vec<&'a PromptRecord> {
    let trimmed = identity::trim(query);
    if trimmed.is_empty() {
        return records.iter().take(MAX_RESULTS).collect();
    }
    let lowered = trimmed.to_lowercase();
    let words: Vec<&str> = lowered
        .split(identity::is_space)
        .filter(|word| !word.is_empty())
        .collect();
    records
        .iter()
        .filter(|record| words.iter().all(|word| record.search_text.contains(*word)))
        .take(MAX_RESULTS)
        .collect()
}

/// The selection can only sit on an existing row.
pub fn clamp_selected_index(selected: usize, total: usize) -> usize {
    selected.min(total.saturating_sub(1))
}

/// The selection after a move of `delta` rows; it stops at the ends, which
/// is what the page steps do.
pub fn move_selected_index(selected: usize, total: usize, delta: isize) -> usize {
    if total == 0 {
        return 0;
    }
    let next = selected as isize + delta;
    clamp_selected_index(next.clamp(0, total as isize - 1) as usize, total)
}

/// The selection after a move of `delta` rows that wraps at both ends, as
/// the prompt history's up and down arrows do.
pub fn wrap_selected_index(selected: usize, total: usize, delta: isize) -> usize {
    if total == 0 {
        return 0;
    }
    (selected as isize + delta).rem_euclid(total as isize) as usize
}

/// The selection after a page step of `rows`, down or up.
pub fn page_selected_index(selected: usize, total: usize, rows: isize) -> usize {
    move_selected_index(selected, total, rows)
}

/// The preview's first shown line: it never scrolls past its text.
pub fn clamp_preview_offset(offset: usize, total_lines: usize, viewport_rows: usize) -> usize {
    offset.min(total_lines.saturating_sub(viewport_rows))
}

/// Rows shown when the panel opens: one batch, or the whole small store.
pub fn initial_loaded_count(total: usize, initial_batch: usize) -> usize {
    initial_batch.min(total)
}

/// Whether another batch loads: rows remain and the cursor is within the
/// last `preload_buffer` loaded rows.
pub fn should_grow_window(
    selected: usize,
    loaded: usize,
    total: usize,
    preload_buffer: usize,
) -> bool {
    loaded < total && selected + preload_buffer >= loaded
}

/// One growth step: at least one row more, never past the end.
pub fn next_loaded_count(loaded: usize, total: usize, batch: usize) -> usize {
    loaded.saturating_add(batch.max(1)).min(total)
}

/// Rows needed for the cursor to reach `target`: whole batches until it is covered.
pub fn loaded_count_for_target(loaded: usize, total: usize, target: usize, batch: usize) -> usize {
    let mut next = loaded;
    while next <= target && next < total {
        next = next_loaded_count(next, total, batch);
    }
    next
}

/// The window after a loaded row was deleted: one row backfilled while
/// unloaded rows remain, so the list keeps its length; a real shrink at the end.
pub fn loaded_count_after_delete(loaded: usize, total_after: usize) -> usize {
    let decrement = loaded.saturating_sub(1);
    if decrement < total_after {
        (decrement + 1).min(total_after)
    } else {
        decrement
    }
}

/// A query searches the whole store; an empty one leaves the window as it is.
pub fn loaded_count_for_query(loaded: usize, total: usize, query: &str) -> usize {
    if identity::trim(query).is_empty() {
        loaded
    } else {
        total
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn records(prompts: &[&str]) -> Vec<PromptRecord> {
        prompts
            .iter()
            .map(|prompt| PromptRecord::new(*prompt))
            .collect()
    }

    fn texts(found: Vec<&PromptRecord>) -> Vec<&str> {
        found.iter().map(|record| record.text.as_str()).collect()
    }

    #[test]
    fn an_empty_query_returns_every_prompt_in_order() {
        let all = records(&["one", "two", "three"]);
        assert_eq!(texts(filter_prompts(&all, "  ")), ["one", "two", "three"]);
    }

    #[test]
    fn every_word_must_appear_whatever_the_case() {
        let all = records(&[
            "Fix the flaky test",
            "another prompt",
            "fix formatting",
            "test it",
        ]);
        assert_eq!(
            texts(filter_prompts(&all, " FIX tEsT ")),
            ["Fix the flaky test"]
        );
        assert!(
            filter_prompts(&all, "fix it").is_empty(),
            "both words, somewhere in the prompt"
        );
        assert_eq!(
            texts(filter_prompts(&all, "fix")),
            ["Fix the flaky test", "fix formatting"]
        );
    }

    #[test]
    fn a_filter_returns_at_most_ten_thousand() {
        let all = records(&vec!["p"; MAX_RESULTS + 5]);
        assert_eq!(filter_prompts(&all, "").len(), MAX_RESULTS);
    }

    #[test]
    fn the_selection_and_its_pages_stop_at_the_ends() {
        assert_eq!(clamp_selected_index(7, 3), 2);
        assert_eq!(move_selected_index(0, 3, -1), 0);
        assert_eq!(move_selected_index(1, 3, 1), 2);
        assert_eq!(move_selected_index(2, 3, 1), 2);
        assert_eq!(
            move_selected_index(4, 0, 1),
            0,
            "an empty list keeps the cursor at 0"
        );
        assert_eq!(page_selected_index(2, 30, PAGE as isize), 12);
        assert_eq!(page_selected_index(12, 30, -(PAGE as isize)), 2);
        assert_eq!(page_selected_index(25, 30, PAGE as isize), 29);
        assert_eq!(page_selected_index(4, 30, -(PAGE as isize)), 0);
    }

    #[test]
    fn the_preview_scrolls_only_as_far_as_its_text() {
        assert_eq!(clamp_preview_offset(3, 40, 10), 3);
        assert_eq!(clamp_preview_offset(35, 40, 10), 30);
        assert_eq!(clamp_preview_offset(2, 8, 10), 0);
    }

    #[test]
    fn the_window_opens_with_one_batch_and_grows_near_its_end() {
        assert_eq!(initial_loaded_count(30, INITIAL_BATCH), 10);
        assert_eq!(
            initial_loaded_count(4, INITIAL_BATCH),
            4,
            "a small store opens fully loaded"
        );
        assert!(
            should_grow_window(7, 10, 30, PRELOAD_BUFFER),
            "three rows from the loaded end"
        );
        assert!(!should_grow_window(6, 10, 30, PRELOAD_BUFFER));
        assert!(
            !should_grow_window(9, 30, 30, PRELOAD_BUFFER),
            "nothing left to load"
        );
        assert_eq!(next_loaded_count(10, 30, BATCH_SIZE), 20);
        assert_eq!(next_loaded_count(25, 30, BATCH_SIZE), 30);
    }

    #[test]
    fn a_jump_down_loads_whole_batches_until_it_is_covered() {
        assert_eq!(loaded_count_for_target(10, 30, 25, BATCH_SIZE), 30);
        assert_eq!(loaded_count_for_target(10, 30, 12, BATCH_SIZE), 20);
        assert_eq!(
            loaded_count_for_target(20, 30, 5, BATCH_SIZE),
            20,
            "a covered target loads nothing"
        );
    }

    #[test]
    fn a_delete_backfills_the_window_while_rows_remain() {
        assert_eq!(loaded_count_after_delete(10, 29), 10);
        assert_eq!(
            loaded_count_after_delete(10, 9),
            9,
            "at exhaustion the window shrinks"
        );
    }

    #[test]
    fn a_query_sees_the_whole_store() {
        assert_eq!(loaded_count_for_query(10, 30, "fix"), 30);
        assert_eq!(loaded_count_for_query(10, 30, "   "), 10);
    }

    #[test]
    fn a_record_knows_where_it_came_from_and_when() {
        let plain = PromptRecord::new("Fix It");
        assert_eq!(plain.search_text, "fix it");
        assert_eq!((plain.source, plain.ts), (None, None));
        let captured = PromptRecord::captured("Fix It", Source::Editor, Some(5.0));
        assert_eq!(
            (captured.source, captured.ts),
            (Some(Source::Editor), Some(5.0))
        );
    }

    #[test]
    fn wrapping_moves_cross_both_ends_and_an_empty_list_stays_at_zero() {
        assert_eq!(wrap_selected_index(0, 10, -1), 9);
        assert_eq!(wrap_selected_index(9, 10, 1), 0);
        assert_eq!(wrap_selected_index(4, 10, 0), 4);
        assert_eq!(wrap_selected_index(3, 0, 1), 0);
    }
}
