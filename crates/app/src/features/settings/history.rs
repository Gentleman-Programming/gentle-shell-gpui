//! Configuration › History: whether the prompts sent are remembered in the
//! prompt history store. One row, the capture switch, as the Gentle Shell
//! TUI's Customize › History has it: the two share the preference file, so
//! the notes say when a variable or a damaged file takes the choice away.

use crate::features::prompt_history;
use crate::shared::language;
use gentle_core::prompt_history::policy::{Policy, Resolution};
use gpui_kit::assets::IconName;
use gpui_kit::component::{Disableable as _, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::SettingsView;
use super::layout::{Tone, note, section, setting, switch};

/// The capture preference as last read from its file, why the last change
/// of it wasn't saved, and the task that answers for both. The file is read
/// off the UI thread, never while drawing.
#[derive(Default)]
pub(super) struct HistoryUi {
    pub(super) resolution: Option<Resolution>,
    /// The preference's file, resolved with the preference.
    file: Option<std::path::PathBuf>,
    /// Why the last change wasn't saved.
    error: Option<String>,
    /// Bumped by every read or write: only the latest one's answer shows.
    generation: u64,
    _load: Option<Task<()>>,
}

impl HistoryUi {
    /// Read the preference again, after saving `write` when there is one.
    pub(super) fn reload(&mut self, write: Option<bool>, cx: &mut Context<SettingsView>) {
        self.generation += 1;
        let generation = self.generation;
        self._load = Some(cx.spawn(async move |this, cx| {
            let error = match write {
                Some(enabled) => cx
                    .background_executor()
                    .spawn(async move { prompt_history::set_enabled(enabled) })
                    .await
                    .err()
                    .map(|err| err.to_string()),
                None => None,
            };
            let read = cx
                .background_executor()
                .spawn(
                    async move { (prompt_history::setting(), prompt_history::preference_file()) },
                )
                .await;
            let (resolution, file) = read;
            let _ = this.update(cx, |this, cx| {
                this.history.error = error;
                if this.history.generation == generation {
                    this.history.resolution = Some(resolution);
                    this.history.file = Some(file);
                }
                cx.notify();
            });
        }));
    }
}

/// The notes under the capture switch: locale keys, `None` when a note
/// doesn't apply.
#[derive(Debug, Default, PartialEq, Eq)]
struct CaptureNotes {
    /// The file can't be read: the switch is off and nothing is saved.
    malformed: Option<&'static str>,
    /// What the environment variable makes of capture.
    environment: Option<&'static str>,
    /// What capture does with no variable to decide.
    state: Option<&'static str>,
}

fn capture_notes(resolution: &Resolution) -> CaptureNotes {
    const ENVIRONMENT: &str = "settings.history.environment";
    const ENVIRONMENT_MALFORMED: &str = "settings.history.environment_malformed";
    const MALFORMED: &str = "settings.history.malformed";
    const MALFORMED_OFF: &str = "settings.history.malformed_off";
    CaptureNotes {
        environment: match (resolution.environment_override, resolution.malformed) {
            (Some(_), false) => Some(ENVIRONMENT),
            (Some(_), true) => Some(ENVIRONMENT_MALFORMED),
            (None, _) => None,
        },
        malformed: resolution.malformed.then_some(MALFORMED),
        state: (resolution.malformed && resolution.environment_override.is_none())
            .then_some(MALFORMED_OFF),
    }
}

impl SettingsView {
    /// The switch changed: save it and show what the file says afterwards.
    fn set_history_capture(&mut self, on: bool, cx: &mut Context<Self>) {
        self.history.reload(Some(on), cx);
    }

    /// History's one section: the capture switch and the notes under it.
    pub(super) fn history_section(&self, cx: &mut Context<Self>) -> Div {
        // The page waits for the first read before it shows the section.
        let Some(resolution) = self.history.resolution else {
            return section(
                IconName::Clock,
                language::text(cx, "settings.history.section"),
            );
        };
        let notes = capture_notes(&resolution);
        let row = setting(
            language::text(cx, "settings.history.capture"),
            Some(language::text(cx, "settings.history.capture_hint").into()),
            switch(
                "history-capture",
                resolution.preference == Policy::On,
                cx.listener(|this, on: &bool, _, cx| this.set_history_capture(*on, cx)),
            )
            .disabled(resolution.malformed),
        );
        let mut rows = v_flex().child(row.when(cfg!(test), |row| {
            row.debug_selector(|| "history-capture-row".to_string())
        }));
        if let Some(error) = &self.history.error {
            rows = rows.child(div().pb_3().child(note(
                Tone::Danger,
                language::text(cx, "settings.history.write_failed").replace("{error}", error),
            )));
        }
        if let Some(key) = notes.environment {
            let state = language::text(
                cx,
                match resolution.environment_override {
                    Some(Policy::On) => "settings.history.on",
                    Some(Policy::Off) | None => "settings.history.off",
                },
            );
            rows = rows.child(div().pb_3().child(note(
                Tone::Info,
                language::text(cx, key).replace("{state}", &state),
            )));
        }
        if let Some(key) = notes.malformed {
            let file = self
                .history
                .file
                .as_deref()
                .map(|path| path.display().to_string())
                .unwrap_or_default();
            rows = rows.child(div().pb_3().child(note(
                Tone::Warning,
                language::text(cx, key).replace("{file}", &file),
            )));
        }
        if let Some(key) = notes.state {
            rows = rows.child(
                div()
                    .pb_3()
                    .child(note(Tone::Warning, language::text(cx, key))),
            );
        }
        section(
            IconName::Clock,
            language::text(cx, "settings.history.section"),
        )
        .child(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::{CaptureNotes, capture_notes};
    use gentle_core::prompt_history::policy::{Policy, Resolution, Source};

    fn resolution(malformed: bool, environment_override: Option<Policy>) -> Resolution {
        Resolution {
            enabled: environment_override.unwrap_or(Policy::Off) == Policy::On,
            source: match environment_override {
                Some(_) => Source::Environment,
                None if malformed => Source::File,
                None => Source::Default,
            },
            preference: Policy::Off,
            environment_override,
            malformed,
        }
    }

    #[test]
    fn capture_notes_follow_the_file_and_the_variable() {
        assert_eq!(
            capture_notes(&resolution(false, None)),
            CaptureNotes::default(),
            "a fine file without a variable needs no note"
        );
        assert_eq!(
            capture_notes(&resolution(false, Some(Policy::Off))),
            CaptureNotes {
                environment: Some("settings.history.environment"),
                ..CaptureNotes::default()
            },
            "a fine file still saves the choice"
        );
        assert_eq!(
            capture_notes(&resolution(true, None)),
            CaptureNotes {
                malformed: Some("settings.history.malformed"),
                state: Some("settings.history.malformed_off"),
                ..CaptureNotes::default()
            },
            "a malformed file alone remembers nothing"
        );
        assert_eq!(
            capture_notes(&resolution(true, Some(Policy::On))),
            CaptureNotes {
                malformed: Some("settings.history.malformed"),
                environment: Some("settings.history.environment_malformed"),
                ..CaptureNotes::default()
            },
            "the variable keeps capture on and the file can't be written"
        );
        assert_eq!(
            capture_notes(&resolution(true, Some(Policy::Off))).environment,
            Some("settings.history.environment_malformed")
        );
    }
}

#[cfg(all(test, unix))]
#[path = "tests/history.rs"]
mod history_tests;
