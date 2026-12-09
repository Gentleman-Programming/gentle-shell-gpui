//! Appearance's sections, one page each: Workspace (layout, composer, task
//! list, language), Tool placement, Typography, Themes, Visual effects and
//! Terminal (copy on select, then Gentle Shell's configuration read only).

use gpui_kit::assets::IconName;
use gpui_kit::component::v_flex;
use gpui_kit::*;

use super::super::{
    SettingsView,
    layout::{Tone, note, or_dash, row, section, setting, switch},
    navigation::SettingsPage,
    snapshot::Snapshot,
};
use crate::features::terminal::copy_on_select;
use crate::shared::{language, ui};

/// Every section but Terminal draws without the configuration snapshot.
pub(super) fn render(
    view: &SettingsView,
    page: SettingsPage,
    snapshot: Option<&Snapshot>,
    cx: &mut Context<SettingsView>,
) -> Option<Div> {
    let stack = v_flex().gap_3();
    Some(match page {
        SettingsPage::AppearanceTools => stack.child(view.tool_placement_section(cx)),
        SettingsPage::AppearanceTypography => stack.child(view.typography_section(cx)),
        SettingsPage::AppearanceThemes => stack.child(
            // A `.gentletheme` file dropped anywhere on the page imports it;
            // an image or a video becomes the background.
            v_flex()
                .id("theme-drop")
                .gap_3()
                .rounded_xl()
                .drag_over::<ExternalPaths>(|style, _, _, _| style.bg(ui::surface_hover()))
                .on_drop(
                    cx.listener(|this, paths: &ExternalPaths, _, cx| this.theme_drop(paths, cx)),
                )
                .child(view.theme_library_section(cx))
                .child(view.background_section(cx)),
        ),
        SettingsPage::AppearanceEffects => stack.child(view.effects_section(cx)),
        SettingsPage::AppearanceTerminal => stack
            .child(copy_on_select_section(cx))
            .child(terminal(snapshot?, cx)),
        // Workspace (`render_page` only sends Appearance's pages here).
        _ => stack
            .child(view.layout_section(cx))
            .child(view.input_style_section(cx))
            .child(view.todo_style_section(cx))
            .child(view.language_section(cx)),
    })
}

fn copy_on_select_section(cx: &mut Context<SettingsView>) -> Div {
    let title = language::text(cx, "settings.appearance.terminal.copy_on_select");
    let hint = language::text(cx, "settings.appearance.terminal.copy_on_select_hint");
    section(
        IconName::Copy,
        language::text(cx, "settings.appearance.terminal.behavior"),
    )
    .child(setting(
        title,
        Some(hint.into()),
        switch(
            "terminal-copy-on-select",
            copy_on_select::enabled(cx),
            cx.listener(|_, on: &bool, _, cx| {
                copy_on_select::set(*on, cx);
                cx.notify();
            }),
        ),
    ))
}

fn terminal(snapshot: &Snapshot, cx: &mut Context<SettingsView>) -> Div {
    let default_theme = language::text(cx, "settings.appearance.terminal.default");
    let banner = snapshot
        .banner
        .as_ref()
        .map(|banner| super::super::snapshot::describe_banner(banner, cx))
        .unwrap_or_else(|| language::text(cx, "settings.appearance.terminal.banner_default"));
    section(
        IconName::SquareTerminal,
        language::text(cx, "settings.appearance.terminal.section"),
    )
    .child(row(
        language::text(cx, "settings.appearance.terminal.theme"),
        or_dash(&snapshot.theme, &default_theme),
    ))
    .child(row(
        language::text(cx, "settings.appearance.terminal.banner"),
        banner,
    ))
    .child(div().pt_2().child(note(
        Tone::Info,
        language::text(cx, "settings.appearance.terminal.note"),
    )))
}
