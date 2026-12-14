//! The voice bubble a take shows while it records or awaits its text: the
//! voice wave following the microphone's level, the recording's clock, and
//! Cancel and Stop, drawn in the look chosen in Configuration › Dictation ›
//! Bubble (`look`: wave style, color, size, shape, what it shows). The
//! composer floats it over the conversation, above itself, with the wave on
//! its live layer; the Test and the Bubble page's preview draw it in place.

use gentle_core::dictation::{BubbleShape, BubbleSize, BubbleStyle, clock};
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable as _, Size, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{TakeShown, look};
use crate::shared::button::ActionButton;
use crate::shared::{language, ui};

/// What a bubble's button does when clicked.
pub type OnClick = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// How many bars the voice wave has (odd: the newest level in the middle).
pub const BARS: usize = 9;

/// What the bubble shows: the take recording (for how long), or its text
/// on the way. The page's preview shows a recording no microphone hears.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shown {
    Recording { elapsed_ms: u64 },
    Transcribing,
}

impl From<&TakeShown> for Shown {
    fn from(take: &TakeShown) -> Self {
        match take {
            TakeShown::Recording { elapsed_ms, .. } => Shown::Recording {
                elapsed_ms: *elapsed_ms,
            },
            TakeShown::Transcribing => Shown::Transcribing,
        }
    }
}

/// The voice wave's bar heights for the microphone's levels now; `still`
/// (reduced motion), a resting shape that doesn't follow them, so a redraw
/// (the clock's, each second) never steps the wave, whatever its style.
pub fn wave_heights(levels: &[f32], still: bool) -> Vec<f32> {
    gentle_core::dictation::wave_heights(levels, BARS, still)
}

/// The voice wave for the microphone's `levels` now (held still with
/// reduced motion), in `style`'s wave, color and size.
#[track_caller]
pub fn wave(levels: &[f32], still: bool, style: &BubbleStyle) -> Div {
    let wave = style.wave;
    ui::voice_wave(
        &wave_heights(levels, still),
        look::color(style),
        wave,
        style.size.wave_box(),
    )
    .debug_selector(move || format!("voice-wave-{}", wave.as_str()))
}

