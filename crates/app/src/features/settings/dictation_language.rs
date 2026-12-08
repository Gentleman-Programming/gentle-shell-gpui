//! Dictation's Language page: the spoken language, chosen from a list
//! (Automatic, or one of the active model's languages, each by its name in
//! the interface language), and the preferred languages Automatic chooses
//! among (only the model's; open only with Automatic and a model that takes
//! a language hint, otherwise saying why). Preferred languages need a
//! language identification model the server fetches on its own the first
//! time they are saved; its download shows here. Both are the server's
//! settings, changed through `dictation::change`.

use gentle_core::dictation::{self as rules, LanguageChoice, ModelLanguages, PreferredState};
use gpui_kit::assets::IconName;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use pi_rpc::remote::dictation::{CatalogEntry, MAX_PREFERRED};
use serde_json::json;

use super::SettingsView;
use super::dictation::{langid_progress, settings, status};
use super::layout::{Tone, note, section_described, setting, stacked};
use crate::features::dictation;
use crate::shared::button::ActionButton;
use crate::shared::{language, ui};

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

/// The preferred languages as they will stand: a change sent and not yet
/// said back counts, so quick changes build on each other.
fn preferred_now(cx: &App) -> Vec<String> {
    dictation::get(cx)
        .map(|state| state.preferred_languages())
        .unwrap_or_default()
}

/// Prefer `code` too, after the ones preferred already (at most
/// [`MAX_PREFERRED`], no repeats).
pub(super) fn prefer_language(code: String, cx: &mut App) {
    let mut preferred = preferred_now(cx);
    if preferred.contains(&code) || preferred.len() >= MAX_PREFERRED {
        return;
    }
    preferred.push(code);
    dictation::change_preferred(preferred, cx);
}

