//! Task list for Configuration → Appearance: where agent tabs show the
//! agent's todo list, and its two extras. The choice lives in
//! `session::todo_style`.

use gentle_core::todo_view::TodoStyle;
use gpui_kit::assets::IconName;
use gpui_kit::*;

use super::SettingsView;
use super::layout::{section, setting, stacked, switch};
use crate::features::session::todo_style;
use crate::shared::{language, ui};

/// What each task list is called, as the catalog key of its label.
fn label_key(style: TodoStyle) -> &'static str {
    match style {
        TodoStyle::Island => "settings.appearance.task_list.choice_island",
        TodoStyle::Chip => "settings.appearance.task_list.choice_chip",
        TodoStyle::Line => "settings.appearance.task_list.choice_line",
        TodoStyle::Panel => "settings.appearance.task_list.choice_panel",
        TodoStyle::Card => "settings.appearance.task_list.choice_card",
        TodoStyle::Corner => "settings.appearance.task_list.choice_corner",
        TodoStyle::Drawer => "settings.appearance.task_list.choice_drawer",
        TodoStyle::Board => "settings.appearance.task_list.choice_board",
    }
}

/// One line under the choice, as the catalog key of its summary.
fn summary_key(style: TodoStyle) -> &'static str {
    match style {
        TodoStyle::Island => "settings.appearance.task_list.summary_island",
        TodoStyle::Chip => "settings.appearance.task_list.summary_chip",
        TodoStyle::Line => "settings.appearance.task_list.summary_line",
        TodoStyle::Panel => "settings.appearance.task_list.summary_panel",
        TodoStyle::Card => "settings.appearance.task_list.summary_card",
        TodoStyle::Corner => "settings.appearance.task_list.summary_corner",
        TodoStyle::Drawer => "settings.appearance.task_list.summary_drawer",
        TodoStyle::Board => "settings.appearance.task_list.summary_board",
    }
}

impl SettingsView {
    pub(super) fn todo_style_section(&self, cx: &mut Context<Self>) -> Div {
        let current = todo_style::style(cx);
        let labels: Vec<String> = TodoStyle::ALL
            .iter()
            .map(|style| language::text(cx, label_key(*style)))
            .collect();
        let toggle = |id: &'static str, on: bool, set: fn(bool, &mut App)| {
            switch(
                id,
                on,
                cx.listener(move |_, on: &bool, _, cx| {
                    set(*on, cx);
                    cx.notify();
                }),
            )
        };
        section(
            IconName::ListTodo,
            language::text(cx, "settings.appearance.task_list.section"),
        )
        .child(stacked(
            language::text(cx, "settings.appearance.task_list.show_as"),
            Some(language::text(cx, summary_key(current)).into()),
            ui::segmented(
                "todo-style",
                &labels,
                TodoStyle::ALL.iter().position(|s| *s == current),
                cx.listener(|_, index: &usize, _, cx| {
                    todo_style::set_style(TodoStyle::ALL[*index], cx);
                    cx.notify();
                }),
            )
            // Eight choices: in a narrow Configuration they wrap onto a
            // second line instead of overflowing.
            .flex_shrink(1.)
            .min_w_0()
            .flex_wrap(),
        ))
        .child(setting(
            language::text(cx, "settings.appearance.task_list.progress"),
            Some(language::text(cx, "settings.appearance.task_list.progress_hint").into()),
            toggle(
                "todo-tab-progress",
                todo_style::tab_progress(cx),
                todo_style::set_tab_progress,
            ),
        ))
        .child(setting(
            language::text(cx, "settings.appearance.task_list.notices"),
            Some(language::text(cx, "settings.appearance.task_list.notices_hint").into()),
            toggle(
                "todo-toasts",
                todo_style::toasts(cx),
                todo_style::set_toasts,
            ),
        ))
    }
}