/// The bubble for `shown` in `style`: `wave` (the caller draws it: on its
/// live layer, or [`wave`] in place) and the clock while recording, a
/// spinner and "Transcribing…" while the text is on its way; Cancel
/// whenever `on_cancel` is given (Gentle Shell can't drop a decode), Stop
/// while recording (its label left out when `compact`, the tooltip
/// still naming it). `stop_hint` says how the keys stop it too (the
/// voice toggle's keys): beside the clock while recording, unless
/// `compact`, and in Stop's tooltip always. Without the time, neither the
/// clock nor the hint shows; without the buttons, the wave's tooltip says
/// how to stop and cancel (Enter, the hint, Esc). `id` keeps its buttons
/// apart from another bubble's.
#[allow(clippy::too_many_arguments)]
pub fn bubble(
    id: &'static str,
    shown: Shown,
    wave: impl IntoElement,
    compact: bool,
    stop_hint: Option<SharedString>,
    style: &BubbleStyle,
    on_stop: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_cancel: Option<OnClick>,
    cx: &App,
) -> Div {
    let recording = matches!(shown, Shown::Recording { .. });
    let pill = style.shape == BubbleShape::Pill;
    let stop_tooltip = language::text(cx, "dictation.bubble.stop_tooltip");
    let cancel_tooltip = language::text(cx, "dictation.bubble.cancel");
    let stop_tip = match &stop_hint {
        Some(hint) => format!("{stop_tooltip} · {hint}"),
        None => stop_tooltip,
    };
    let (lead, status) = match shown {
        Shown::Recording { elapsed_ms } => (
            div()
                .debug_selector(move || format!("{id}-wave"))
                .flex_none()
                .child(wave),
            style.show_time.then(|| {
                div()
                    .debug_selector(move || format!("{id}-clock"))
                    .flex_none()
                    .font_family(ui::mono())
                    .text_size(ui::code_rems(match style.size {
                        BubbleSize::Compact => 11.,
                        BubbleSize::Normal => 12.,
                        BubbleSize::Large => 14.,
                    }))
                    .text_color(ui::muted())
                    .child(clock(elapsed_ms))
                    .into_any_element()
            }),
        ),
        Shown::Transcribing => (
            ui::spinner(Size::XSmall, ui::accent()),
            Some(
                div()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(ui::muted())
                    .child(language::text(cx, "dictation.bubble.transcribing"))
                    .into_any_element(),
            ),
        ),
    };
    // Without its buttons, the wave says how the keys stop and cancel.
    let tip = match (recording, on_cancel.is_some()) {
        (true, true) => Some(format!("{stop_tip} · {cancel_tooltip}")),
        (true, false) => Some(stop_tip.clone()),
        (false, true) => Some(cancel_tooltip.clone()),
        (false, false) => None,
    };
    let lead = match tip.filter(|_| !style.show_buttons) {
        None => lead.into_any_element(),
        Some(tip) => lead
            .id((id, 3_usize))
            .tooltip(move |window, cx| ui::tooltip(tip.clone()).build(window, cx))
            .into_any_element(),
    };
    let stop = ActionButton::new((id, 1_usize))
        .debug_selector(move || format!("{id}-stop"))
        .primary()
        .map(|stop| {
            if style.size == BubbleSize::Compact {
                stop.xsmall()
            } else {
                stop.small()
            }
        })
        .when(pill, |stop| stop.rounded_full())
        .icon(Icon::new(IconName::Square))
        .tooltip(stop_tip)
        .on_click(on_stop);
    let hint = stop_hint
        .filter(|_| recording && !compact && style.show_time)
        .map(|hint| {
            div()
                .debug_selector(move || format!("{id}-hint"))
                .min_w_0()
                .truncate()
                .text_xs()
                .text_color(ui::faint())
                .child(hint)
        });
    let stop = if compact {
        stop
    } else {
        stop.label(language::text(cx, "dictation.bubble.stop"))
    };
    let buttons = style.show_buttons.then(|| {
        h_flex()
            .flex_none()
            .gap_1()
            .items_center()
            .children(on_cancel.map(|on_cancel| {
                ActionButton::new((id, 0_usize))
                    .debug_selector(move || format!("{id}-cancel"))
                    .ghost()
                    .xsmall()
                    .when(pill, |cancel| cancel.rounded_full())
                    .icon(Icon::new(IconName::X))
                    .tooltip(cancel_tooltip)
                    .on_click(on_cancel)
            }))
            .when(recording, |actions| actions.child(stop))
    });
    let island = ui::island(cx)
        .debug_selector(move || format!("{id}-bubble"))
        .relative()
        .occlude()
        .flex()
        .flex_row()
        .items_center()
        .min_w_0()
        .when(pill, |island| island.rounded_full());
    // The padding: the buttons sit closer to the edge than the wave, so
    // their round corners follow the bubble's; without them it is even.
    let island = match (style.size, style.show_buttons) {
        (BubbleSize::Compact, true) => island.gap_1p5().pl_2().pr_1().py_0p5(),
        (BubbleSize::Compact, false) => island.gap_1p5().px_2().py_1(),
        (BubbleSize::Normal, true) => island.gap_2().pl_3().pr_1p5().py_1(),
        (BubbleSize::Normal, false) => island.gap_2().px_3().py_1p5(),
        (BubbleSize::Large, true) => island.gap_2p5().pl_4().pr_2().py_1p5(),
        (BubbleSize::Large, false) => island.gap_2p5().px_4().py_2(),
    };
    island
        .child(lead)
        .children(status)
        .children(hint)
        .children(buttons)
}

/// Why a take ended without text, as a small floating card with a way to
/// dismiss it: `text` and `on_dismiss`.
pub fn problem(
    id: &'static str,
    text: String,
    on_dismiss: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Div {
    ui::island(cx)
        .debug_selector(move || format!("{id}-problem"))
        .relative()
        .max_w(rems(420. / 16.))
        .occlude()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .min_w_0()
        .pl_3()
        .pr_1p5()
        .py_1()
        .child(
            Icon::new(IconName::MicOff)
                .xsmall()
                .text_color(ui::danger()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_xs()
                .text_color(ui::fg())
                .child(text),
        )
        .child(
            ActionButton::new((id, 2_usize))
                .ghost()
                .xsmall()
                .icon(Icon::new(IconName::X))
                .tooltip(language::text(cx, "dictation.bubble.dismiss"))
                .on_click(on_dismiss),
        )
}
