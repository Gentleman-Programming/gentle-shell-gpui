//! The pieces the typer's screens share, in AiberTyper's shapes and the
//! theme's colors. Sizes are the reference's points as `rems(pt / 16.)`.

use gpui_kit::component::h_flex;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::shared::ui;

/// `pt` points of the reference at the interface size.
pub(super) fn pt(pt: f32) -> Rems {
    rems(pt / 16.)
}

/// Text on a shape filled with the accent.
pub(super) fn on_accent() -> Hsla {
    crate::shared::themes::palette(|p| p.on_accent)
}

/// A section heading: mono, uppercase, letter-spaced, in the accent.
pub(super) fn label(text: &str) -> Div {
    // GPUI has no letter spacing: each character is its own flex item, 2 pt apart.
    h_flex()
        .flex_none()
        .gap(pt(2.))
        .font_family(ui::mono())
        .text_size(ui::code_rems(12.))
        .text_color(ui::accent())
        .children(text.to_uppercase().chars().map(|c| {
            let c = if c == ' ' { '\u{a0}' } else { c };
            div().child(c.to_string())
        }))
}

/// A key's name in a 1 px rounded outline.
pub(super) fn keycap(key: &str, color: Hsla) -> Div {
    div()
        .flex_none()
        .px(pt(5.))
        .py(px(1.))
        .rounded(pt(4.))
        .border_1()
        .border_color(color.opacity(0.7))
        .text_size(pt(10.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(color)
        .whitespace_nowrap()
        .child(key.to_string())
}

/// A keycap followed by what the key does.
pub(super) fn key_hint(key: &str, action: String) -> Div {
    h_flex()
        .flex_none()
        .gap(pt(6.))
        .child(keycap(key, ui::muted()))
        .child(
            div()
                .text_size(pt(12.))
                .text_color(ui::muted())
                .whitespace_nowrap()
                .child(action),
        )
}

/// One option of a pill group: the selected one is a capsule filled with the accent.
pub(super) fn pill(id: &'static str, text: String, selected: bool) -> Stateful<Div> {
    div()
        .id(id)
        .min_w_0()
        .truncate()
        .cursor_pointer()
        .text_size(pt(12.))
        .map(|pill| {
            if selected {
                pill.px(pt(10.))
                    .py(pt(3.))
                    .rounded_full()
                    .bg(ui::accent())
                    .text_color(on_accent())
                    .font_weight(FontWeight::BOLD)
                    .hover(|style| style.bg(ui::danger()))
            } else {
                pill.flex_none()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(ui::muted())
                    .hover(|style| style.text_color(ui::fg()))
            }
        })
        .child(text)
}

/// A capsule button; with `key`, it names the key that does the same (the mouse's Enter and Esc).
pub(super) fn action_button(
    id: &'static str,
    title: String,
    key: Option<&str>,
    primary: bool,
) -> Stateful<Div> {
    let color = if primary { on_accent() } else { ui::muted() };
    h_flex()
        .id(id)
        .group(id)
        .flex_none()
        .gap(pt(8.))
        .px(pt(12.))
        .py(pt(5.))
        .rounded_full()
        .border_1()
        .cursor_pointer()
        .text_size(pt(12.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(color)
        .whitespace_nowrap()
        .map(|button| {
            if primary {
                button
                    .bg(ui::accent())
                    .border_color(transparent_black())
                    .hover(|style| style.bg(ui::danger()))
            } else {
                button
                    .border_color(ui::muted().opacity(0.6))
                    .hover(|style| style.border_color(ui::accent()).text_color(ui::accent()))
            }
        })
        .child(title)
        .children(key.map(|key| {
            keycap(key, color).when(!primary, |cap| {
                cap.group_hover(id, |style| {
                    style
                        .border_color(ui::accent().opacity(0.7))
                        .text_color(ui::accent())
                })
            })
        }))
}

/// A value over its caption: the live stats and the results grid. `size` is the value's, in points.
pub(super) fn stat_cell(value: String, caption: String, color: Hsla, size: f32) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_none()
        .gap(pt(2.))
        .child(
            div()
                .font_family(ui::mono())
                .text_size(ui::code_rems(size))
                .line_height(relative(1.15))
                .font_weight(FontWeight::BOLD)
                .text_color(color)
                .child(value),
        )
        .child(
            div()
                .text_size(pt(12.))
                .text_color(ui::muted())
                .child(caption),
        )
}
