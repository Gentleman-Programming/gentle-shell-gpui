//! The voice bubble a take shows while it records or awaits its text: the
//! voice wave following the microphone's level, the recording's clock, and
//! Cancel and Stop. The composer floats it over the conversation, above
//! itself, with the wave on its live layer; the Test draws it in place.

use gentle_core::dictation::{clock, wave_bars};
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable as _, Size, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{Levels, TakeShown};
use crate::shared::button::ActionButton;
use crate::shared::{language, ui};

/// How many bars the voice wave has (odd: the newest level in the middle).
pub const BARS: usize = 9;

/// The level every bar of the resting wave stands at (reduced motion).
const STILL_LEVEL: f32 = 0.4;

/// The voice wave's bar heights for the microphone's levels now; `still`
/// (reduced motion), a resting shape that doesn't follow them, so a redraw
/// (the clock's, each second) never steps the bars.
pub fn wave_heights(levels: &Levels, still: bool) -> Vec<f32> {
    if still {
        return wave_bars(&[STILL_LEVEL; BARS / 2 + 1], BARS);
    }
    wave_bars(&levels.levels(), BARS)
}

/// The voice wave for the microphone's levels now (held still with
/// reduced motion), in the brand's live color.
pub fn wave(levels: &Levels, still: bool) -> Div {
    ui::voice_wave(&wave_heights(levels, still), ui::petal())
}

/// The bubble for `shown`: `wave` (the caller draws it: on its live layer,
/// or [`wave`] in place) and the clock while recording, a spinner and
/// "Transcribing…" while the text is on its way; Cancel always, Stop while
/// recording (its label left out when `compact`, the tooltip still naming
/// it). `stop_hint` says how the keys stop it too (the composer's
/// shortcut): beside the clock while recording, unless `compact`, and in
/// Stop's tooltip always. `id` keeps its buttons apart from another
/// bubble's.
#[allow(clippy::too_many_arguments)]
pub fn bubble(
    id: &'static str,
    shown: &TakeShown,
    wave: impl IntoElement,
    compact: bool,
    stop_hint: Option<SharedString>,
    on_stop: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_cancel: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Div {
    let recording = matches!(shown, TakeShown::Recording { .. });
    let (lead, status) = match shown {
        TakeShown::Recording { elapsed_ms, .. } => (
            div().flex_none().child(wave).into_any_element(),
            div()
                .flex_none()
                .font_family(ui::mono())
                .text_size(ui::code_rems(12.))
                .text_color(ui::muted())
                .child(clock(*elapsed_ms))
                .into_any_element(),
        ),
        TakeShown::Transcribing => (
            ui::spinner(Size::XSmall, ui::accent()).into_any_element(),
            div()
                .min_w_0()
                .truncate()
                .text_xs()
                .text_color(ui::muted())
                .child(language::text(cx, "dictation.bubble.transcribing"))
                .into_any_element(),
        ),
    };
    let stop_tooltip = language::text(cx, "dictation.bubble.stop_tooltip");
    let stop = ActionButton::new((id, 1_usize))
        .debug_selector(move || format!("{id}-stop"))
        .primary()
        .small()
        .icon(Icon::new(IconName::Square))
        .tooltip(match &stop_hint {
            Some(hint) => format!("{stop_tooltip} · {hint}"),
            None => stop_tooltip,
        })
        .on_click(on_stop);
    let hint = stop_hint.filter(|_| recording && !compact).map(|hint| {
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
    ui::island(cx)
        .debug_selector(move || format!("{id}-bubble"))
        .relative()
        .occlude()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .min_w_0()
        .pl_3()
        .pr_1p5()
        .py_1()
        .child(lead)
        .child(status)
        .children(hint)
        .child(
            h_flex()
                .flex_none()
                .gap_1()
                .items_center()
                .child(
                    ActionButton::new((id, 0_usize))
                        .debug_selector(move || format!("{id}-cancel"))
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::X))
                        .tooltip(language::text(cx, "dictation.bubble.cancel"))
                        .on_click(on_cancel),
                )
                .when(recording, |actions| actions.child(stop)),
        )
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
