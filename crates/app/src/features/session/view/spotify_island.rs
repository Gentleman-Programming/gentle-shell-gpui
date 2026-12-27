//! The Spotify island: what Spotify plays, in a pill like the todo
//! island's, with shuffle, previous, play/pause, next and repeat, and a
//! chevron that opens a panel under it: the cover, the track, a progress
//! bar to seek and Spotify's volume.

use std::time::Duration;

use gentle_core::spotify::{Control, Repeat};
use gpui_kit::assets::IconName;
use gpui_kit::component::slider::Slider;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::todo_island::{TODO_PILL, TODO_TOP, todo_left};
use crate::features::session::SessionView;
use crate::shared::ui;

/// The pill's width, px at 100 %, when the conversation has room for it.
const SPOTIFY_W: f32 = 380.;
/// Its height, px at 100 %, with the panel open.
const SPOTIFY_OPEN: f32 = 180.;
/// The cover's side in the open panel.
const COVER: f32 = 72.;
/// Room between it and the todo island below it.
pub(super) const SPOTIFY_GAP: f32 = 8.;

/// The Spotify island's height, px at 100 %: 0 while it doesn't show
/// (Spotify has no track loaded), taller with its panel open.
pub(super) fn spotify_height(cx: &App) -> f32 {
    let Some(spotify) = crate::features::spotify::entity(cx) else {
        return 0.;
    };
    let spotify = spotify.read(cx);
    match spotify.now() {
        None => 0.,
        Some(_) => TODO_PILL + (SPOTIFY_OPEN - TODO_PILL) * spotify.openness(),
    }
}

