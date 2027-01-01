//! Song search on the external player: the field above the queue and, while
//! a search is open, its results in the queue's place, each to play now or
//! add to the queue. Clearing the field (× or Escape) brings the queue back.

use crate::shared::button::ActionButton;
use gentle_core::external_player::{SEARCH_TIMEOUT, Searching};
use gentle_core::text::elapsed_clock;
use gpui_kit::assets::IconName;
use gpui_kit::component::input::Input;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{Music, queue, remote};
use crate::shared::language;
use crate::shared::ui;

impl Music {
    /// Enter or ↵: ask the player for the songs the field names.
    pub(super) fn submit_search(&mut self, cx: &mut Context<Self>) {
        let query = self.search.read(cx).value();
        let Some(external) = &mut self.external else {
            return;
        };
        if !external.connected() {
            return;
        }
        let Some(run) = external.search(&query) else {
            return;
        };
        let timeout = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SEARCH_TIMEOUT).await;
            let _ = this.update(cx, |this, cx| {
                if let Some(external) = &mut this.external
                    && external.search_expired(run)
                {
                    this.fetch_covers(cx);
                    cx.notify();
                }
            });
        });
        external.wait_for_search(timeout);
        self.results_scroll.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
    }

    /// The field was edited: an empty one is back to the queue.
    pub(super) fn search_edited(&mut self, cx: &mut Context<Self>) {
        if self.search.read(cx).value().trim().is_empty() {
            self.close_search(cx);
        } else {
            cx.notify();
        }
    }

    fn close_search(&mut self, cx: &mut Context<Self>) {
        if let Some(external) = &mut self.external {
            external.close_search();
        }
        cx.notify();
    }

    fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search
            .update(cx, |search, cx| search.set_value("", window, cx));
        self.close_search(cx);
    }

    pub(super) fn render_search(&self, cx: &mut Context<Self>) -> Div {
        let typed = !self.search.read(cx).value().is_empty();
        ui::field()
            .child(Icon::new(IconName::Search).small().text_color(ui::faint()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&self.search).appearance(false).small()),
            )
            .when(typed, |d| {
                d.child(
                    ActionButton::new("music-search-clear")
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::X))
                        .tooltip(language::text(cx, "music.external.search.clear_tip"))
                        .on_click(cx.listener(|this, _, window, cx| this.clear_search(window, cx))),
                )
            })
            .child(
                ui::key_button("music-search-send", "↵")
                    .aria_label(language::text(cx, "music.external.search.send_tip"))
                    .on_click(cx.listener(|this, _, _, cx| this.submit_search(cx)))
                    .test_support(),
            )
    }

    /// The open search's results, in the queue's place; `None` while there
    /// is no search.
    pub(super) fn render_results(
        &self,
        external: &remote::Remote,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let line = |key: &'static str, color: Hsla| {
            div()
                .text_xs()
                .text_color(color)
                .child(language::text(cx, key))
        };
        let section = v_flex().gap_1();
        Some(match external.searching() {
            Searching::Closed => return None,
            Searching::Loading => section.child(
                h_flex()
                    .gap_2()
                    .child(Spinner::new().xsmall().color(ui::accent_icon()))
                    .child(line("music.external.search.loading", ui::muted())),
            ),
            Searching::Failed => section.child(line("music.external.search.failed", ui::danger())),
            Searching::Results([]) => {
                section.child(line("music.external.search.nothing", ui::muted()))
            }
            Searching::Results(found) => {
                let count = found.len();
                let list = uniform_list(
                    "music-results",
                    count,
                    cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                        range
                            .filter_map(|index| this.render_result(index, cx))
                            .collect()
                    }),
                )
                .track_scroll(&self.results_scroll)
                .size_full();
                section
                    .child(ui::section_label(format!(
                        "{} · {count}",
                        language::text(cx, "music.external.search.results")
                    )))
                    .child(
                        div()
                            .relative()
                            .w_full()
                            .h(queue::list_height(count, window))
                            .child(list)
                            .vertical_scrollbar(&self.results_scroll),
                    )
            }
        })
    }

    fn render_result(&self, index: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let external = self.external.as_ref()?;
        let Searching::Results(found) = external.searching() else {
            return None;
        };
        let track = &found.get(index)?.track;
        let detail = [
            track.artist_line(),
            found[index].duration.map(elapsed_clock).unwrap_or_default(),
        ]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
        let added = external.added(&track.id);
        let add_tip = if added {
            "music.external.search.added"
        } else {
            "music.external.search.add_tip"
        };
        let id = track.id.clone();
        let (row, play, add) = (id.clone(), id.clone(), id);
        Some(
            ui::option_row(("music-result", index), false)
                .h(rems(queue::ROW / 16.))
                .py_0()
                .px_2()
                .gap_2()
                .items_center()
                .aria_label(format!("{} — {detail}", track.title))
                .child(queue::row_cover(external.cover(track.thumbnail.as_deref())))
                .child(queue::row_text(track.title.clone(), detail, false))
                .child(
                    ActionButton::new(("music-result-play", index))
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::Play))
                        .tooltip(language::text(cx, "music.external.search.play_tip"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            // Not a pick of the row too.
                            cx.stop_propagation();
                            this.play_result(index, &play, cx);
                        })),
                )
                .child(
                    ActionButton::new(("music-result-add", index))
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(if added {
                            IconName::Check
                        } else {
                            IconName::ListPlus
                        }))
                        .tooltip(language::text(cx, add_tip))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.add_result(index, &add, cx);
                        })),
                )
                .on_click(cx.listener(move |this, _, _, cx| this.play_result(index, &row, cx)))
                .test_support()
                .into_any_element(),
        )
    }

    fn play_result(&mut self, index: usize, id: &str, cx: &mut Context<Self>) {
        if let Some(external) = &mut self.external {
            external.play_result(index, id);
            cx.notify();
        }
    }

    fn add_result(&mut self, index: usize, id: &str, cx: &mut Context<Self>) {
        if let Some(external) = &mut self.external {
            external.add_result(index, id);
            cx.notify();
        }
    }
}
