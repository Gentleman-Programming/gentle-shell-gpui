//! The Collections tab: every collection, favorites first, with its star; a
//! click chooses. Under the list, the files that could not be used and the
//! import and folder buttons.

use gpui_kit::component::h_flex;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::super::TyperView;
use super::super::parts::{action_button, on_accent, pt};
use crate::shared::{language, ui};

impl TyperView {
    pub(super) fn render_collections(
        &mut self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let session = &self.session;
        let text = |key| language::text(cx, key);
        let lang = session.lang();
        let rows = session
            .sorted_collections()
            .into_iter()
            .enumerate()
            .map(|(index, collection)| {
                let active = collection.id == session.collection().id;
                let favorite = session.is_favorite(&collection.id);
                let quotes = collection.quotes(lang).len();
                let count = if quotes == 1 {
                    text("typer.collections.quote")
                } else {
                    text("typer.collections.quotes").replace("{}", &quotes.to_string())
                };
                let count = if active {
                    format!("{count} · {}", text("typer.collections.active"))
                } else {
                    count
                };
                let (chosen, starred) = (collection.clone(), collection.id.clone());
                let star = div()
                    .id(("typer-star", index))
                    .debug_selector(move || format!("typer-star-{index}"))
                    .flex_none()
                    .w(pt(16.))
                    .text_size(pt(14.))
                    .map(|star| {
                        if active {
                            star
                        } else if favorite {
                            star.text_color(ui::warning())
                        } else {
                            star.text_color(ui::muted())
                                .hover(|style| style.text_color(ui::warning()))
                        }
                    })
                    .child(if favorite { "★" } else { "☆" })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        // The star is not the row: it chooses nothing.
                        cx.stop_propagation();
                        this.session.toggle_favorite(&starred);
                        this.store.save_settings(&this.session);
                        this.changed(cx);
                    }));
                let tag = collection.id.strip_prefix("file:").map(|file| {
                    div()
                        .min_w_0()
                        .truncate()
                        .px(pt(5.))
                        .py(px(1.))
                        .rounded(px(3.))
                        .border_1()
                        .border_color(if active {
                            on_accent()
                        } else {
                            ui::muted().opacity(0.6)
                        })
                        .font_family(ui::mono())
                        .text_size(ui::code_rems(11.))
                        .when(!active, |tag| tag.text_color(ui::muted()))
                        .child(file.to_string())
                });
                h_flex()
                    .id(("typer-collection-row", index))
                    .debug_selector(move || format!("typer-collection-row-{index}"))
                    .flex_none()
                    .gap(pt(10.))
                    .px(pt(12.))
                    .py(pt(6.))
                    .rounded(pt(6.))
                    .cursor_pointer()
                    .map(|row| {
                        if active {
                            row.bg(ui::accent()).text_color(on_accent())
                        } else {
                            row.hover(|style| style.bg(ui::accent().opacity(0.15)))
                        }
                    })
                    .child(star)
                    .child(
                        div()
                            .flex_none()
                            .max_w(relative(0.5))
                            .truncate()
                            .text_size(pt(15.))
                            .when(active, |name| name.font_weight(FontWeight::BOLD))
                            .child(collection.name.clone()),
                    )
                    .children(tag)
                    .child(div().flex_1())
                    .child(
                        div()
                            .flex_none()
                            .text_size(pt(12.))
                            .when(!active, |count| count.text_color(ui::muted()))
                            .child(count),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.session.choose(chosen.clone());
                        this.store.save_settings(&this.session);
                        this.changed(cx);
                    }))
            })
            .collect::<Vec<_>>();
        let problems = session.problems().iter().map(|problem| {
            let why = problem.message.render(&text);
            format!("{}: {why}", problem.file)
        });
        let notes = problems
            .chain(self.import_note.clone())
            .map(|note| {
                div()
                    .text_size(pt(12.))
                    .text_color(ui::danger())
                    .child(note)
            })
            .collect::<Vec<_>>();

        div()
            .debug_selector(|| "typer-collections".into())
            .flex()
            .flex_col()
            .gap(pt(14.))
            .child(
                div()
                    .id("typer-collection-list")
                    .flex()
                    .flex_col()
                    .gap(pt(2.))
                    .mt(pt(20.))
                    .h(pt(280.))
                    .p(pt(6.))
                    .rounded(pt(10.))
                    .border_1()
                    .border_color(ui::border())
                    .overflow_y_scroll()
                    .children(rows),
            )
            .children(notes)
            .child(
                h_flex()
                    .flex_wrap()
                    .gap(pt(10.))
                    .child(
                        action_button(
                            "typer-collections-import",
                            text("typer.collections.import"),
                            None,
                            true,
                        )
                        .debug_selector(|| "typer-collections-import".into())
                        .on_click(cx.listener(|this, _, window, cx| this.import(window, cx))),
                    )
                    .child(
                        action_button(
                            "typer-collections-folder",
                            text("typer.collections.open_folder"),
                            None,
                            false,
                        )
                        .debug_selector(|| "typer-collections-folder".into())
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Ok(folder) = this.store.collections_folder() {
                                cx.open_with_system(&folder);
                            }
                        })),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_size(pt(12.))
                            .text_color(ui::muted())
                            .child(text("typer.collections.hint")),
                    ),
            )
    }
}
