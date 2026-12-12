//! The collection picker: a filter typed in place over the list, favorites
//! first. Its keys are `PanelKey`'s; every row and the import link take a click.

use gpui_kit::component::h_flex;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::TyperView;
use super::parts::{key_hint, label, on_accent, pt};
use crate::shared::{language, ui};

impl TyperView {
    pub(super) fn render_picker(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let session = &self.session;
        let filter = session.filter();
        let matches = session.matches();
        let text = |key| language::text(cx, key);
        // shortcut: a list taller than the window scrolls with the card and does not follow the selection; scroll to it if people import dozens of collections.
        let rows = matches.iter().enumerate().map(|(index, collection)| {
            let selected = index == session.selection();
            h_flex()
                .id(("typer-row", index))
                .debug_selector(move || format!("typer-row-{index}"))
                .gap(pt(8.))
                .px(pt(12.))
                .py(pt(6.))
                .rounded(pt(6.))
                .cursor_pointer()
                .text_size(pt(15.))
                .map(|row| {
                    if selected {
                        row.bg(ui::accent())
                            .text_color(on_accent())
                            .font_weight(FontWeight::BOLD)
                    } else {
                        row.hover(|style| style.bg(ui::accent().opacity(0.15)))
                    }
                })
                .when(session.is_favorite(&collection.id), |row| row.child("★"))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(collection.name.clone()),
                )
                .when(collection.id == session.collection().id, |row| {
                    row.child(div().text_color(ui::danger()).child("✓"))
                })
                .on_click(cx.listener(move |this, _, _, cx| this.choose(Some(index), cx)))
        });
        let problems = session.problems().iter().map(|problem| {
            let why = problem.message.render(&text);
            format!("{}: {why}", problem.file)
        });
        let notes = problems.chain(self.import_note.clone()).map(|note| {
            div()
                .text_size(pt(12.))
                .text_color(ui::danger())
                .child(note)
        });

        div()
            .debug_selector(|| "typer-picker".into())
            .flex()
            .flex_col()
            .gap(pt(16.))
            .p(pt(28.))
            .child(label(&text("typer.picker.title")))
            .child(
                div()
                    .font_family(ui::mono())
                    .text_size(ui::code_rems(16.))
                    .truncate()
                    .map(|line| {
                        if filter.is_empty() {
                            line.text_color(ui::muted())
                                .child(text("typer.picker.placeholder"))
                        } else {
                            line.text_color(ui::accent()).child(filter.to_string())
                        }
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(pt(4.))
                    .when(matches.is_empty(), |list| {
                        list.child(
                            div()
                                .text_size(pt(14.))
                                .text_color(ui::muted())
                                .child(text("typer.picker.empty")),
                        )
                    })
                    .children(rows),
            )
            .children(notes)
            .child(
                h_flex().child(
                    div()
                        .id("typer-import")
                        .debug_selector(|| "typer-import".into())
                        .cursor_pointer()
                        .text_size(pt(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(ui::accent())
                        .hover(|style| style.text_color(ui::danger()))
                        .child(text("typer.picker.import"))
                        .on_click(cx.listener(|this, _, window, cx| this.import(window, cx))),
                ),
            )
            .child(
                // Narrow: the hints wrap onto more lines instead of running off the card.
                h_flex()
                    .flex_wrap()
                    .justify_end()
                    .gap_x(pt(12.))
                    .gap_y(pt(6.))
                    .child(key_hint("Ctrl+J/K", text("typer.hint.move")))
                    .child(key_hint("Ctrl+F", text("typer.hint.favorite")))
                    .child(key_hint("Ctrl+I", text("typer.hint.import")))
                    .child(key_hint("Enter", text("typer.hint.choose")))
                    .child(key_hint("Esc", text("typer.hint.back"))),
            )
    }
}
