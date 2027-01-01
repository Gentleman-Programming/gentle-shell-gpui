//! The external player's queue: compact rows with the current piece marked;
//! a click plays one, its × takes it out.

use std::path::Path;
use std::sync::Arc;

use crate::shared::button::ActionButton;
use gpui_kit::assets::IconName;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{Icon, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{Music, remote};
use crate::shared::language;
use crate::shared::ui;

/// A row's height and its cover's side, at 100 %.
pub(super) const ROW: f32 = 40.;
const COVER: f32 = 28.;
/// Rows seen at once; a short window shows fewer, one at least.
const ROWS: f32 = 6.;
/// What the window keeps for the rest of ♪ and the title bar, in rems.
const ABOVE: f32 = 22.;

/// The height of a list of `count` rows, as far as the window has room.
pub(super) fn list_height(count: usize, window: &Window) -> Pixels {
    let rem = window.rem_size();
    let row = rem * (ROW / 16.);
    let room = window.viewport_size().height - rem * ABOVE;
    fit(row, count, room)
}

fn fit(row: Pixels, count: usize, room: Pixels) -> Pixels {
    (row * count as f32).min(room.min(row * ROWS).max(row))
}

/// A row's small cover, or the note icon while there is none.
pub(super) fn row_cover(cover: Option<Arc<Path>>) -> Div {
    let note = || {
        Icon::new(IconName::Music)
            .size(rems(12. / 16.))
            .into_any_element()
    };
    div()
        .size(rems(COVER / 16.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded_md()
        .bg(ui::well())
        .text_color(ui::faint())
        .child(match cover {
            Some(path) => img(path)
                .size_full()
                .rounded_md()
                .with_fallback(note)
                .into_any_element(),
            None => note(),
        })
}

/// A row's title over its detail, the `current` piece's marked.
pub(super) fn row_text(title: String, detail: String, current: bool) -> Div {
    v_flex()
        .flex_1()
        .min_w_0()
        .child(
            div()
                .text_size(rems(12.5 / 16.))
                .truncate()
                .when(current, |d| {
                    d.text_color(ui::petal()).font_weight(FontWeight::SEMIBOLD)
                })
                .child(title),
        )
        .child(
            div()
                .text_size(rems(11. / 16.))
                .text_color(ui::muted())
                .truncate()
                .child(detail),
        )
}

impl Music {
    pub(super) fn render_queue(
        &self,
        external: &remote::Remote,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let count = external.snapshot().queue.len();
        if !external.connected() || count == 0 {
            return None;
        }
        let height = list_height(count, window);
        let list = uniform_list(
            "music-queue",
            count,
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                range
                    .filter_map(|index| this.render_queued(index, cx))
                    .collect()
            }),
        )
        .track_scroll(&self.queue_scroll)
        .size_full();
        Some(
            v_flex()
                .gap_1()
                .child(ui::section_label(format!(
                    "{} · {count}",
                    language::text(cx, "music.external.queue")
                )))
                .child(
                    div()
                        .relative()
                        .w_full()
                        .h(height)
                        .child(list)
                        .vertical_scrollbar(&self.queue_scroll),
                ),
        )
    }

    fn render_queued(&self, index: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let external = self.external.as_ref()?;
        let track = external.snapshot().queue.get(index)?;
        let current = index == external.snapshot().position;
        let cover = external.cover(track.thumbnail.as_deref());
        let artists = track.artist_line();
        let label = format!("{} — {artists}", track.title);
        let title = track.title.clone();
        let (play, remove) = (track.id.clone(), track.id.clone());
        Some(
            ui::option_row(("music-queued", index), current)
                .h(rems(ROW / 16.))
                .py_0()
                .px_2()
                .gap_2()
                .items_center()
                .aria_label(label)
                .child(row_cover(cover))
                .child(row_text(title, artists, current))
                .map(|d| {
                    if current {
                        // It is playing: nothing to pick or take out.
                        return d.cursor_default();
                    }
                    d.on_click(
                        cx.listener(move |this, _, _, _| this.external_play_at(index, &play)),
                    )
                    .child(
                        ActionButton::new(("music-unqueue", index))
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::X))
                            .tooltip(language::text(cx, "music.external.remove_tip"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                // Not a pick of the row too.
                                cx.stop_propagation();
                                this.external_remove_at(index, &remove);
                            })),
                    )
                })
                .test_support()
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::px;

    use super::fit;

    #[test]
    fn a_short_window_gets_fewer_rows_down_to_one() {
        let row = px(40.);
        for (count, room, height) in [
            (10, 400., 240.),
            (10, 90., 90.),
            (10, -20., 40.),
            (2, 400., 80.),
            (0, -20., 0.),
        ] {
            assert_eq!(fit(row, count, px(room)), px(height), "{count} in {room}");
        }
    }
}
