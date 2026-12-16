//! Tool calls in the conversation for Configuration → Appearance: quiet
//! folded rows or hidden once finished until the shortcut reveals them.
//! The choice lives in `session::tool_display`.

use gentle_core::tool_display::ToolDisplay;
use gpui_kit::assets::IconName;
use gpui_kit::*;

use super::SettingsView;
use super::layout::{section, stacked};
use crate::features::session::tool_display;
use crate::shared::{language, ui};

/// What each mode is called, as the catalog key of its label.
fn label_key(mode: ToolDisplay) -> &'static str {
    match mode {
        ToolDisplay::Quiet => "settings.appearance.tool_calls.choice_quiet",
        ToolDisplay::Hidden => "settings.appearance.tool_calls.choice_hidden",
    }
}

/// One line explaining the mode, as the catalog key of its summary.
fn summary_key(mode: ToolDisplay) -> &'static str {
    match mode {
        ToolDisplay::Quiet => "settings.appearance.tool_calls.summary_quiet",
        ToolDisplay::Hidden => "settings.appearance.tool_calls.summary_hidden",
    }
}

impl SettingsView {
    pub(super) fn tool_display_section(&self, cx: &mut Context<Self>) -> Div {
        let current = tool_display::mode(cx);
        let selected = ToolDisplay::ALL
            .iter()
            .position(|mode| *mode == current)
            .unwrap_or_default();
        let labels: Vec<String> = ToolDisplay::ALL
            .iter()
            .map(|mode| language::text(cx, label_key(*mode)))
            .collect();
        section(
            IconName::SquareTerminal,
            language::text(cx, "settings.appearance.tool_calls.section"),
        )
        .child(stacked(
            language::text(cx, "settings.appearance.tool_calls.show_as"),
            Some(language::text(cx, summary_key(current)).into()),
            ui::segmented(
                "tool-display",
                &labels,
                Some(selected),
                cx.listener(|_, index: &usize, _, cx| {
                    tool_display::set_mode(ToolDisplay::ALL[*index], cx);
                    cx.notify();
                }),
            ),
        ))
    }
}