/// Stop preferring `code`.
pub(super) fn unprefer_language(code: &str, cx: &mut App) {
    let mut preferred = preferred_now(cx);
    let before = preferred.len();
    preferred.retain(|each| each != code);
    if preferred.len() != before {
        dictation::change_preferred(preferred, cx);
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

    /// Preferred languages: the ones chosen, in order, each with its
    /// remove button, and Add language (the model's others); open only
    /// with Automatic and a model that takes a hint, otherwise a note says
    /// why. Then what they need: the language identification model, and
    /// its download while it comes.
    pub(super) fn dictation_preferred_section(&self, cx: &mut Context<Self>) -> Div {
        let ui_language = language::code(cx);
        let status = status(cx).cloned();
        let connected = status.is_some();
        let settings = settings(cx);
        let model = active_model(cx);
        let codes = model
            .as_ref()
            .map(|m| m.languages.clone())
            .unwrap_or_default();
        let loading = model_languages(cx) == ModelLanguages::Loading;
        let state = rules::preferred_state(
            settings.model.is_some(),
            status
                .as_ref()
                .and_then(|s| s.capabilities.map(|c| c.language_hint)),
            model.as_ref().map(|m| m.language_hint),
            settings.language.is_none(),
        );
        let open = connected && !loading && state == PreferredState::Open;
        let preferred = preferred_now(cx);
        let full = preferred.len() >= MAX_PREFERRED;
        let additions = rules::preferred_additions(&codes, &preferred, &ui_language);

        let chosen = if preferred.is_empty() {
            div()
                .text_xs()
                .text_color(ui::muted())
                .child(language::text(cx, "settings.dictation.preferred.none"))
        } else {
            preferred
                .iter()
                .enumerate()
                .fold(h_flex().gap_1p5().flex_wrap(), |row, (ix, code)| {
                    row.child(preferred_token(
                        ix,
                        code,
                        codes.contains(code),
                        open,
                        &ui_language,
                        cx,
                    ))
                })
        };
        let add = ActionButton::new("dictation-preferred-add")
            .debug_selector(|| "dictation-preferred-add".into())
            .secondary()
            .small()
            .icon(Icon::new(IconName::Plus))
            .label(language::text(cx, "settings.dictation.preferred.add"))
            .dropdown_caret(true)
            .when(full, |button| {
                button.tooltip(
                    language::text(cx, "settings.dictation.preferred.full")
                        .replace("{}", &MAX_PREFERRED.to_string()),
                )
            })
            .disabled(!open || full || additions.is_empty())
            .dropdown_menu(move |menu, _, _| {
                additions.iter().fold(
                    menu.scrollable(true).max_h(px(MENU_HEIGHT)),
                    |menu, choice| {
                        let code = choice.code.clone();
                        menu.item(
                            PopupMenuItem::new(choice.name.clone())
                                .on_click(move |_, _, cx| prefer_language(code.clone(), cx)),
                        )
                    },
                )
            });
        let why = match state {
            // While the model's languages load, no reason: they're coming.
            _ if loading => None,
            PreferredState::Open => None,
            PreferredState::NoModel => Some("settings.dictation.preferred.no_model"),
            PreferredState::DetectsAlone => Some("settings.dictation.preferred.detects_alone"),
            PreferredState::Fixed => Some("settings.dictation.preferred.fixed"),
        };
        section_described(
            IconName::Star,
            language::text(cx, "settings.dictation.preferred.section"),
            language::text(cx, "settings.dictation.preferred.description"),
        )
        .children(why.map(|key| {
            div()
                .debug_selector(|| "dictation-preferred-note".into())
                .pt_2()
                .child(note(Tone::Info, language::text(cx, key)))
        }))
        .when(loading, |section| {
            section.child(
                h_flex()
                    .debug_selector(|| "dictation-preferred-loading".into())
                    .pt_2()
                    .gap_2()
                    .text_xs()
                    .text_color(ui::muted())
                    .child(Spinner::new().xsmall().color(ui::muted()))
                    .child(language::text(cx, "settings.dictation.language.loading")),
            )
        })
        .child(
            stacked(
                language::text(cx, "settings.dictation.preferred.title"),
                None,
                v_flex().gap_2().items_start().child(chosen).child(add),
            )
            .when(!open, |row| row.opacity(0.6)),
        )
        .child({
            // Downloaded already: say so rather than promise a download.
            let downloaded = status
                .as_ref()
                .and_then(|status| status.langid.as_ref())
                .is_some_and(|langid| langid.installed);
            let (selector, key) = if downloaded {
                (
                    "dictation-langid-ready",
                    "settings.dictation.preferred.langid_ready",
                )
            } else {
                (
                    "dictation-langid-note",
                    "settings.dictation.preferred.langid",
                )
            };
            div()
                .debug_selector(move || selector.into())
                .pt_1()
                .text_xs()
                .text_color(ui::faint())
                .child(
                    language::text(cx, key).replace("{}", &rules::model_size(rules::LANGID_BYTES)),
                )
        })
        .children(status.as_ref().and_then(|s| langid_progress(s, cx)))
    }
}

/// A preferred language: its name (faint, with why, when the active model
/// doesn't offer it) and its remove button.
fn preferred_token(
    ix: usize,
    code: &str,
    offered: bool,
    open: bool,
    ui_language: &str,
    cx: &App,
) -> Stateful<Div> {
    let name = rules::language_name(code, ui_language);
    let remove = code.to_string();
    h_flex()
        .id(("dictation-preferred", ix))
        .debug_selector(move || format!("dictation-preferred-{ix}"))
        .items_center()
        .gap_0p5()
        .pl_2()
        .rounded_md()
        .bg(ui::accent().opacity(0.12))
        .border_1()
        .border_color(ui::accent().opacity(0.22))
        .text_xs()
        .text_color(if offered { ui::fg() } else { ui::faint() })
        .when(!offered, |token| {
            let text = language::text(cx, "settings.dictation.preferred.not_in_model");
            token.tooltip(move |window, cx| ui::tooltip(text.clone()).build(window, cx))
        })
        .child(name.clone())
        .child(
            ActionButton::new(("dictation-preferred-remove", ix))
                .debug_selector(move || format!("dictation-preferred-remove-{ix}"))
                .ghost()
                .xsmall()
                .icon(Icon::new(IconName::X))
                .tooltip(
                    language::text(cx, "settings.dictation.preferred.remove").replace("{}", &name),
                )
                .disabled(!open)
                .on_click(move |_, _, cx| unprefer_language(&remove, cx)),
        )
}
