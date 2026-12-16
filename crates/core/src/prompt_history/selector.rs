//! The selector's state over the drained prompts, as the extension's
//! (`index.ts`): the lazy window of records the list may show, the query
//! inside that window, the selection, the preview's scroll and the scope.
//! The panel counts, grows and pages the same way.

use super::picker::{self, PromptRecord};

/// Which prompts are listed: the folder's own, or every folder's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Project,
    Global,
}

/// One step of a movement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    Up,
    Down,
}

/// What the title line counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Counts {
    /// The selected row, counted from one; none when nothing is listed.
    pub position: usize,
    /// The rows the query leaves inside the loaded window.
    pub matched: usize,
    /// The records loaded so far.
    pub loaded: usize,
    /// Every record of the scope.
    pub total: usize,
}

/// One row to draw.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Row<'a> {
    pub index: usize,
    pub record: &'a PromptRecord,
    pub selected: bool,
}

/// The selection over one scope's drained prompts.
#[derive(Debug, Clone, PartialEq)]
pub struct Selector {
    records: Vec<PromptRecord>,
    matches: Vec<PromptRecord>,
    scope: Scope,
    query: String,
    selected: usize,
    loaded: usize,
    preview_offset: usize,
}

impl Selector {
    /// A selector over the drained `records` of `scope`, its first batch
    /// loaded.
    pub fn new(records: Vec<PromptRecord>, scope: Scope) -> Self {
        let loaded = picker::initial_loaded_count(records.len(), picker::INITIAL_BATCH);
        let mut selector = Self {
            records,
            matches: Vec::new(),
            scope,
            query: String::new(),
            selected: 0,
            loaded,
            preview_offset: 0,
        };
        selector.filtered();
        selector
    }

    /// The scope listed.
    pub fn scope(&self) -> Scope {
        self.scope
    }

    /// The scope a Tab press asks for.
    pub fn other_scope(&self) -> Scope {
        match self.scope {
            Scope::Project => Scope::Global,
            Scope::Global => Scope::Project,
        }
    }

    /// Show the other scope's drained `records`, keeping the query; a
    /// selector is not switched while that drain is blocked.
    pub fn switch_scope(&mut self, scope: Scope, records: Vec<PromptRecord>) {
        self.scope = scope;
        self.loaded = picker::initial_loaded_count(records.len(), picker::INITIAL_BATCH);
        self.records = records;
        self.selected = 0;
        self.filtered();
    }

    /// Type or erase in the search well: the selection returns to the
    /// first row, and a query that says something loads the whole store.
    pub fn set_query(&mut self, query: impl Into<String>) {
        self.query = query.into();
        self.selected = 0;
        self.filtered();
    }

    /// The query as typed.
    pub fn query(&self) -> &str {
        &self.query
    }

    /// Move the selection one row, wrapping at both ends. The window grows
    /// by a batch before a move down reaches its last rows, and after a
    /// move up lands on them.
    pub fn move_selection(&mut self, way: Way) {
        match way {
            Way::Up => {
                self.selected = picker::wrap_selected_index(self.selected, self.matches.len(), -1);
                self.grow();
            }
            Way::Down => {
                self.grow();
                self.selected = picker::wrap_selected_index(self.selected, self.matches.len(), 1);
            }
        }
        self.preview_offset = 0;
    }

    /// Page the list by a page of rows and stop at its ends; paging down
    /// first grows the window to the row paged to.
    pub fn page(&mut self, way: Way) {
        let step = match way {
            Way::Up => -(picker::PAGE as isize),
            Way::Down => {
                let target = self.selected.saturating_add(picker::PAGE);
                let loaded = picker::loaded_count_for_target(
                    self.loaded,
                    self.records.len(),
                    target,
                    picker::BATCH_SIZE,
                );
                if loaded != self.loaded {
                    self.loaded = loaded;
                    self.filtered();
                }
                picker::PAGE as isize
            }
        };
        self.selected = picker::page_selected_index(self.selected, self.matches.len(), step);
        self.preview_offset = 0;
    }

    /// The first row.
    pub fn first(&mut self) {
        if self.matches.is_empty() {
            return;
        }
        self.selected = 0;
        self.preview_offset = 0;
    }

