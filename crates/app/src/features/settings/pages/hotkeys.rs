//! Read-only, searchable reference of the default keyboard shortcuts (the
//! same declarations that bind them; `keymap.json` entries are not shown).

use gpui_kit::assets::IconName;
use gpui_kit::component::input::Input;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::*;

use crate::app::shortcuts::{self, Shortcut};
use crate::shared::{command_key, language, ui};
use gentle_core::command_key::{CommandKey, Desktop};

use super::super::{SettingsView, layout::section};

pub(super) fn render(view: &SettingsView, cx: &App) -> Div {
    let query = view.shortcut_search.read(cx).value().to_string();
    let command = command_key::current(cx);
    let rows = shortcuts::catalog();
    let matches: Vec<_> = rows
        .into_iter()
        .filter(|row| row.matches_titled(&row.title(cx), &query, command))
        .collect();
    let platform = if cfg!(target_os = "macos") {
        "macOS"
    } else if cfg!(target_os = "windows") {
        "Windows"
    } else {
        "Linux"
    };
    let mut body = v_flex()
        .gap_3()
        .child(
            ui::field()
                .child(Icon::new(IconName::Search).small().text_color(ui::faint()))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Input::new(&view.shortcut_search).appearance(false).small()),
                ),
        )
        .child(
            h_flex()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_xs()
                        .text_color(ui::muted())
                        .child(format!(
                            "{platform} · {}",
                            language::text(cx, "settings.hotkeys.defaults")
                        )),
                )
                .child(ui::chip(
                    format!(
                        "{} {}",
                        matches.len(),
                        language::text(cx, "settings.hotkeys.shortcuts")
                    ),
                    ui::muted(),
                )),
        );
    if matches.is_empty() {
        return body.child(
            div()
                .py_6()
                .text_sm()
                .text_color(ui::muted())
                .child(language::text(cx, "settings.hotkeys.no_match")),
        );
    }
    for (group, icon, title) in [
        (
            "Workspaces & tabs",
            IconName::Layers,
            "settings.hotkeys.group.workspaces",
        ),
        ("Agents", IconName::Bot, "settings.hotkeys.group.agents"),
        (
            "Navigation",
            IconName::Command,
            "settings.hotkeys.group.navigation",
        ),
        (
            "Interface",
            IconName::Settings,
            "settings.hotkeys.group.interface",
        ),
        (
            "File explorer",
            IconName::Folder,
            "settings.hotkeys.group.file_explorer",
        ),
        (
            "File editor",
            IconName::FileText,
            "settings.hotkeys.group.file_editor",
        ),
        ("Canvas", IconName::PenTool, "settings.hotkeys.group.canvas"),
    ] {
        let group_rows: Vec<_> = matches
            .iter()
            .copied()
            .filter(|row| row.group == group)
            .collect();
        if !group_rows.is_empty() {
            body = body.child(
                section(icon, language::text(cx, title)).children(
                    group_rows
                        .into_iter()
                        .map(|row| shortcut_row(row, command, cx)),
                ),
            );
        }
    }
    body.child(
        div()
            .text_xs()
            .text_color(ui::muted())
            .whitespace_normal()
            .child(language::text(cx, "settings.hotkeys.note")),
    )
}

fn shortcut_row(shortcut: Shortcut, command: (CommandKey, Desktop), cx: &App) -> Div {
    h_flex()
        .min_w_0()
        .gap_2()
        .py_2()
        .border_b_1()
        .border_color(ui::border().opacity(0.5))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_sm()
                .text_color(ui::fg())
                .whitespace_normal()
                .child(shortcut.title(cx)),
        )
        .child(
            div()
                .flex_shrink_0()
                .rounded_md()
                .border_1()
                .border_color(ui::border())
                .bg(ui::well())
                .px_2()
                .py_1()
                .font_family(ui::mono())
                .text_xs()
                .text_color(ui::fg())
                .child(shortcut.display(command)),
        )
}
