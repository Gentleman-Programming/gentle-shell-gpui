//! The Configuration screen's building blocks: a titled card and its rows.

use gpui_kit::assets::IconName;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Icon, Sizable as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::shared::ui;

pub(super) fn row(label: &'static str, value: impl Into<SharedString>) -> impl IntoElement {
    labelled(label).child(
        div()
            .debug_selector(move || format!("settings-value-{label}"))
            .flex_1()
            .min_w_0()
            .text_size(ui::code_rems(12.))
            .font_family(ui::mono())
            .text_color(ui::fg())
            .child(value.into()),
    )
}

/// A row whose value is still being checked: a small spinner and `text`.
pub(super) fn pending_row(label: &'static str, text: &'static str) -> impl IntoElement {
    labelled(label).child(
        h_flex()
            .flex_1()
            .min_w_0()
            .gap_2()
            .text_xs()
            .text_color(ui::muted())
            .child(Spinner::new().xsmall().color(ui::muted()))
            .child(text),
    )
}

fn labelled(label: &'static str) -> Div {
    columns(label, true)
        .py_1()
        .border_b_1()
        .border_color(ui::border().opacity(0.5))
}

/// Editable values and continuation rows on the Agents page use the same
/// responsive label column as the read-only values, without their divider.
pub(super) fn aligned_control(label: &'static str, control: impl IntoElement) -> Div {
    columns(label, false)
        .py_1()
        .child(div().flex_1().min_w_0().child(control))
}

fn columns(label: &'static str, truncate: bool) -> Div {
    h_flex().w_full().min_w_0().gap_3().items_start().child(
        div()
            .w(relative(0.32))
            .max_w(rems(180. / 16.))
            .flex_shrink_0()
            .when(truncate, |d| d.truncate())
            .text_xs()
            .text_color(ui::muted())
            .child(label),
    )
}

pub(super) fn section(icon: IconName, title: &'static str) -> Div {
    ui::card().gap_0p5().p_4().child(
        h_flex()
            .pb_2()
            .gap_2()
            .child(Icon::new(icon).xsmall().text_color(ui::champagne()))
            .child(ui::section_label(title)),
    )
}

pub(super) fn or_dash(value: &Option<String>, fallback: &str) -> String {
    value.clone().unwrap_or_else(|| fallback.to_string())
}

/// A labelled control row, like the Notifications switches.
pub(super) fn control(label: &'static str, dim: bool, control: impl IntoElement) -> Div {
    h_flex()
        .pt_2()
        .gap_2()
        .child(
            div()
                .w(rems(120. / 16.))
                .flex_shrink_0()
                .text_xs()
                .text_color(if dim { ui::faint() } else { ui::muted() })
                .child(label),
        )
        .child(control)
}