    /// The last row, after loading every record.
    pub fn last(&mut self) {
        if self.loaded < self.records.len() {
            self.loaded = self.records.len();
            self.filtered();
        }
        if self.matches.is_empty() {
            return;
        }
        self.selected = self.matches.len() - 1;
        self.preview_offset = 0;
    }

    /// Scroll the preview of the selected prompt by `lines` lines, or by a
    /// page of its `viewport` rows, never past its `total_lines`.
    pub fn scroll_preview(&mut self, lines: isize, total_lines: usize, viewport: usize) {
        let next = (self.preview_offset as isize + lines).max(0) as usize;
        self.preview_offset = picker::clamp_preview_offset(next, total_lines, viewport);
    }

    /// The preview's first shown line.
    pub fn preview_offset(&self) -> usize {
        self.preview_offset
    }

    /// The selected prompt.
    pub fn selected(&self) -> Option<&PromptRecord> {
        self.matches.get(self.selected)
    }

    /// The rows to draw, in order.
    pub fn rows(&self) -> impl Iterator<Item = Row<'_>> + '_ {
        self.matches.iter().enumerate().map(|(index, record)| Row {
            index,
            record,
            selected: index == self.selected,
        })
    }

    /// The prompt whose text is `text` left the store: it leaves the list
    /// too, the selection stays on its row, and the window keeps its
    /// length while rows remain to fill it.
    pub fn remove_text(&mut self, text: &str) {
        let gone_at = self.matches.iter().position(|record| record.text == text);
        let before = self.records.len();
        self.records.retain(|record| record.text != text);
        if self.records.len() == before {
            return;
        }
        if let Some(gone_at) = gone_at
            && gone_at < self.selected
        {
            self.selected -= 1;
        }
        self.loaded = picker::loaded_count_after_delete(self.loaded, self.records.len());
        self.filtered();
    }

    /// The title line's counts.
    pub fn counts(&self) -> Counts {
        Counts {
            position: if self.matches.is_empty() {
                0
            } else {
                self.selected + 1
            },
            matched: self.matches.len(),
            loaded: self.loaded,
            total: self.records.len(),
        }
    }

    /// The rows the query leaves inside the loaded window; a query that
    /// says something has loaded the whole store first.
    fn filtered(&mut self) {
        self.loaded = picker::loaded_count_for_query(self.loaded, self.records.len(), &self.query);
        self.matches = picker::filter_prompts(&self.records[..self.loaded], &self.query)
            .into_iter()
            .cloned()
            .collect();
        self.selected = picker::clamp_selected_index(self.selected, self.matches.len());
        self.preview_offset = 0;
    }

