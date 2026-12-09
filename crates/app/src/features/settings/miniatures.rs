//! The miniatures Configuration › Appearance draws on each choice: an agent
//! pane (conversation, composer, task list) at a few px per em, in the
//! active theme's tokens (a theme's own, for the theme library); a
//! background's fit; two panels with their edge. Schematic on purpose: text
//! is drawn as lines, so nothing here needs translating.

use gentle_core::input_style::InputStyle;
use gentle_core::todo_view::TodoStyle;
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::shared::backdrop::model::Fit;
use crate::shared::themes;
use crate::shared::ui::{self, Palette};

/// The miniature's em, in px at 100 %, and the palette it draws in: every
/// length below is a multiple of the em, so a miniature is the same drawing
/// at any size.
#[derive(Clone, Copy)]
struct Em {
    px: f32,
    p: Palette,
}

impl Em {
    /// `px` per em in the active theme's palette.
    fn active(px: f32) -> Self {
        Self {
            px,
            p: themes::palette(|p| *p),
        }
    }

    fn r(self, n: f32) -> Rems {
        rems(self.px * n / 16.)
    }
}

/// What a pane miniature shows.
#[derive(Clone, Copy)]
pub(super) struct Look {
    pub input: InputStyle,
    pub todo: Option<TodoStyle>,
    /// The conversation as a centered reading column.
    pub reading: bool,
}

/// An input style's miniature: the end of a conversation over its composer.
pub(super) fn input(style: InputStyle) -> Div {
    pane(
        Look {
            input: style,
            todo: None,
            reading: false,
        },
        Em::active(7.),
        rems(5.6),
    )
}

/// A conversation width's miniature, with the composer in use.
pub(super) fn width(input: InputStyle, reading: bool) -> Div {
    pane(
        Look {
            input,
            todo: None,
            reading,
        },
        Em::active(6.),
        rems(5.4),
    )
}

/// A task list's miniature, in the composer and width in use.
pub(super) fn task_list(input: InputStyle, todo: TodoStyle, reading: bool) -> Div {
    pane(
        Look {
            input,
            todo: Some(todo),
            reading,
        },
        Em::active(6.),
        rems(7.4),
    )
}

/// A line standing for text: `width` ems long.
fn bar(em: Em, width: f32, color: Hsla) -> Div {
    div()
        .flex_none()
        .w(em.r(width))
        .h(em.r(0.42))
        .rounded_full()
        .bg(color)
}

/// A line standing for text across a share of its row.
fn text_line(em: Em, share: f32, color: Hsla) -> Div {
    div()
        .w(relative(share))
        .h(em.r(0.42))
        .rounded_full()
        .bg(color)
}

fn ink(em: Em) -> Hsla {
    em.p.fg.opacity(0.55)
}

fn quiet(em: Em) -> Hsla {
    em.p.muted.opacity(0.55)
}

fn icon(em: Em, name: IconName, color: Hsla) -> Icon {
    Icon::new(name).size(em.r(1.1)).text_color(color)
}

/// The task list's progress ring.
fn ring(em: Em) -> impl IntoElement {
    ui::progress_ring(0.4, em.p.accent, false, em.r(1.))
}

fn pane(look: Look, em: Em, height: Rems) -> Div {
    let todo = look.todo;
    let conversation = conversation(em, todo == Some(TodoStyle::Card))
        .size_full()
        .when(look.reading, |d| d.max_w(em.r(27.)));
    h_flex()
        .relative()
        .w_full()
        .h(height)
        .items_stretch()
        .overflow_hidden()
        .rounded_lg()
        .bg(em.p.panel)
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .h_full()
                .when(todo == Some(TodoStyle::Line), |d| d.child(line(em)))
                .child(
                    v_flex()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .items_center()
                        .child(conversation),
                )
                .child(dock(look, em)),
        )
        .when(todo == Some(TodoStyle::Panel), |d| d.child(panel(em)))
        .when(todo == Some(TodoStyle::Island), |d| d.child(island(em)))
        .when(todo == Some(TodoStyle::Corner), |d| d.child(corner(em)))
}

