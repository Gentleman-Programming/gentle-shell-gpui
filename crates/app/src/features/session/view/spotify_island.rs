//! The Spotify island: what Spotify plays, in a pill like the todo
//! island's, with previous, play/pause and next.

use std::time::Duration;

use gentle_core::spotify::Control;
use gpui_kit::assets::IconName;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::todo_island::{TODO_PILL, TODO_TOP, todo_left};
use crate::features::session::SessionView;
use crate::shared::ui;

/// The pill's width, px at 100 %, when the conversation has room for it.
const SPOTIFY_W: f32 = 300.;
/// Room between it and the todo island below it.
pub(super) const SPOTIFY_GAP: f32 = 8.;

/// Whether the Spotify island shows: Spotify has a track loaded.
pub(super) fn spotify_shown(cx: &App) -> bool {
    crate::features::spotify::entity(cx).is_some_and(|spotify| spotify.read(cx).now().is_some())
}

impl SessionView {
    /// The Spotify island: a pill at the top of the conversation, above the
    /// todo island when that one shows. It only exists while Spotify has a
    /// track loaded.
    pub(super) fn render_spotify_island(
        &self,
        rem_size: Pixels,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let spotify = crate::features::spotify::entity(cx)?;
        let now = spotify.read(cx).now()?.clone();
        let pane = self.pane_width.get() / f32::from(rems(1. / 16.).to_pixels(rem_size));
        let w = SPOTIFY_W.min(pane - 32.).max(0.);
        let left = todo_left(pane, w);
        let color = if now.playing {
            ui::success()
        } else {
            ui::muted()
        };

        let badge = div()
            .size(rems(22. / 16.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(rems(7. / 16.))
            .bg(color.opacity(0.14))
            .child(Icon::new(IconName::Music).xsmall().text_color(color));

        let track = h_flex()
            .flex_1()
            .min_w_0()
            .gap_1p5()
            .overflow_hidden()
            .child(
                div()
                    .min_w_0()
                    .flex_shrink(1.)
                    .truncate()
                    .text_size(rems(11.5 / 16.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(ui::fg())
                    .child(now.title.clone()),
            )
            .when(!now.artist.is_empty(), |row| {
                // Short names stay whole; long ones give the title room.
                row.child(
                    div()
                        .flex_shrink_0()
                        .max_w(rems(96. / 16.))
                        .truncate()
                        .text_size(rems(10.5 / 16.))
                        .text_color(ui::muted())
                        .child(now.artist.clone()),
                )
            });

        let control = |id: &'static str, icon: IconName, tip: &'static str, control: Control| {
            let spotify = spotify.clone();
            div()
                .id(id)
                .size(rems(22. / 16.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded_md()
                .text_color(ui::faint())
                .hover(|d| d.text_color(ui::fg()).bg(ui::surface_hover()))
                .child(Icon::new(icon).xsmall())
                .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                .on_click(move |_, _, cx| {
                    spotify.update(cx, |spotify, cx| spotify.press(control, cx));
                })
        };
        let (toggle_icon, toggle_tip) = if now.playing {
            (IconName::Pause, "Pause")
        } else {
            (IconName::Play, "Play")
        };

        let pill = h_flex()
            .size_full()
            .px(rems(12. / 16.))
            .gap_1p5()
            .items_center()
            .child(badge)
            .child(track)
            .child(spotify_bars(now.playing, color))
            .child(control(
                "spotify-island-previous",
                IconName::SkipBack,
                "Previous",
                Control::Previous,
            ))
            .child(control(
                "spotify-island-toggle",
                toggle_icon,
                toggle_tip,
                Control::PlayPause,
            ))
            .child(control(
                "spotify-island-next",
                IconName::SkipForward,
                "Next",
                Control::Next,
            ));

        Some(
            div()
                .absolute()
                .top(rems(TODO_TOP / 16.))
                .left(rems(left / 16.))
                .w(rems(w / 16.))
                .h(rems(TODO_PILL / 16.))
                .overflow_hidden()
                .rounded(rems(19. / 16.))
                .bg(ui::popover_bg())
                .border_1()
                .border_color(ui::border_strong().opacity(0.8))
                .occlude()
                .shadow(vec![
                    BoxShadow {
                        color: ui::backdrop().opacity(0.34),
                        offset: point(px(0.), px(10.)),
                        blur_radius: px(30.),
                        spread_radius: px(2.),
                        inset: false,
                    },
                    BoxShadow {
                        color: color.opacity(0.08),
                        offset: point(px(0.), px(0.)),
                        blur_radius: px(40.),
                        spread_radius: px(2.),
                        inset: false,
                    },
                ])
                .child(pill)
                // The conversation's live indicators don't show through it.
                .child(self.live_slots.cover())
                .into_any_element(),
        )
    }
}

/// The island's equalizer: the todo island's bars, bouncing while Spotify
/// plays and resting low while it's paused.
fn spotify_bars(playing: bool, color: Hsla) -> Div {
    const HEIGHTS: [f32; 5] = [8., 12., 9., 14., 11.];
    h_flex()
        .gap(px(2.))
        .items_center()
        .h(rems(14. / 16.))
        .children(HEIGHTS.iter().enumerate().map(|(i, &height)| {
            let bar = div().w(rems(3. / 16.)).rounded_full().bg(if playing {
                color
            } else {
                ui::border()
            });
            if playing {
                bar.with_animation(
                    ElementId::NamedInteger("spotify-island-bar".into(), i as u64),
                    Animation::new(Duration::from_millis(620 + i as u64 * 110)).repeat(),
                    move |bar, t| {
                        let wave = 0.5 + 0.5 * (std::f32::consts::TAU * t).sin();
                        bar.h(rems((4. + (height - 4.) * wave) / 16.))
                    },
                )
                .into_any_element()
            } else {
                bar.h(rems(4. / 16.)).into_any_element()
            }
        }))
}