impl SessionView {
    /// The Spotify island: a pill at the top of the conversation, above the
    /// todo island when that one shows. It only exists while Spotify has a
    /// track loaded.
    pub(super) fn render_spotify_island(
        &self,
        rem_size: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let spotify = crate::features::spotify::entity(cx)?;
        let now = spotify.read(cx).now()?.clone();
        let expanded = spotify.read(cx).expanded();
        // 0 closed to 1 open, eased; the panel shows while it moves.
        let open = spotify.read(cx).openness();
        if open > 0. {
            spotify.update(cx, |spotify, cx| spotify.sync_sliders(window, cx));
        }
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

        // `on` marks shuffle and repeat while they're active.
        let control =
            |id: &'static str, icon: IconName, tip: &'static str, control: Control, on: bool| {
                let spotify = spotify.clone();
                div()
                    .id(id)
                    .size(rems(22. / 16.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_md()
                    .text_color(if on { ui::success() } else { ui::faint() })
                    .hover(|d| d.text_color(ui::fg()).bg(ui::surface_hover()))
                    .child(Icon::new(icon).xsmall())
                    .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                    .on_click(move |_, _, cx| {
                        spotify.update(cx, |spotify, cx| spotify.press(control.clone(), cx));
                    })
            };
        let (toggle_icon, toggle_tip) = if now.playing {
            (IconName::Pause, "Pause")
        } else {
            (IconName::Play, "Play")
        };
        let (shuffle_tip, repeat_icon, repeat_tip) = (
            if now.shuffle {
                "Shuffle: on"
            } else {
                "Shuffle: off"
            },
            if now.repeat == Repeat::Track {
                IconName::Repeat1
            } else {
                IconName::Repeat
            },
            match now.repeat {
                Repeat::Off => "Repeat: off",
                Repeat::Playlist => "Repeat: playlist",
                Repeat::Track => "Repeat: track",
            },
        );

        let pill = h_flex()
            .size_full()
            .px(rems(12. / 16.))
            .gap_1p5()
            .items_center()
            .child(badge)
            .child(track)
            .child(spotify_bars(now.playing, color))
            .child(control(
                "spotify-island-shuffle",
                IconName::Shuffle,
                shuffle_tip,
                Control::Shuffle(!now.shuffle),
                now.shuffle,
            ))
            .child(control(
                "spotify-island-previous",
                IconName::SkipBack,
                "Previous",
                Control::Previous,
                false,
            ))
            .child(control(
                "spotify-island-toggle",
                toggle_icon,
                toggle_tip,
                Control::PlayPause,
                false,
            ))
            .child(control(
                "spotify-island-next",
                IconName::SkipForward,
                "Next",
                Control::Next,
                false,
            ))
            .child(control(
                "spotify-island-repeat",
                repeat_icon,
                repeat_tip,
                Control::Repeat(now.repeat.next()),
                now.repeat != Repeat::Off,
            ))
            .child({
                let spotify = spotify.clone();
                div()
                    .id("spotify-island-expand")
                    .size(rems(22. / 16.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_md()
                    .text_color(ui::faint())
                    .hover(|d| d.text_color(ui::fg()).bg(ui::surface_hover()))
                    .child(
                        Icon::new(IconName::ChevronDown)
                            .xsmall()
                            // Closed it points down; open, it turns to fold back up.
                            .rotate(gpui_kit::radians(std::f32::consts::PI * open)),
                    )
                    .tooltip(move |window, cx| {
                        Tooltip::new(if expanded { "Collapse" } else { "Expand" }).build(window, cx)
                    })
                    .on_click(move |_, _, cx| {
                        spotify.update(cx, |spotify, cx| spotify.toggle_expanded(cx));
                    })
            });

        // The panel fades in once the island has started to grow, and out
        // before it shrinks, sliding a little as it does.
        let fade = ((open - 0.3) / 0.7).clamp(0., 1.);
        let body = (open > 0.).then(|| {
            spotify_panel(&spotify, &now, cx)
                .flex_shrink_0()
                .relative()
                .top(rems(-(1. - fade) * 8. / 16.))
                .opacity(fade)
        });
        let height = TODO_PILL + (SPOTIFY_OPEN - TODO_PILL) * open;

        Some(
            div()
                .absolute()
                .top(rems(TODO_TOP / 16.))
                .left(rems(left / 16.))
                .w(rems(w / 16.))
                .h(rems(height / 16.))
                .overflow_hidden()
                .rounded(rems((19. - 3. * open) / 16.))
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
                .child(
                    v_flex()
                        .size_full()
                        .child(
                            div()
                                .w_full()
                                .h(rems(TODO_PILL / 16.))
                                .flex_shrink_0()
                                .child(pill),
                        )
                        .children(body),
                )
                // The conversation's live indicators don't show through it.
                .child(self.live_slots.cover())
                .into_any_element(),
        )
    }
}

/// The open panel: the cover beside the track, the progress bar to seek and
/// Spotify's volume.
fn spotify_panel(
    spotify: &Entity<crate::features::spotify::Spotify>,
    now: &gentle_core::spotify::NowPlaying,
    cx: &App,
) -> Div {
    let cover = div()
        .size(rems(COVER / 16.))
        .flex_shrink_0()
        .overflow_hidden()
        .rounded_lg()
        .bg(ui::surface_hover())
        .flex()
        .items_center()
        .justify_center()
        .child(match spotify.read(cx).cover() {
            Some(image) => img(image)
                .size_full()
                .rounded_lg()
                .object_fit(ObjectFit::Cover)
                .into_any_element(),
            None => Icon::new(IconName::Music)
                .text_color(ui::faint())
                .into_any_element(),
        });
    let line = |text: String, size: f32, color: Hsla| {
        div()
            .w_full()
            .truncate()
            .text_size(rems(size / 16.))
            .text_color(color)
            .child(text)
    };
    let details = v_flex()
        .flex_1()
        .min_w_0()
        .gap(rems(2. / 16.))
        .child(line(now.title.clone(), 13., ui::fg()).font_weight(FontWeight::SEMIBOLD))
        .when(!now.artist.is_empty(), |d| {
            d.child(line(now.artist.clone(), 11., ui::muted()))
        })
        .when(!now.album.is_empty(), |d| {
            d.child(line(now.album.clone(), 10.5, ui::faint()))
        });
    let label = |text: String| {
        div()
            .w(rems(30. / 16.))
            .flex_shrink_0()
            .text_size(rems(10. / 16.))
            .text_color(ui::faint())
            .child(text)
    };
    let spotify = spotify.read(cx);
    v_flex()
        .w_full()
        .px(rems(12. / 16.))
        .pt(rems(4. / 16.))
        .gap(rems(8. / 16.))
        .child(
            h_flex()
                .gap(rems(12. / 16.))
                .items_center()
                .child(cover)
                .child(details),
        )
        .child(
            h_flex()
                .h(rems(18. / 16.))
                .gap_2()
                .items_center()
                .child(label(clock(now.position_us)))
                .child(
                    div().flex_1().child(
                        Slider::new(spotify.seek_slider())
                            .horizontal()
                            .accessibility_label("Seek"),
                    ),
                )
                .child(label(clock(now.length_us)).text_right()),
        )
        .child(
            h_flex()
                .h(rems(18. / 16.))
                .gap_2()
                .items_center()
                .child(
                    div().w(rems(30. / 16.)).flex_shrink_0().child(
                        Icon::new(IconName::Volume2)
                            .xsmall()
                            .text_color(ui::faint()),
                    ),
                )
                .child(
                    div().flex_1().child(
                        Slider::new(spotify.volume_slider())
                            .horizontal()
                            .accessibility_label("Spotify volume"),
                    ),
                )
                .child(label(format!("{}%", now.volume)).text_right()),
        )
}

/// `m:ss` for a time in microseconds.
fn clock(us: u64) -> String {
    let seconds = us / 1_000_000;
    format!("{}:{:02}", seconds / 60, seconds % 60)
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
