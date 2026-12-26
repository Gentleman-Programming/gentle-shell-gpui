//! Find in the conversation (S3): the find bar over the transcript, every
//! match of its query in the messages, the list scrolled to the current one
//! and the matches highlighted in the answers drawn on screen.
//!
//! Rows off screen are not rendered, so matches come from the transcript's
//! own text and cover the whole conversation. Highlights paint in the
//! answers' Markdown views ([`TextViewState`]) as they exist and in the open
//! thoughts as they draw; a message you sent and a notice only scroll into
//! view.

use std::collections::HashMap;
use std::ops::Range;

use gentle_core::find::Cursor;
use gentle_core::transcript::{Block, Item, steps};
use gpui_kit::base::text::{RangeHighlight, RenderedText};
use gpui_kit::component::text::TextViewState;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::super::SessionView;
use super::transcript_list::GroupRow;
use super::{THINKING, fold_key, thought_live};
use crate::shared::find_bar::{FindBar, FindEvent, FindInView};
use crate::shared::ui;

/// One match: the item, the block of it (an answer's text block; 0
/// otherwise) and the byte range in that block's text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::features::session) struct Match {
    pub(in crate::features::session) item: usize,
    pub(in crate::features::session) block: usize,
    pub(in crate::features::session) range: Range<usize>,
}

/// The text each block of `item` shows, as find searches it: what you
/// typed (attached files show as cards), an answer's text blocks and, while
/// `thinking` shows, its thoughts (trimmed, as drawn), a notice. Steps are
/// not searched.
fn searchable(item: &Item, thinking: bool) -> Vec<(usize, &str)> {
    match item {
        Item::User { text, .. } => vec![(0, gentle_core::attachments::typed(text))],
        Item::Assistant { blocks, .. } => blocks
            .iter()
            .enumerate()
            .filter_map(|(ix, block)| match block {
                Block::Text(text) => Some((ix, text.as_str())),
                Block::Thinking(text) if thinking => Some((ix, text.trim())),
                _ => None,
            })
            .collect(),
        Item::Notice { text, .. } => vec![(0, text.as_str())],
        _ => Vec::new(),
    }
}

/// Every match of `query` in `items`, the first of which is item `from`,
/// in conversation order; its thoughts too when `thinking` shows.
pub(in crate::features::session) fn conversation_matches(
    items: &[Item],
    from: usize,
    query: &str,
    thinking: bool,
) -> Vec<Match> {
    let mut found = Vec::new();
    if query.is_empty() {
        return found;
    }
    let matcher = gentle_core::find::Matcher::new(query);
    for (item, entry) in (from..).zip(items) {
        for (block, text) in searchable(entry, thinking) {
            found.extend(matcher.matches(text).into_iter().map(|range| Match {
                item,
                block,
                range,
            }));
        }
    }
    found
}

/// The conversation's find bar and what it found.
pub(in crate::features::session) struct Find {
    pub(in crate::features::session) bar: Entity<FindBar>,
    pub(in crate::features::session) open: bool,
    query: String,
    pub(in crate::features::session) matches: Vec<Match>,
    pub(in crate::features::session) cursor: Cursor,
    /// Bumped whenever the matches or the current one change: highlights
    /// set for an older one are set again.
    generation: u64,
    /// The highlights set per answer block: the text they were set on and
    /// for which generation.
    painted: HashMap<(usize, usize), (RenderedText, u64)>,
    /// The current match's block, to scroll to its line once its text is
    /// laid out.
    reveal: Option<(usize, usize)>,
    _events: Subscription,
}

