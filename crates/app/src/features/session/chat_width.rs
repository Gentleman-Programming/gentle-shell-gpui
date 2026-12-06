//! Conversation width (Configuration › Appearance): how wide every agent
//! tab's conversation and composer get, saved in the app's `settings.json`
//! (`gentle_core::chat_width::SETTINGS_KEY`).

use gentle_core::chat_width::{ChatWidth, SETTINGS_KEY};
use gpui_kit::{App, Context, Global, Rems, Subscription, rems};

struct ChatWidthChoice(ChatWidth);

impl Global for ChatWidthChoice {}

/// Read the saved choice.
pub fn init(cx: &mut App) {
    let saved = crate::shared::themes::store_path()
        .and_then(|path| crate::shared::themes::read_key(&path, SETTINGS_KEY))
        .map(|value| ChatWidth::from_json(&value))
        .unwrap_or_default();
    cx.set_global(ChatWidthChoice(saved));
}

pub fn width(cx: &App) -> ChatWidth {
    cx.try_global::<ChatWidthChoice>()
        .map_or_else(ChatWidth::default, |w| w.0)
}

/// The widest something of reading width `reading` (px at 100 %) gets in
/// the conversation: that, or (Full) no cap but the pane's.
pub fn cap(reading: f32, cx: &App) -> Option<Rems> {
    width(cx).cap(reading).map(|px| rems(px / 16.))
}

/// Redraw `T` when the choice changes: panes are cached views, so a window
/// refresh alone doesn't draw an open tab again.
pub fn follow<T: 'static>(cx: &mut Context<T>) -> Subscription {
    cx.observe_global::<ChatWidthChoice>(|_, cx| cx.notify())
}

#[cfg(test)]
pub(super) fn set_test_width(width: ChatWidth, cx: &mut App) {
    cx.set_global(ChatWidthChoice(width));
}

/// Choose and save the width. Written at once (a click, a small file), so
/// writes can't land out of order.
pub fn set_width(width: ChatWidth, cx: &mut App) {
    cx.set_global(ChatWidthChoice(width));
    if let Some(path) = crate::shared::themes::store_path()
        && let Err(err) = crate::shared::themes::write_key(&path, SETTINGS_KEY, width.to_json())
    {
        eprintln!("gentle-shell-gpui: could not save the conversation width: {err}");
    }
}