/// A question, a tool step, a code block and the answer, bottom-aligned
/// like the real conversation.
fn conversation(em: Em, task_card: bool) -> Div {
    v_flex()
        .justify_end()
        .gap(em.r(0.55))
        .px(em.r(1.))
        .pt(em.r(1.))
        .pb(em.r(0.6))
        .overflow_hidden()
        .child(
            h_flex().w_full().justify_end().child(
                v_flex()
                    .w(relative(0.62))
                    .gap(em.r(0.35))
                    .px(em.r(0.7))
                    .py(em.r(0.55))
                    .rounded(em.r(0.7))
                    .bg(em.p.raised)
                    .child(text_line(em, 1., ink(em)))
                    .child(text_line(em, 0.6, ink(em))),
            ),
        )
        .child(
            h_flex()
                .gap(em.r(0.4))
                .child(icon(em, IconName::Check, em.p.success))
                .child(bar(em, 9., quiet(em))),
        )
        .child(
            v_flex()
                .gap(em.r(0.4))
                .px(em.r(0.7))
                .py(em.r(0.55))
                .rounded(em.r(0.5))
                .bg(em.p.well)
                .child(
                    h_flex()
                        .gap(em.r(0.4))
                        .child(bar(em, 1.6, em.p.accent.opacity(0.8)))
                        .child(bar(em, 5., ink(em))),
                )
                .child(
                    h_flex()
                        .pl(em.r(1.6))
                        .gap(em.r(0.4))
                        .child(bar(em, 1.6, em.p.accent.opacity(0.8)))
                        .child(bar(em, 6., em.p.info.opacity(0.7))),
                )
                .child(bar(em, 0.6, ink(em))),
        )
        .child(
            v_flex()
                .gap(em.r(0.35))
                .child(text_line(em, 0.92, ink(em)))
                .child(text_line(em, 0.55, ink(em))),
        )
        .when(task_card, |d| d.child(task_card_view(em)))
}

/// The composer at the pane's foot, with what a task list puts there.
fn dock(look: Look, em: Em) -> Div {
    let flush = matches!(look.input, InputStyle::Bar | InputStyle::Prompt);
    let todo = look.todo;
    let mut inner = v_flex()
        .relative()
        .w_full()
        .when(look.reading && !flush, |d| d.max_w(em.r(27.)))
        .when(!flush, |d| d.px(em.r(1.)).pb(em.r(0.8)));
    if todo == Some(TodoStyle::Board) {
        inner = inner.child(div().when(flush, |d| d.px(em.r(1.))).child(board(em)));
    }
    inner = inner.child(composer(look.input, em, todo == Some(TodoStyle::Chip)));
    if todo == Some(TodoStyle::Drawer) {
        inner = inner.child(drawer(em));
    }
    h_flex().w_full().justify_center().child(inner)
}

fn send(em: Em) -> Div {
    div()
        .flex_none()
        .size(em.r(1.9))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(em.p.accent)
        .child(icon(em, IconName::ArrowUp, em.p.popover))
}

fn round(em: Em, name: IconName, filled: bool) -> Div {
    div()
        .flex_none()
        .size(em.r(1.75))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .when(filled, |d| d.bg(em.p.well))
        .child(icon(em, name, em.p.muted))
}

/// A model or effort chip: a short line on a pill (bare in Bar).
fn chip(em: Em, width: f32, filled: bool) -> Div {
    h_flex()
        .flex_none()
        .px(em.r(0.5))
        .py(em.r(0.3))
        .rounded_full()
        .when(filled, |d| d.bg(em.p.well))
        .child(bar(em, width, quiet(em)))
}

/// The task list's chip beside the model: its ring and count.
fn task_chip(em: Em) -> Div {
    h_flex()
        .flex_none()
        .gap(em.r(0.3))
        .px(em.r(0.5))
        .py(em.r(0.2))
        .rounded_full()
        .bg(em.p.well)
        .child(ring(em))
        .child(bar(em, 1.2, quiet(em)))
}