impl SessionView {
    /// ⌘F / Ctrl+F: open the find bar, or give it the keyboard again, with
    /// its query selected.
    pub(in crate::features::session) fn find_in_view(
        &mut self,
        _: &FindInView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A surface in the conversation's place hides the bar (see render).
        if self.genui.expanded().is_some() {
            return;
        }
        if self.find.is_none() {
            let bar = cx.new(|cx| FindBar::new(window, cx));
            let events = cx.subscribe_in(&bar, window, |this, _, event, window, cx| {
                this.on_find_event(event, window, cx)
            });
            self.find = Some(Find {
                bar,
                open: false,
                query: String::new(),
                matches: Vec::new(),
                cursor: Cursor::default(),
                generation: 0,
                painted: HashMap::new(),
                reveal: None,
                _events: events,
            });
        }
        let Some(find) = self.find.as_mut() else {
            return;
        };
        let bar = find.bar.clone();
        if !std::mem::replace(&mut find.open, true) {
            // Reopened: its last query finds again.
            let query = bar.read(cx).query(cx);
            self.search(query, cx);
        }
        bar.update(cx, |bar, cx| bar.focus(window, cx));
        cx.notify();
    }

    fn on_find_event(&mut self, event: &FindEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            FindEvent::Query(query) => self.search(query.clone(), cx),
            FindEvent::Next => self.step_find(Cursor::next, cx),
            FindEvent::Previous => self.step_find(Cursor::previous, cx),
            FindEvent::Close => self.close_find(window, cx),
        }
    }

    /// Find `query` in the whole conversation and go to its first match.
    fn search(&mut self, query: String, cx: &mut Context<Self>) {
        let Some(find) = self.find.as_mut() else {
            return;
        };
        find.matches =
            conversation_matches(&self.transcript.items, 0, &query, self.list.thinking());
        find.cursor = Cursor::new(find.matches.len());
        find.query = query;
        self.go_to_match(cx);
    }

    fn step_find(&mut self, step: fn(Cursor) -> Cursor, cx: &mut Context<Self>) {
        let Some(find) = self.find.as_mut() else {
            return;
        };
        find.cursor = step(find.cursor);
        self.go_to_match(cx);
    }

    /// Show the current match: the bar's count, the list scrolled to its
    /// item and the highlights painted again.
    fn go_to_match(&mut self, cx: &mut Context<Self>) {
        let Some(find) = self.find.as_mut() else {
            return;
        };
        find.generation += 1;
        let cursor = find.cursor;
        find.bar.update(cx, |bar, cx| bar.set_count(cursor, cx));
        let current = cursor.index().map(|ix| find.matches[ix].clone());
        find.reveal = current.as_ref().map(|m| (m.item, m.block));
        if let Some(found) = current {
            self.unfold_match(&found, cx);
            // Its answer's Markdown, to paint and reveal in right away.
            self.ensure_markdown(found.item, cx);
            self.live.glide = None;
            self.list.state().scroll_to(ListOffset {
                item_ix: found.item + 1,
                offset_in_item: px(0.),
            });
        }
        self.paint_find(cx);
        cx.notify();
    }

    /// Unfold what hides `found`: the run of steps its item is in and, for a
    /// match in a thought, the thought.
    fn unfold_match(&mut self, found: &Match, cx: &mut Context<Self>) {
        if matches!(
            self.list.group(found.item),
            Some(GroupRow::Summary | GroupRow::Hidden)
        ) && let Some(run) = steps::step_run(
            &self.transcript.items,
            found.item,
            self.list.thinking(),
            self.list.running(),
        ) {
            self.toggle_group(run.start, cx);
        }
        if let Some(Item::Assistant {
            blocks, streaming, ..
        }) = self.transcript.items.get(found.item)
            && matches!(blocks.get(found.block), Some(Block::Thinking(_)))
            && !self.thought_open(
                found.item,
                found.block,
                thought_live(blocks, *streaming, found.block),
            )
        {
            self.toggle(fold_key(found.item, found.block, THINKING), cx);
        }
    }

    /// The thought `text` of block `block` of item `item` with its matches
    /// highlighted; the current one, just moved to, scrolls into view.
    pub(super) fn found_in_thought(
        &self,
        item: usize,
        block: usize,
        text: SharedString,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(find) = self.find.as_ref() else {
            return text.into_any_element();
        };
        let key = (item, block);
        let first = find.matches.partition_point(|m| (m.item, m.block) < key);
        let current = find.cursor.index();
        let mut reveal = None;
        let highlights: Vec<_> = (first..)
            .zip(&find.matches[first..])
            .take_while(|(_, m)| (m.item, m.block) == key)
            .map(|(n, m)| {
                if Some(n) == current && find.reveal == Some(key) {
                    reveal = Some(m.range.start);
                }
                let style = HighlightStyle {
                    background_color: Some(match_color(Some(n) == current)),
                    ..Default::default()
                };
                (m.range.clone(), style)
            })
            .collect();
        if highlights.is_empty() {
            return text.into_any_element();
        }
        let text = StyledText::new(text).with_highlights(highlights);
        let layout = text.layout().clone();
        let view = cx.weak_entity();
        div()
            .relative()
            .child(text)
            // After the text, whose lines are placed by then.
            .when_some(reveal, |this, start| {
                this.child(
                    canvas(
                        move |_, window, cx| {
                            if let Some(origin) = layout.position_for_index(start) {
                                window.request_autoscroll(Bounds::new(
                                    origin,
                                    size(px(1.), layout.line_height()),
                                ));
                            }
                            let _ = view.update(cx, |this, _| {
                                if let Some(find) = this.find.as_mut() {
                                    find.reveal = None;
                                }
                            });
                        },
                        |_, _, _, _| {},
                    )
                    .absolute(),
                )
            })
            .into_any_element()
    }

    /// Escape or the close button: hide the bar, clear the highlights and
    /// give the keyboard back to the composer.
    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(find) = self.find.as_mut() else {
            return;
        };
        find.open = false;
        find.matches.clear();
        find.cursor = Cursor::default();
        find.reveal = None;
        find.generation += 1;
        self.paint_find(cx);
        self.focus_composer(window, cx);
        cx.notify();
    }

    /// The transcript changed from item `from` on (`reset`: all of it): find
    /// the query again there, keeping the current match where it can.
    pub(super) fn refresh_find(&mut self, from: usize, reset: bool, cx: &mut Context<Self>) {
        let Some(find) = self.find.as_mut().filter(|find| find.open) else {
            return;
        };
        if reset {
            // Their Markdown views are gone with the old transcript.
            find.painted.clear();
            find.reveal = None;
        }
        let mut matches = find.matches.clone();
        matches.retain(|m| m.item < from);
        matches.extend(conversation_matches(
            self.transcript.items.get(from..).unwrap_or_default(),
            from,
            &find.query,
            self.list.thinking(),
        ));
        if matches == find.matches {
            return;
        }
        find.matches = matches;
        let count = find.matches.len();
        find.cursor = Cursor {
            current: find.cursor.current.min(count.saturating_sub(1)),
            count,
        };
        find.generation += 1;
        let cursor = find.cursor;
        find.bar.update(cx, |bar, cx| bar.set_count(cursor, cx));
    }

    /// Paint the matches in the answers' Markdown views that exist, the
    /// current one stronger, and scroll to its line once its text is laid
    /// out; clear the highlights of views no longer matched. Views whose
    /// text was laid out again since get theirs set again.
    pub(super) fn paint_find(&mut self, cx: &mut Context<Self>) {
        let Self {
            find,
            markdown,
            transcript,
            ..
        } = self;
        let Some(find) = find.as_mut() else {
            return;
        };
        let generation = find.generation;
        let current = find.cursor.index();
        let mut ix = 0;
        while ix < find.matches.len() {
            let key = (find.matches[ix].item, find.matches[ix].block);
            let end = ix
                + find.matches[ix..]
                    .iter()
                    .take_while(|m| (m.item, m.block) == key)
                    .count();
            let block = ix..end;
            ix = end;
            let Some((state, ..)) = markdown.get(&key) else {
                continue;
            };
            let rendered = state.read(cx).rendered_text();
            if find.painted.get(&key) == Some(&(rendered.clone(), generation)) {
                continue;
            }
            let source = match transcript.items.get(key.0) {
                Some(Item::Assistant { blocks, .. }) => match blocks.get(key.1) {
                    Some(Block::Text(text)) => text.as_str(),
                    _ => continue,
                },
                _ => continue,
            };
            // The view shows other text (its Markdown not laid out yet, a
            // diagram drawn): nothing to paint until it does.
            let laid_out = rendered.source() == source;
            let mut reveal = None;
            let highlights: Vec<RangeHighlight> = if laid_out {
                block
                    .filter_map(|n| {
                        let range = rendered.range_for_source(find.matches[n].range.clone())?;
                        if Some(n) == current {
                            reveal = Some(range.clone());
                        }
                        Some(RangeHighlight::new(range, match_color(Some(n) == current)))
                    })
                    .collect()
            } else {
                Vec::new()
            };
            let reveal = reveal.filter(|_| find.reveal == Some(key));
            if reveal.is_some() {
                find.reveal = None;
            }
            paint(state, highlights, reveal, cx);
            find.painted.insert(key, (rendered, generation));
        }
        // Painted for an older generation and not matched now: clear.
        find.painted.retain(|key, (_, painted)| {
            if *painted == generation {
                return true;
            }
            if let Some((state, ..)) = markdown.get(key) {
                state.update(cx, |state, cx| state.clear_range_highlights(cx));
            }
            false
        });
    }
}

