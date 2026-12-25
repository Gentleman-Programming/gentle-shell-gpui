//! The Command center: the window's first screen, drawn in the place of the
//! shown tab. The workspace owns when it shows and what opens from it
//! (`workspace/command_center.rs`).

use gpui_kit::component::v_flex;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::shared::{language, ui};

/// The screen, while `needs_you` sessions of all the workspaces wait for the
/// user.
pub fn render(needs_you: usize, cx: &App) -> Div {
    v_flex()
        .debug_selector(|| "command-center".into())
        .size_full()
        .min_w_0()
        .items_center()
        .justify_center()
        .gap_3()
        .p_4()
        .text_center()
        .child(
            div()
                .text_xl()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(ui::fg())
                .child(language::text(cx, "command_center.question")),
        )
        .child(
            div()
                .text_sm()
                .text_color(ui::muted())
                .when(needs_you > 0, |line| line.text_color(ui::warning()))
                .child(needs_you_text(needs_you, cx)),
        )
}

/// How many sessions wait for the user, in words.
pub fn needs_you_text(count: usize, cx: &App) -> String {
    match count {
        0 => language::text(cx, "command_center.needs_you.none"),
        1 => language::text(cx, "command_center.needs_you.one"),
        _ => language::text(cx, "command_center.needs_you.many").replace("{}", &count.to_string()),
    }
}
