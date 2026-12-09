//! Dictation's Language page: the spoken language, chosen from a list
//! (Automatic, or one of the active model's languages, each by its name in
//! the interface language). With Automatic the model works out the
//! language on its own; a language from the list is what the model is
//! told. It is the server's setting, changed through `dictation::change`.

use gentle_core::dictation::{self as rules, LanguageChoice, ModelLanguages};
use gpui_kit::assets::IconName;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use pi_rpc::remote::dictation::CatalogEntry;
use serde_json::json;

use super::SettingsView;
use super::dictation::{settings, status};
use super::layout::{section_described, setting};
use crate::features::dictation;
use crate::shared::button::ActionButton;
use crate::shared::language;

/// How tall the language menus grow before they scroll (at 100 %).
const MENU_HEIGHT: f32 = 320.;

/// The catalog's entry for the active model, once both are known.
fn active_model(cx: &App) -> Option<CatalogEntry> {
    let state = dictation::get(cx)?;
    let model = state.status()?.settings.model.clone()?;
    state.catalog().iter().find(|m| m.id == model).cloned()
}

/// Speak `code` from now on (`None`: detect it), unless it already is.
pub(super) fn pick_language(code: Option<String>, cx: &mut App) {
    if settings(cx).language != code {
        dictation::change(json!({ "language": code }), cx);
    }
}

/// Whether the chosen model's languages can be listed yet.
fn model_languages(cx: &App) -> ModelLanguages {
    let Some(state) = dictation::get(cx) else {
        return ModelLanguages::NoModel;
    };
    let chosen = state.status().and_then(|s| s.settings.model.clone());
    rules::model_languages(
        chosen.is_some(),
        state.catalog_known(),
        chosen.is_some_and(|model| state.catalog().iter().any(|m| m.id == model)),
    )
}

impl SettingsView {
    /// The spoken language: Automatic, or one of the active model's
    /// languages (and a fixed one chosen earlier that it doesn't list,
    /// so the list still shows what is saved).
    pub(super) fn dictation_language_section(&self, cx: &mut Context<Self>) -> Div {
        let ui_language = language::code(cx);
        let connected = status(cx).is_some();
        let current = settings(cx).language;
        let model = active_model(cx);
        let codes = model
            .as_ref()
            .map(|m| m.languages.clone())
            .unwrap_or_default();
        let kept: Vec<String> = current.iter().cloned().collect();
        let not_in_model = language::text(cx, "settings.dictation.language.not_in_model");
        let label_of = |choice: &LanguageChoice| {
            if codes.contains(&choice.code) {
                choice.name.clone()
            } else {
                not_in_model.replace("{}", &choice.name)
            }
        };
        let entries: Vec<(Option<String>, String)> =
            std::iter::once((None, language::text(cx, "settings.dictation.language.auto")))
                .chain(
                    rules::language_choices(&codes, &kept, &ui_language)
                        .iter()
                        .map(|choice| (Some(choice.code.clone()), label_of(choice))),
                )
                .collect();
        let shown = entries
            .iter()
            .find(|(code, _)| *code == current)
            .map(|(_, label)| label.clone())
            .unwrap_or_default();
        let languages = model_languages(cx);
        let hint = match languages {
            ModelLanguages::Known => "settings.dictation.language.hint",
            ModelLanguages::Loading => "settings.dictation.language.loading",
            ModelLanguages::NoModel => "settings.dictation.language.no_model",
        };
        let picker = ActionButton::new("dictation-language-select")
            .debug_selector(|| "dictation-language-select".into())
            .small()
            .w_full()
            .label(shown)
            .dropdown_caret(true)
            .disabled(!connected)
            .loading(languages == ModelLanguages::Loading)
            .dropdown_menu(move |menu, _, _| {
                entries.iter().fold(
                    menu.scrollable(true).max_h(px(MENU_HEIGHT)),
                    |menu, (code, label)| {
                        let pick = code.clone();
                        menu.item(
                            PopupMenuItem::new(label.clone())
                                .checked(*code == current)
                                .on_click(move |_, _, cx| pick_language(pick.clone(), cx)),
                        )
                    },
                )
            });
        section_described(
            IconName::Languages,
            language::text(cx, "settings.dictation.language.section"),
            language::text(cx, "settings.dictation.language.description"),
        )
        .child(
            setting(
                language::text(cx, "settings.dictation.language.title"),
                Some(language::text(cx, hint).into()),
                div()
                    .when(languages == ModelLanguages::Loading, |picker| {
                        picker.debug_selector(|| "dictation-language-loading".into())
                    })
                    .w(rems(240. / 16.))
                    .max_w_full()
                    .min_w_0()
                    .child(picker),
            )
            .when(!connected, |row| row.opacity(0.6)),
        )
    }
}