    /// Load another batch while the cursor sits in the last rows of the window.
    fn grow(&mut self) {
        if picker::should_grow_window(
            self.selected,
            self.loaded,
            self.records.len(),
            picker::PRELOAD_BUFFER,
        ) {
            self.loaded =
                picker::next_loaded_count(self.loaded, self.records.len(), picker::BATCH_SIZE);
            self.filtered();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn records(count: usize) -> Vec<PromptRecord> {
        (0..count)
            .map(|n| PromptRecord::new(format!("prompt {n}")))
            .collect()
    }

    fn text(selector: &Selector) -> String {
        selector
            .selected()
            .map(|row| row.text.clone())
            .unwrap_or_default()
    }

    #[test]
    fn a_selector_opens_with_its_first_batch_loaded() {
        let selector = Selector::new(records(25), Scope::Project);
        assert_eq!(
            selector.counts(),
            Counts {
                position: 1,
                matched: 10,
                loaded: 10,
                total: 25
            }
        );
        assert_eq!(text(&selector), "prompt 0");
        assert_eq!(selector.rows().count(), 10);
        assert!(selector.rows().all(|row| row.selected == (row.index == 0)));
    }

    #[test]
    fn a_small_store_opens_whole_and_an_empty_one_lists_nothing() {
        let selector = Selector::new(records(4), Scope::Project);
        assert_eq!(
            selector.counts(),
            Counts {
                position: 1,
                matched: 4,
                loaded: 4,
                total: 4
            }
        );
        let empty = Selector::new(Vec::new(), Scope::Global);
        assert_eq!(
            empty.counts(),
            Counts {
                position: 0,
                matched: 0,
                loaded: 0,
                total: 0
            }
        );
        assert!(empty.selected().is_none());
        assert_eq!(empty.scope(), Scope::Global);
    }

    #[test]
    fn a_query_loads_the_whole_store_and_an_emptied_query_keeps_it_loaded() {
        let mut selector = Selector::new(records(25), Scope::Project);
        selector.set_query("  PROMPT 2 ");
        assert_eq!(
            selector.counts(),
            Counts {
                position: 1,
                matched: 7,
                loaded: 25,
                total: 25
            }
        );
        let listed: Vec<String> = selector.rows().map(|row| row.record.text.clone()).collect();
        assert_eq!(listed[0], "prompt 2");
        assert_eq!(
            listed[1], "prompt 12",
            "every word of the query must appear"
        );
        assert_eq!(listed[6], "prompt 24");
        assert_eq!(selector.query(), "  PROMPT 2 ");
        selector.set_query("   ");
        assert_eq!(
            selector.counts(),
            Counts {
                position: 1,
                matched: 25,
                loaded: 25,
                total: 25
            }
        );
    }

    #[test]
    fn moving_down_grows_the_window_just_before_the_cursor_reaches_its_end() {
        let mut selector = Selector::new(records(25), Scope::Project);
        for _ in 0..7 {
            selector.move_selection(Way::Down);
        }
        assert_eq!(
            selector.counts(),
            Counts {
                position: 8,
                matched: 10,
                loaded: 10,
                total: 25
            }
        );
        selector.move_selection(Way::Down);
        assert_eq!(
            selector.counts(),
            Counts {
                position: 9,
                matched: 20,
                loaded: 20,
                total: 25
            },
            "the eighth move down loads a second batch first"
        );
        for _ in 0..12 {
            selector.move_selection(Way::Down);
        }
        assert_eq!(
            selector.counts(),
            Counts {
                position: 21,
                matched: 25,
                loaded: 25,
                total: 25
            }
        );
    }

    #[test]
    fn moving_down_wraps_to_the_first_row_once_every_row_is_loaded() {
        let mut selector = Selector::new(records(12), Scope::Project);
        for _ in 0..10 {
            selector.move_selection(Way::Down);
        }
        assert_eq!(
            selector.counts(),
            Counts {
                position: 11,
                matched: 12,
                loaded: 12,
                total: 12
            }
        );
        for _ in 0..2 {
            selector.move_selection(Way::Down);
        }
        assert_eq!(selector.counts().position, 1);
    }

    #[test]
    fn moving_up_wraps_to_the_last_loaded_row_then_loads_another_batch() {
        let mut selector = Selector::new(records(25), Scope::Project);
        selector.move_selection(Way::Up);
        assert_eq!(
            selector.counts(),
            Counts {
                position: 10,
                matched: 20,
                loaded: 20,
                total: 25
            }
        );
        assert_eq!(text(&selector), "prompt 9");
    }

    #[test]
    fn paging_down_grows_the_window_to_the_row_paged_to_and_paging_stops_at_the_ends() {
        let mut selector = Selector::new(records(45), Scope::Project);
        selector.page(Way::Down);
        assert_eq!(
            selector.counts(),
            Counts {
                position: 11,
                matched: 20,
                loaded: 20,
                total: 45
            }
        );
        selector.page(Way::Down);
        assert_eq!(
            selector.counts(),
            Counts {
                position: 21,
                matched: 30,
                loaded: 30,
                total: 45
            }
        );
        selector.page(Way::Down);
        assert_eq!(
            selector.counts(),
            Counts {
                position: 31,
                matched: 40,
                loaded: 40,
                total: 45
            }
        );
        selector.page(Way::Down);
        selector.page(Way::Down);
        assert_eq!(
            selector.counts(),
            Counts {
                position: 45,
                matched: 45,
                loaded: 45,
                total: 45
            }
        );
        selector.page(Way::Up);
        selector.page(Way::Up);
        assert_eq!(selector.counts().position, 25);
        for _ in 0..5 {
            selector.page(Way::Up);
        }
        assert_eq!(selector.counts().position, 1);
    }

    #[test]
    fn end_loads_everything_before_its_jump_and_home_selects_the_first_row() {
        let mut selector = Selector::new(records(25), Scope::Project);
        selector.last();
        assert_eq!(
            selector.counts(),
            Counts {
                position: 25,
                matched: 25,
                loaded: 25,
                total: 25
            }
        );
        assert_eq!(text(&selector), "prompt 24");
        selector.first();
        assert_eq!(selector.counts().position, 1);
        assert_eq!(selector.counts().loaded, 25, "the window never shrinks");
    }

    #[test]
    fn a_new_query_returns_the_selection_to_the_first_match() {
        let mut selector = Selector::new(records(25), Scope::Project);
        selector.move_selection(Way::Down);
        selector.move_selection(Way::Down);
        selector.set_query("prompt 1");
        assert_eq!(
            selector.counts(),
            Counts {
                position: 1,
                matched: 12,
                loaded: 25,
                total: 25
            }
        );
    }

    #[test]
    fn the_preview_scrolls_by_lines_or_by_its_height_never_past_its_text() {
        let mut selector = Selector::new(records(5), Scope::Project);
        selector.scroll_preview(1, 30, 10);
        assert_eq!(selector.preview_offset(), 1);
        selector.scroll_preview(-1, 30, 10);
        selector.scroll_preview(-4, 30, 10);
        assert_eq!(selector.preview_offset(), 0);
        selector.scroll_preview(10, 30, 10);
        assert_eq!(selector.preview_offset(), 10);
        selector.scroll_preview(10, 30, 10);
        selector.scroll_preview(10, 30, 10);
        assert_eq!(selector.preview_offset(), 20, "the last lines stay in view");
        selector.scroll_preview(-5, 30, 10);
        assert_eq!(selector.preview_offset(), 15);
        selector.move_selection(Way::Down);
        assert_eq!(
            selector.preview_offset(),
            0,
            "a new selection shows its first lines"
        );
        selector.scroll_preview(3, 4, 10);
        assert_eq!(
            selector.preview_offset(),
            0,
            "a prompt shorter than the viewport starts at its first line"
        );
    }

    #[test]
    fn switching_scope_starts_over_the_other_records_and_keeps_the_query() {
        let mut selector = Selector::new(records(25), Scope::Project);
        selector.set_query("prompt 2");
        selector.move_selection(Way::Down);
        assert_eq!(selector.other_scope(), Scope::Global);
        selector.switch_scope(Scope::Global, records(8));
        assert_eq!(selector.scope(), Scope::Global);
        assert_eq!(selector.query(), "prompt 2");
        assert_eq!(
            selector.counts(),
            Counts {
                position: 1,
                matched: 1,
                loaded: 8,
                total: 8
            }
        );
        selector.switch_scope(Scope::Project, records(25));
        assert_eq!(selector.other_scope(), Scope::Global);
    }

    #[test]
    fn a_deleted_prompt_leaves_the_list_and_the_next_row_takes_its_place() {
        let mut selector = Selector::new(records(25), Scope::Project);
        for _ in 0..3 {
            selector.move_selection(Way::Down);
        }

        let prompt = text(&selector);
        selector.remove_text(&prompt);

        let counts = selector.counts();
        assert_eq!(
            (counts.position, counts.matched, counts.loaded, counts.total),
            (4, 10, 10, 24)
        );
        assert_eq!(text(&selector), "prompt 4");
        for _ in 0..26 {
            let prompt = text(&selector);
            selector.remove_text(&prompt);
        }
    }

    #[test]
    fn removing_a_prompt_by_text_leaves_the_selection_on_its_row() {
        let mut selector = Selector::new(records(25), Scope::Project);
        for _ in 0..3 {
            selector.move_selection(Way::Down);
        }

        selector.remove_text("prompt 1");

        let counts = selector.counts();
        assert_eq!(
            (counts.position, counts.matched, counts.loaded, counts.total),
            (3, 10, 10, 24),
            "a row before the selected one leaves: the selection stays on its prompt"
        );
        assert_eq!(text(&selector), "prompt 3");
        selector.remove_text("never sent");
        assert_eq!(
            selector.counts().total,
            24,
            "an absent prompt changes nothing"
        );

        selector.remove_text("prompt 3");

        assert_eq!(text(&selector), "prompt 4");
        assert_eq!(selector.counts().position, 3);
        for prompt in 2..25 {
            selector.remove_text(&format!("prompt {prompt}"));
        }
        assert_eq!(
            (
                selector.counts().position,
                selector.counts().matched,
                selector.counts().total
            ),
            (1, 1, 1),
            "the selection clamps to the last row left"
        );
        assert_eq!(text(&selector), "prompt 0");
    }
}