fn composer(style: InputStyle, em: Em, task: bool) -> Div {
    let row = || {
        h_flex()
            .w_full()
            .min_w_0()
            .gap(em.r(0.4))
            .mt(em.r(0.55))
            .overflow_hidden()
    };
    match style {
        InputStyle::Card => v_flex()
            .w_full()
            .child(
                v_flex()
                    .w_full()
                    .px(em.r(0.8))
                    .pt(em.r(0.7))
                    .pb(em.r(0.6))
                    .rounded(em.r(0.85))
                    .bg(em.p.surface)
                    .border_1()
                    .border_color(em.p.border)
                    .child(text_line(em, 0.7, ink(em)))
                    .child(
                        row()
                            .child(round(em, IconName::Plus, false))
                            .child(chip(em, 2.4, true))
                            .child(chip(em, 1.2, true))
                            .when(task, |d| d.child(task_chip(em)))
                            .child(div().flex_1())
                            .child(send(em)),
                    ),
            )
            .child(
                div()
                    .mt(em.r(0.45))
                    .pl(em.r(0.3))
                    .child(bar(em, 8., quiet(em))),
            ),
        InputStyle::Bar => v_flex()
            .w_full()
            .px(em.r(1.))
            .pt(em.r(0.7))
            .pb(em.r(0.55))
            .border_t_1()
            .border_color(em.p.border)
            .child(text_line(em, 0.7, ink(em)))
            .child(
                row()
                    .child(round(em, IconName::Plus, false))
                    .child(chip(em, 2.4, false))
                    .child(chip(em, 1.2, false))
                    .when(task, |d| d.child(task_chip(em)))
                    .child(chip(em, 3., false))
                    .child(div().flex_1())
                    .child(
                        div()
                            .flex_none()
                            .px(em.r(0.45))
                            .py(em.r(0.1))
                            .rounded(em.r(0.3))
                            .bg(em.p.well)
                            .font_family(ui::mono())
                            .text_size(em.r(0.8))
                            .text_color(em.p.muted)
                            .child("↵"),
                    ),
            ),
        InputStyle::Prompt => v_flex()
            .w_full()
            .child(
                h_flex()
                    .mx(em.r(1.))
                    .mb(em.r(0.55))
                    .gap(em.r(0.45))
                    .px(em.r(0.7))
                    .py(em.r(0.5))
                    .rounded(em.r(0.45))
                    .border_1()
                    .border_color(em.p.border)
                    .child(
                        div()
                            .flex_none()
                            .font_family(ui::mono())
                            .text_size(em.r(0.95))
                            .text_color(em.p.accent)
                            .child("❯"),
                    )
                    .child(div().flex_1().min_w_0().child(text_line(em, 0.8, ink(em)))),
            )
            .child(
                h_flex()
                    .w_full()
                    .gap(em.r(1.2))
                    .px(em.r(1.4))
                    .py(em.r(0.45))
                    .overflow_hidden()
                    .bg(em.p.well)
                    .child(bar(em, 5., quiet(em)))
                    .child(bar(em, 1.8, quiet(em)))
                    .child(bar(em, 3.6, quiet(em)))
                    .when(task, |d| d.child(bar(em, 2., em.p.accent.opacity(0.7))))
                    .child(div().flex_1())
                    .child(bar(em, 2., quiet(em))),
            ),
        InputStyle::Pill => h_flex()
            .w_full()
            .gap(em.r(0.5))
            .pl(em.r(0.4))
            .pr(em.r(0.35))
            .py(em.r(0.3))
            .rounded_full()
            .bg(em.p.surface)
            .border_1()
            .border_color(em.p.border)
            .child(round(em, IconName::Plus, false))
            .child(div().flex_1().min_w_0().child(text_line(em, 0.85, ink(em))))
            .when(task, |d| d.child(task_chip(em)))
            .child(send(em)),
        InputStyle::Soft => v_flex()
            .w_full()
            .px(em.r(0.9))
            .pt(em.r(0.8))
            .pb(em.r(0.6))
            .rounded(em.r(1.25))
            .bg(em.p.surface)
            .child(text_line(em, 0.7, ink(em)))
            .child(
                row()
                    .child(round(em, IconName::Plus, true))
                    .child(round(em, IconName::Cpu, true))
                    .when(task, |d| d.child(task_chip(em)))
                    .child(div().flex_1())
                    .child(send(em)),
            ),
    }
}

