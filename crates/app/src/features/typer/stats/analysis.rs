//! The Analysis tab: the letter keys tinted by how often each fails (or how
//! slow it is), the same per finger and hand, and the coach's tips.

use gentle_core::typer::{FINGER_NAMES, ROWS};
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::super::TyperView;
use super::super::parts::pt;
use super::{PADDING, percent, section};
use crate::shared::{language, ui};

/// A keycap's width and the gap between two, in points.
const KEY: f32 = 46.;
const GAP: f32 = 6.;
/// What each finger is called under its bar, left pinky to right pinky.
const FINGERS: [&str; 8] = [
    "typer.analysis.finger.pinky",
    "typer.analysis.finger.ring",
    "typer.analysis.finger.middle",
    "typer.analysis.finger.index",
    "typer.analysis.finger.index",
    "typer.analysis.finger.middle",
    "typer.analysis.finger.ring",
    "typer.analysis.finger.pinky",
];

/// How strong a miss rate looks, from 0 to 1: full at 20 %.
fn heat(rate: Option<f64>) -> f32 {
    (rate.unwrap_or(0.) * 100.).round().min(20.) as f32 / 20.
}

impl TyperView {
    pub(super) fn render_analysis(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let text = |key| language::text(cx, key);
        let Some(stats) = &self.stats else {
            return div();
        };
        let key_stats = self.session.stats();
        let speed = stats.speed;
        let edge = ui::border();
        // The keyboard is ten keys wide: in a narrower tab the keys shrink, and lose their number before they
        // would cut it.
        let points = self.content_width(PADDING, window) / window.rem_size() * 16.;
        let key = ((points - 9. * GAP) / 10.).clamp(12., KEY);
        let numbers = key >= 26.;
        let mono = |size: f32| {
            div()
                .font_family(ui::mono())
                .text_size(ui::code_rems(size))
                .line_height(relative(1.2))
        };

        let keycap = |letter: char| {
            let name = letter.to_string();
            let share = if speed {
                key_stats.slowness(&name)
            } else {
                key_stats.miss_rate(&name)
            };
            let value = share.map(|share| (share * 100.).round() as i64);
            let number = value.map(|value| match value {
                value if !speed => format!("{value}%"),
                1.. => format!("+{value}%"),
                0 => "0%".into(),
                _ => format!("−{}%", -value),
            });
            // Full at 50 % slower, empty when faster; 0.8 at most, so the text stays readable on the fill.
            let strength = if speed {
                (value.unwrap_or(0) as f32 / 50.).clamp(0., 1.)
            } else {
                heat(share)
            };
            div()
                .flex()
                .flex_col()
                .flex_none()
                .items_center()
                .justify_center()
                .gap(px(1.))
                .w(pt(key))
                .h(pt(42.))
                .rounded(pt(6.))
                .border_1()
                .border_color(edge)
                .bg(ui::danger().opacity(0.8 * strength))
                .child(
                    mono(14.)
                        .font_weight(FontWeight::SEMIBOLD)
                        .when(value.is_none(), |name| name.text_color(ui::muted()))
                        .child(name.to_uppercase()),
                )
                .children(
                    number
                        .filter(|_| numbers)
                        .map(|number| mono(10.).child(number)),
                )
        };
        // A quarter and three quarters of a key, like a keyboard.
        let offsets = [0., 0.25, 0.75].map(|keys| keys * (key + GAP));
        let rows = ROWS
            .iter()
            .zip(offsets)
            .enumerate()
            .map(|(row, (letters, offset))| {
                h_flex()
                    .debug_selector(move || format!("typer-keys-{row}"))
                    .gap(pt(GAP))
                    .pl(pt(offset))
                    .children(letters.chars().map(keycap))
            });

        let finger = |index: usize| {
            let rate = key_stats.finger_miss_rate(index);
            let strength = heat(rate);
            div()
                .flex()
                .flex_col()
                .flex_none()
                .items_center()
                .gap(pt(4.))
                .w(pt(key))
                // The gap between the hands.
                .when(index == 4, |bar| bar.ml(pt(key)))
                .child(mono(10.).child(rate.map_or("\u{a0}".into(), percent)))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .justify_end()
                        .w_full()
                        .h(pt(24.))
                        .rounded(pt(4.))
                        .border_1()
                        .border_color(edge)
                        .overflow_hidden()
                        .child(
                            div()
                                .h(pt(24. * strength))
                                .bg(ui::danger().opacity(0.8 * strength)),
                        ),
                )
                .child(
                    div()
                        .max_w_full()
                        .truncate()
                        .text_size(pt(11.))
                        .text_color(ui::muted())
                        .child(text(FINGERS[index])),
                )
        };
        let hand = |left| {
            key_stats
                .hand_miss_rate(left)
                .map_or(text("typer.analysis.no_data"), percent)
        };
        let hands = text("typer.analysis.hands")
            .replacen("{}", &hand(true), 1)
            .replacen("{}", &hand(false), 1);

