//! Dictation: what applies to the whole page (the server hasn't answered,
//! or why it refused), then the engine, the model catalog, the device, how
//! long the model stays loaded and how it stands, the spoken language, the
//! text style, the composer's shortcut and the recording Test.

use gpui_kit::component::v_flex;
use gpui_kit::*;

use super::super::SettingsView;

pub(super) fn render(view: &SettingsView, cx: &mut Context<SettingsView>) -> Div {
    v_flex()
        .gap_3()
        .children(view.dictation_notes(cx))
        .child(view.dictation_engine_section(cx))
        .child(view.dictation_model_section(cx))
        .child(view.dictation_device_section(cx))
        .child(view.dictation_keep_section(cx))
        .child(view.dictation_language_section(cx))
        .child(view.dictation_style_section(cx))
        .child(view.dictation_shortcut_section(cx))
        .child(view.dictation_test_section(cx))
}
