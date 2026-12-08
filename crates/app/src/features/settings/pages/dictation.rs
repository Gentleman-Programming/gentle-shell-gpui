//! Dictation's pages, each under what applies to all of them (the server
//! hasn't answered, or why it refused): Models (the engine and the model
//! catalog), Performance (the device, how long the model stays loaded and
//! how it stands), Language (the spoken language, preferred languages and
//! the text style), Input (the composer's shortcut and the recording Test)
//! and Bubble (a live preview of the recording bubble, its wave and color,
//! its size, shape and what it shows).

use gpui_kit::component::v_flex;
use gpui_kit::*;

use super::super::{SettingsView, navigation::SettingsPage};

/// `render_page` only sends Dictation's pages here.
pub(super) fn render(
    view: &SettingsView,
    page: SettingsPage,
    cx: &mut Context<SettingsView>,
) -> Div {
    let stack = v_flex().gap_3().children(view.dictation_notes(cx));
    match page {
        SettingsPage::DictationPerformance => stack
            .child(view.dictation_device_section(cx))
            .child(view.dictation_keep_section(cx)),
        SettingsPage::DictationLanguage => stack
            .child(view.dictation_language_section(cx))
            .child(view.dictation_preferred_section(cx))
            .child(view.dictation_style_section(cx)),
        SettingsPage::DictationInput => stack
            .child(view.dictation_shortcut_section(cx))
            .child(view.dictation_test_section(cx)),
        SettingsPage::DictationBubble => stack
            .child(view.dictation_bubble_section(cx))
            .child(view.dictation_wave_section(cx))
            .child(view.dictation_bubble_parts_section(cx)),
        // Models.
        _ => stack
            .child(view.dictation_engine_section(cx))
            .child(view.dictation_model_section(cx)),
    }
}