        let tips = &stats.tips;
        let shown = stats.tip.min(tips.len().saturating_sub(1));
        let turn = |id: &'static str, icon: IconName, step: usize| {
            h_flex()
                .id(id)
                .debug_selector(move || id.into())
                .flex_none()
                .justify_center()
                .w(pt(28.))
                .h(pt(24.))
                .rounded_full()
                .border_1()
                .border_color(edge)
                .cursor_pointer()
                .text_color(ui::accent())
                .hover(|style| {
                    style
                        .bg(ui::accent().opacity(0.18))
                        .border_color(ui::accent())
                })
                .child(Icon::new(icon).size(pt(12.)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(stats) = &mut this.stats {
                        // `step` is the count minus one to go back: both ways wrap.
                        stats.tip = (stats.tip + step) % stats.tips.len().max(1);
                        cx.notify();
                    }
                }))
        };
        let turns = (tips.len() > 1).then(|| {
            h_flex()
                .flex_none()
                .gap(pt(8.))
                .pt(pt(12.))
                .child(turn(
                    "typer-tip-previous",
                    IconName::ChevronLeft,
                    tips.len() - 1,
                ))
                .child(
                    mono(12.)
                        .debug_selector(|| "typer-tip-count".into())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(ui::muted())
                        .child(format!("{} / {}", shown + 1, tips.len())),
                )
                .child(turn("typer-tip-next", IconName::ChevronRight, 1))
        });
        let deck = match tips.get(shown) {
            None => div()
                .text_size(pt(13.))
                .text_color(ui::muted())
                .child(text("typer.analysis.no_tips")),
            // GPUI has no 3D turn: the tip in front is swapped in place, over the rims of the ones behind it.
            Some(tip) => div()
                .flex()
                .flex_col()
                .child(
                    h_flex()
                        .debug_selector(|| "typer-tip".into())
                        .gap(pt(12.))
                        .min_h(pt(64.))
                        .px(pt(14.))
                        .py(pt(11.))
                        .rounded(pt(13.))
                        .border_1()
                        .border_color(ui::accent().opacity(0.7))
                        .bg(ui::danger().opacity(0.08))
                        .child(
                            h_flex()
                                .flex_none()
                                .justify_center()
                                .size(pt(34.))
                                .rounded(pt(9.))
                                .bg(ui::accent().opacity(0.14))
                                .text_color(ui::accent())
                                .child(Icon::new(IconName::Lightbulb).size(pt(17.))),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(pt(13.))
                                .child(tip.render(&text)),
                        ),
                )
                .children((1..tips.len()).map(|depth| {
                    div()
                        .h(pt(8.))
                        .mx(pt(depth as f32 * 14.))
                        .rounded_b(pt(13.))
                        .border_1()
                        .border_t_0()
                        .border_color(edge)
                })),
        };

        div()
            .debug_selector(|| "typer-analysis".into())
            .flex()
            .flex_col()
            .child(
                h_flex()
                    .justify_between()
                    .items_end()
                    .gap(pt(8.))
                    .pt(pt(6.))
                    .child(section(&text("typer.analysis.keys")))
                    .child(
                        ui::segmented(
                            "typer-heat",
                            &[text("typer.analysis.misses"), text("typer.analysis.speed")],
                            Some(speed as usize),
                            cx.listener(|this, index: &usize, _, cx| {
                                if let Some(stats) = &mut this.stats {
                                    stats.speed = *index == 1;
                                    cx.notify();
                                }
                            }),
                        )
                        .debug_selector(|| "typer-heat".into())
                        .mb(pt(6.)),
                    ),
            )
            .child(div().flex().flex_col().gap(pt(GAP)).children(rows))
            .child(section(&text("typer.analysis.fingers")))
            .child(
                h_flex()
                    .items_end()
                    .gap(pt(GAP))
                    .children((0..FINGER_NAMES.len()).map(finger)),
            )
            .child(
                div()
                    .pt(pt(8.))
                    .text_size(pt(12.))
                    .text_color(ui::muted())
                    .child(hands),
            )
            .child(
                h_flex()
                    .justify_between()
                    .gap(pt(8.))
                    .child(section(&text("typer.analysis.tips")))
                    .children(turns),
            )
            .child(deck)
    }
}