/// One task: its dot and a line, done (struck in `success`), current
/// (`accent`) or waiting.
fn task(em: Em, index: usize) -> Div {
    const WIDTHS: [f32; 5] = [6., 7.5, 7., 4.5, 5.];
    let (dot, fill, text) = match index {
        0 | 1 => (em.p.success, Some(em.p.success), quiet(em)),
        2 => (
            em.p.accent,
            Some(em.p.accent.opacity(0.5)),
            em.p.fg.opacity(0.8),
        ),
        _ => (em.p.muted, None, ink(em)),
    };
    h_flex()
        .gap(em.r(0.45))
        .overflow_hidden()
        .child(
            div()
                .flex_none()
                .size(em.r(0.8))
                .rounded_full()
                .border_1()
                .border_color(dot)
                .when_some(fill, |d, fill| d.bg(fill)),
        )
        .child(bar(em, WIDTHS[index % WIDTHS.len()], text))
}

fn tasks(em: Em, count: usize) -> impl Iterator<Item = Div> {
    (0..count).map(move |index| task(em, index))
}

fn header(em: Em) -> Div {
    h_flex()
        .gap(em.r(0.4))
        .pb(em.r(0.15))
        .child(ring(em))
        .child(bar(em, 3., ink(em)))
}

/// A floating card's look: `surface` on a hairline.
fn floating(em: Em, radius: f32) -> Div {
    div()
        .bg(em.p.surface)
        .border_1()
        .border_color(em.p.border)
        .rounded(em.r(radius))
}

fn island(em: Em) -> Div {
    h_flex()
        .absolute()
        .top(em.r(0.6))
        .left_0()
        .right_0()
        .justify_center()
        .child(
            floating(em, 99.)
                .flex()
                .items_center()
                .gap(em.r(0.45))
                .px(em.r(0.8))
                .py(em.r(0.3))
                .child(ring(em))
                .child(bar(em, 8., ink(em))),
        )
}

fn line(em: Em) -> Div {
    v_flex()
        .w_full()
        .flex_none()
        .child(
            div()
                .w_full()
                .h(em.r(0.25))
                .bg(em.p.well)
                .child(div().w(relative(0.4)).h_full().bg(em.p.accent)),
        )
        .child(
            h_flex()
                .gap(em.r(0.45))
                .px(em.r(1.25))
                .py(em.r(0.45))
                .child(ring(em))
                .child(bar(em, 8., ink(em)))
                .child(bar(em, 1.4, quiet(em))),
        )
}

fn corner(em: Em) -> Div {
    floating(em, 0.6)
        .absolute()
        .top(em.r(0.6))
        .right(em.r(0.6))
        .flex()
        .items_center()
        .gap(em.r(0.35))
        .px(em.r(0.55))
        .py(em.r(0.3))
        .child(ring(em))
        .child(bar(em, 1.4, quiet(em)))
}

fn task_card_view(em: Em) -> Div {
    floating(em, 0.7)
        .flex()
        .flex_col()
        .gap(em.r(0.3))
        .px(em.r(0.75))
        .py(em.r(0.55))
        .child(header(em))
        .children(tasks(em, 5))
}

fn board(em: Em) -> Div {
    floating(em, 0.7)
        .flex()
        .gap(em.r(1.))
        .mb(em.r(0.55))
        .px(em.r(0.75))
        .py(em.r(0.55))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(em.r(0.3))
                .child(header(em))
                .children(tasks(em, 4)),
        )
        .child(v_flex().flex_1().min_w_0().gap(em.r(0.35)).children(
            (0..3).flat_map(move |_| [bar(em, 2.5, em.p.faint), bar(em, 4.5, quiet(em))]),
        ))
}

fn drawer(em: Em) -> Div {
    floating(em, 99.)
        .absolute()
        .right(em.r(1.7))
        .top(em.r(-1.))
        .size(em.r(2.))
        .flex()
        .items_center()
        .justify_center()
        .child(ring(em))
}

