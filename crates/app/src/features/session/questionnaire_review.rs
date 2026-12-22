//! Whether agent tabs review a questionnaire's answers before sending them,
//! saved in the app's `settings.json` (`reviewQuestionnaires`), and whether
//! the one-time opt-out was already offered (`questionnaireReviewOptOutSeen`).

use gpui_kit::{App, Global};

const ENABLED_KEY: &str = "reviewQuestionnaires";
const OPT_OUT_SEEN_KEY: &str = "questionnaireReviewOptOutSeen";

#[derive(Clone, Copy)]
struct ReviewPreference {
    enabled: bool,
    opt_out_seen: bool,
}

impl Default for ReviewPreference {
    fn default() -> Self {
        Self {
            enabled: true,
            opt_out_seen: false,
        }
    }
}

impl Global for ReviewPreference {}

#[cfg(test)]
struct TestPersistence;

#[cfg(test)]
impl Global for TestPersistence {}

fn preference(cx: &App) -> ReviewPreference {
    cx.try_global::<ReviewPreference>()
        .copied()
        .unwrap_or_default()
}

fn update(cx: &mut App, change: impl FnOnce(&mut ReviewPreference)) {
    let mut current = preference(cx);
    change(&mut current);
    cx.set_global(current);
}

/// Read the saved choice.
pub fn init(cx: &mut App) {
    let read = |key| {
        crate::shared::themes::store_path()
            .and_then(|path| crate::shared::themes::read_key(&path, key))
    };
    cx.set_global(ReviewPreference {
        enabled: read(ENABLED_KEY)
            .and_then(|value| value.as_bool())
            .unwrap_or(true),
        opt_out_seen: read(OPT_OUT_SEEN_KEY)
            .and_then(|value| value.as_bool())
            .unwrap_or(false),
    });
}

/// Whether the last answer of a questionnaire opens the review before sending.
pub fn enabled(cx: &App) -> bool {
    preference(cx).enabled
}

/// Whether the one-time "Don't show this review again" was already offered.
pub fn opt_out_seen(cx: &App) -> bool {
    preference(cx).opt_out_seen
}

/// Enable or disable the review, and save it.
pub fn set_enabled(on: bool, cx: &mut App) {
    update(cx, |preference| preference.enabled = on);
    save(cx, ENABLED_KEY, on.into());
}

/// Mark the one-time opt-out as offered, and save it.
pub fn mark_opt_out_seen(cx: &mut App) {
    update(cx, |preference| preference.opt_out_seen = true);
    save(cx, OPT_OUT_SEEN_KEY, true.into());
}

fn save(_cx: &App, key: &str, value: serde_json::Value) {
    #[cfg(test)]
    if _cx.try_global::<TestPersistence>().is_some() {
        return;
    }
    if let Some(path) = crate::shared::themes::store_path()
        && let Err(err) = crate::shared::themes::write_key(&path, key, value)
    {
        eprintln!("gentle-shell-gpui: could not save the questionnaire review setting: {err}");
    }
}

#[cfg(test)]
pub(super) fn set_test_enabled(on: bool, cx: &mut App) {
    cx.set_global(TestPersistence);
    update(cx, |preference| preference.enabled = on);
}

#[cfg(test)]
pub(super) fn set_test_opt_out_seen(seen: bool, cx: &mut App) {
    cx.set_global(TestPersistence);
    update(cx, |preference| preference.opt_out_seen = seen);
}