/// A match's background, the current one stronger.
fn match_color(current: bool) -> Hsla {
    ui::petal().opacity(if current { 0.55 } else { 0.22 })
}

fn paint(
    state: &Entity<TextViewState>,
    highlights: Vec<RangeHighlight>,
    reveal: Option<Range<usize>>,
    cx: &mut App,
) {
    state.update(cx, |state, cx| {
        // Ranges come from this view's own rendered text: valid for it.
        let _ = state.set_range_highlights(highlights, cx);
        if let Some(range) = reveal {
            let _ = state.reveal_range(range, cx);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::{Match, conversation_matches};
    use gentle_core::transcript::{Block, Item, NoticeLevel};

    fn answer(blocks: Vec<Block>) -> Item {
        Item::Assistant {
            blocks,
            streaming: false,
            error: None,
        }
    }

    #[test]
    fn matches_cover_messages_answers_and_notices_in_order() {
        let items = vec![
            Item::User {
                text: "Find the Needle".into(),
                images: Vec::new(),
            },
            answer(vec![
                Block::Thinking("\n needle in thought".into()),
                Block::ToolCall,
                Block::Text("a needle, another NEEDLE".into()),
            ]),
            Item::Shell {
                command: "echo needle".into(),
                output: "needle".into(),
                exit_code: Some(0),
                running: false,
            },
            Item::Notice {
                level: NoticeLevel::Info,
                text: "needle".into(),
            },
        ];
        let at = |item, block, range| Match { item, block, range };
        assert_eq!(
            conversation_matches(&items, 0, "needle", true),
            vec![
                at(0, 0, 9..15),
                // Counted in the thought as drawn, trimmed.
                at(1, 0, 0..6),
                at(1, 2, 2..8),
                at(1, 2, 18..24),
                at(3, 0, 0..6),
            ]
        );
        // With thinking hidden its thoughts are not searched.
        assert_eq!(conversation_matches(&items, 0, "thought", true).len(), 1);
        assert!(conversation_matches(&items, 0, "thought", false).is_empty());
        // Items after `from` are numbered from it.
        assert_eq!(
            conversation_matches(&items[3..], 3, "needle", true),
            vec![at(3, 0, 0..6)]
        );
        assert!(conversation_matches(&items, 0, "", true).is_empty());
    }

    #[test]
    fn a_message_is_searched_without_its_attached_files_block() {
        let items = vec![Item::User {
            text: "look here\n\nAttached files:\n- /tmp/here.rs".into(),
            images: Vec::new(),
        }];
        assert_eq!(conversation_matches(&items, 0, "here", true).len(), 1);
    }
}
