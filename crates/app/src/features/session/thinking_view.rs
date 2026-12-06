//! Whether agent tabs show the model's thinking in the conversation (the
//! effort card's switch), saved in the app's `settings.json`
//! ([`SETTINGS_KEY`]) and followed by every tab. Only what the chat draws:
//! the reasoning effort the model gets stays as chosen.

use gpui_kit::{App, Context, Global, Subscription};

/// `true` hides thinking; missing (the default) shows it.
const SETTINGS_KEY: &str = "hideThinking";

struct HideThinking(bool);

impl Global for HideThinking {}

/// Read the saved choice.
pub fn init(cx: &mut App) {
    let hidden = crate::shared::themes::store_path()
        .and_then(|path| crate::shared::themes::read_key(&path, SETTINGS_KEY))
        .and_then(|value| value.as_bool())
        .unwrap_or(false);
    cx.set_global(HideThinking(hidden));
}

/// Whether thinking shows in the conversation.
pub fn shown(cx: &App) -> bool {
    !cx.try_global::<HideThinking>().is_some_and(|h| h.0)
}

/// Redraw `T` when the choice changes: panes are cached views, so a window
/// refresh alone doesn't draw an open tab again.
pub fn follow<T: 'static>(cx: &mut Context<T>) -> Subscription {
    cx.observe_global::<HideThinking>(|_, cx| cx.notify())
}

#[cfg(test)]
pub(super) fn set_test_shown(shown: bool, cx: &mut App) {
    cx.set_global(HideThinking(!shown));
}

/// Show or hide thinking, and save it. Written at once (a click, a small
/// file), so writes can't land out of order.
pub fn set_shown(shown: bool, cx: &mut App) {
    cx.set_global(HideThinking(!shown));
    if let Some(path) = crate::shared::themes::store_path()
        && let Err(err) = crate::shared::themes::write_key(&path, SETTINGS_KEY, (!shown).into())
    {
        eprintln!("gentle-shell-gpui: could not save whether thinking shows: {err}");
    }
}
