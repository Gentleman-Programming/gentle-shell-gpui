//! Passive notebook cells: even links and images are just source text.
use gentle_core::notebook::{self, Cell, Error, Kind, OutputKind};
use gpui_kit::component::input::Rope;
use gpui_kit::component::v_flex;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::shared::{language, ui};

pub(super) type Preview = Result<Vec<Cell>, Error>;

pub(super) fn snapshot(text: &Rope) -> Preview {
    if text.len() > notebook::MAX_BYTES {
        return Err(Error::TooLarge);
    }
    notebook::parse(&text.to_string())
}

pub(super) fn render(preview: &Preview, cx: &App) -> impl IntoElement {
    let column = v_flex()
        .id("notebook-preview")
        .size_full()
        .overflow_y_scroll()
        .overflow_x_scroll()
        .gap_3()
        .p_4()
        .text_color(ui::fg())
        .text_size(rems(14. / 16.));
    let message = match preview {
        Err(Error::Invalid) => "files.notebook.invalid",
        Err(Error::TooLarge) => "files.notebook.large",
        Ok(cells) if cells.is_empty() => "files.notebook.empty",
        Ok(cells) => return column.children(cells.iter().map(|cell| render_cell(cell, cx))),
    };
    column.child(language::text(cx, message))
}

fn render_cell(cell: &Cell, cx: &App) -> Div {
    let code = cell.kind == Kind::Code;
    let mut label = language::text(
        cx,
        match cell.kind {
            Kind::Markdown => "files.notebook.markdown",
            Kind::Raw => "files.notebook.raw",
            Kind::Code => "files.notebook.code",
        },
    );
    if code {
        if let Some(count) = cell.execution_count {
            label.push_str(&format!(" [{count}]"));
        }
        if cell.has_outputs() {
            label.push_str(" · ");
            label.push_str(&language::text(cx, "files.notebook.outputs"));
        }
    }
    v_flex()
        .w_full()
        .flex_none()
        .rounded_xl()
        .p_3()
        .gap_2()
        .when(code, |d| d.bg(ui::surface()))
        .child(
            div()
                .text_size(rems(12. / 16.))
                .text_color(ui::muted())
                .child(label),
        )
        .child(
            div()
                .when(code, |d| {
                    d.font_family(ui::mono()).text_size(ui::code_rems(12.5))
                })
                .child(cell.source.clone()),
        )
        .when(code, |d| {
            d.children(cell.outputs.iter().map(|output| {
                let key = match output.kind {
                    OutputKind::Stdout => "files.notebook.stdout",
                    OutputKind::Stderr => "files.notebook.stderr",
                    OutputKind::Failure => "files.notebook.error",
                    OutputKind::Plain => "files.notebook.plain",
                    OutputKind::Unsupported => "files.notebook.unsupported",
                };
                let mut title = language::text(cx, key);
                if output.rich && output.kind != OutputKind::Unsupported {
                    title.push_str(" · ");
                    title.push_str(&language::text(cx, "files.notebook.rich"));
                }
                if output.truncated {
                    title.push_str(" · ");
                    title.push_str(&language::text(cx, "files.notebook.truncated"));
                }
                v_flex()
                    .gap_1()
                    .text_size(rems(12. / 16.))
                    .child(div().text_color(ui::muted()).child(title))
                    .when(!output.text.is_empty(), |d| {
                        d.child(
                            div()
                                .font_family(ui::mono())
                                .text_size(ui::code_rems(12.5))
                                .child(output.text.clone()),
                        )
                    })
            }))
            .when(cell.omitted, |d| {
                d.child(language::text(cx, "files.notebook.omitted"))
            })
        })
}