fn panel(em: Em) -> Div {
    v_flex()
        .w(em.r(11.5))
        .flex_none()
        .h_full()
        .gap(em.r(0.35))
        .px(em.r(0.75))
        .py(em.r(0.9))
        .overflow_hidden()
        .bg(em.p.well)
        .child(header(em))
        .children(tasks(em, 5))
        .children((0..2).flat_map(move |_| {
            [
                div().pt(em.r(0.4)).child(bar(em, 2.5, em.p.faint)),
                bar(em, 5., quiet(em)),
            ]
        }))
}

/// A theme library tile: the theme's window ground (its sky, for an
/// animated theme) round a pane drawn in its palette with the composer in
/// use, over its terminal colors.
pub(super) fn theme(
    p: Palette,
    input: InputStyle,
    sky: Option<(Hsla, Hsla)>,
    swatches: impl IntoIterator<Item = Hsla>,
) -> Div {
    let em = Em { px: 5., p };
    v_flex()
        .w_full()
        .gap(em.r(0.7))
        .p(em.r(0.8))
        .bg(p.window_bg)
        .when_some(sky, |d, (top, bottom)| {
            d.bg(linear_gradient(
                180.,
                linear_color_stop(top, 0.),
                linear_color_stop(bottom, 1.),
            ))
        })
        .child(
            pane(
                Look {
                    input,
                    todo: None,
                    reading: false,
                },
                em,
                rems(4.4),
            )
            .rounded(em.r(1.)),
        )
        .child(
            h_flex().gap(em.r(0.6)).px(em.r(0.4)).children(
                swatches
                    .into_iter()
                    .map(move |c| div().size(em.r(1.1)).rounded_full().bg(c)),
            ),
        )
}

/// A background's fit: a picture (a gradient with its icon) in the window's
/// ground, covering it, contained, at its own size or tiled.
pub(super) fn background_fit(fit: Fit) -> Div {
    let em = Em::active(6.);
    let picture = move || {
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .bg(linear_gradient(
                160.,
                linear_color_stop(em.p.accent.opacity(0.75), 0.),
                linear_color_stop(em.p.info.opacity(0.75), 1.),
            ))
            .child(icon(em, IconName::Image, em.p.fg.opacity(0.8)))
    };
    let frame = h_flex()
        .relative()
        .w_full()
        .h(rems(4.6))
        .items_center()
        .justify_center()
        .overflow_hidden()
        .bg(em.p.well);
    match fit {
        // Larger than the frame both ways: it fills it and is cut.
        Fit::Cover => frame.child(
            picture()
                .absolute()
                .left(relative(-0.1))
                .top(relative(-0.3))
                .w(relative(1.2))
                .h(relative(1.6)),
        ),
        Fit::Contain => frame.child(picture().h_full().w(relative(0.4))),
        Fit::Center => frame.child(
            picture()
                .w(relative(0.2))
                .h(relative(0.5))
                .rounded(em.r(0.3)),
        ),
        Fit::Tile => frame
            .flex_wrap()
            .items_start()
            .justify_start()
            .children((0..10).map(move |_| picture().w(relative(0.2)).h(relative(0.5)))),
    }
}

/// Panel borders: a navigator and an agent pane on the window's ground,
/// each with the 1 px `edge` the choice draws (clear for Off).
pub(super) fn panel_borders(edge: Hsla) -> Div {
    let em = Em::active(6.);
    let panel = move || {
        v_flex()
            .h_full()
            .gap(em.r(0.55))
            .p(em.r(0.8))
            .rounded(em.r(0.9))
            .bg(em.p.panel)
            .border_1()
            .border_color(edge)
    };
    h_flex()
        .w_full()
        .h(rems(4.6))
        .items_stretch()
        .gap(em.r(0.6))
        .p(em.r(0.6))
        .bg(em.p.window_bg)
        .child(
            panel()
                .w(relative(0.32))
                .flex_none()
                .child(bar(em, 2.5, em.p.faint))
                .children([4., 3.5, 4.5].map(|width| bar(em, width, quiet(em)))),
        )
        .child(
            panel()
                .flex_1()
                .min_w_0()
                .child(text_line(em, 0.8, ink(em)))
                .child(text_line(em, 0.55, ink(em)))
                .child(div().flex_1())
                .child(div().w_full().h(em.r(1.6)).rounded_full().bg(em.p.surface)),
        )
}
