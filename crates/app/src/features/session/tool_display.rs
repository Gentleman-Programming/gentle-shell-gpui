//! How agent tabs show tool calls (Configuration › Appearance), saved in
//! the app's `settings.json` (`gentle_core::tool_display`).

use gentle_core::tool_display::{DISPLAY_KEY, ToolDisplay};
use gpui_kit::{App, Context, Global, Subscription};

struct ToolChoice(ToolDisplay);

impl Global for ToolChoice {}

/// Read the saved choice.
pub fn init(cx: &mut App) {
    let mode = crate::shared::themes::store_path()
        .and_then(|path| crate::shared::themes::read_key(&path, DISPLAY_KEY))
        .map(|value| ToolDisplay::from_json(Some(&value)))
        .unwrap_or_default();
    cx.set_global(ToolChoice(mode));
}

pub fn mode(cx: &App) -> ToolDisplay {
    cx.try_global::<ToolChoice>()
        .map_or(ToolDisplay::Quiet, |choice| choice.0)
}

/// Whether finished tool calls hide in the conversation.
pub fn hidden(cx: &App) -> bool {
    mode(cx) == ToolDisplay::Hidden
}

/// Redraw `T` when the choice changes: panes are cached views, so a window
/// refresh alone doesn't draw an open tab again.
pub fn follow<T: 'static>(cx: &mut Context<T>) -> Subscription {
    cx.observe_global::<ToolChoice>(|_, cx| cx.notify())
}

#[cfg(test)]
pub(super) fn set_test_mode(mode: ToolDisplay, cx: &mut App) {
    cx.set_global(ToolChoice(mode));
}

/// Save the choice, written at once (a click, a small file).
pub fn set_mode(mode: ToolDisplay, cx: &mut App) {
    cx.set_global(ToolChoice(mode));
    if let Some(path) = crate::shared::themes::store_path()
        && let Err(err) = crate::shared::themes::write_key(&path, DISPLAY_KEY, mode.to_json())
    {
        eprintln!("gentle-shell-gpui: could not save how tool calls show: {err}");
    }
}
