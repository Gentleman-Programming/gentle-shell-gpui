//! The Settings tab: the shortcut that opens the panel, the quotes' language,
//! the active collection and the panel's two switches.

use gentle_core::typer::Lang;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::h_flex;
use gpui_kit::*;

use super::super::TyperView;
use super::super::parts::pt;
use super::{Tab, link, section};
use crate::features::workspace::ToggleTyper;
use crate::shared::{language, ui};

/// The keys that open the panel, one text per chord, from the live keymap; empty when nothing is bound.
pub(super) fn toggle_keys(cx: &App) -> Vec<String> {
    ui::action_keys(&ToggleTyper, None, cx)
        .map(|keys| keys.split(' ').map(String::from).collect())
        .unwrap_or_default()
}

impl TyperView {
    pub(super) fn render_settings(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let session = &self.session;
        let text = |key| language::text(cx, key);
        let keys = toggle_keys(cx);
        let shortcut = h_flex()
            .flex_none()
            .gap(pt(4.))
            .children(keys.into_iter().map(|key| {
                div()
                    .px(pt(7.))
                    .py(pt(3.))
                    .rounded(pt(5.))
                    .border_1()
                    .border_color(ui::muted().opacity(0.6))
                    .font_family(ui::mono())
                    .text_size(ui::code_rems(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(key)
            }));
        let language = ui::segmented(
            "typer-language",
            &[Lang::Es.label(), Lang::En.label()],
            Some(if session.lang() == Lang::Es { 0 } else { 1 }),
            cx.listener(|this, index: &usize, _, cx| {
                let chosen = if *index == 0 { Lang::Es } else { Lang::En };
                // The selected language is where you already are.
                if this.session.lang() != chosen {
                    this.toggle_language(cx);
                }
            }),
        )
        .debug_selector(|| "typer-language".into());
        let collection = link(
            "typer-active-collection",
            format!("{} ›", session.collection().name),
        )
        .max_w(relative(0.5))
        .truncate()
        .on_click(cx.listener(|this, _, _, cx| this.show_tab(Tab::Collections, cx)));

        // The app's checkbox, with the name and what it does as its label: a click anywhere on them flips it.
        let switch = |id: &'static str, title, detail, on: bool, flip: fn(&mut Self)| {
            div().debug_selector(move || id.into()).py(pt(10.)).child(
                Checkbox::new(id)
                    .checked(on)
                    .tab_stop(false)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .gap(pt(2.))
                            .child(
                                div()
                                    .text_size(pt(13.))
                                    .line_height(relative(1.3))
                                    .child(text(title)),
                            )
                            .child(
                                div()
                                    .text_size(pt(12.))
                                    .line_height(relative(1.3))
                                    .text_color(ui::muted())
                                    .child(text(detail)),
                            ),
                    )
                    .on_click(cx.listener(move |this, _: &bool, window, cx| {
                        flip(this);
                        this.store.save_settings(&this.session);
                        // The box took the keyboard with the click: Esc must still leave the screen.
                        this.focus.focus(window, cx);
                        this.changed(cx);
                    })),
            )
        };

        div()
            .debug_selector(|| "typer-settings".into())
            .flex()
            .flex_col()
            .child(section(&text("typer.settings.shortcut")))
            .child(line(
                text("typer.settings.open_panel"),
                text("typer.settings.open_panel.detail"),
                shortcut,
            ))
            .child(section(&text("typer.settings.quotes")))
            .child(line(
                text("typer.settings.language"),
                text("typer.settings.language.detail"),
                language,
            ))
            .child(line(
                text("typer.settings.collection"),
                text("typer.settings.collection.detail"),
                collection,
            ))
            .child(section(&text("typer.settings.panel")))
            .child(switch(
                "typer-switch-ghost",
                "typer.settings.ghost",
                "typer.settings.ghost.detail",
                session.shows_ghost,
                |this| this.session.shows_ghost = !this.session.shows_ghost,
            ))
            .child(switch(
                "typer-switch-caret",
                "typer.settings.caret",
                "typer.settings.caret.detail",
                session.smooth_caret,
                |this| this.session.smooth_caret = !this.session.smooth_caret,
            ))
    }
}

/// A setting: its name over what it does, its control at the end, a thin line under it.
fn line(title: String, detail: String, control: impl IntoElement) -> Div {
    h_flex()
        .justify_between()
        .gap(pt(12.))
        .py(pt(10.))
        .border_b_1()
        .border_color(ui::border())
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap(pt(2.))
                .child(
                    div()
                        .text_size(pt(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(title),
                )
                .child(
                    div()
                        .text_size(pt(12.))
                        .text_color(ui::muted())
                        .child(detail),
                ),
        )
        .child(control)
}
