//! The Notifications section: Gentle Shell's `notifications.json`, shared
//! with the terminal.

use std::path::{Path, PathBuf};

use gentle_core::notifications;
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use pi_rpc::file_cache::Stamp;

use super::SettingsView;
use super::layout::{Tone, note, row, section, setting, switch};
use crate::{
    features::alerts,
    shared::{button::ActionButton, language},
};

/// Fits "Testing…"/"Probando…" plus the icon; rems follow interface size.
const TEST_BUTTON_REMS: f32 = 120. / 16.;

/// Key of the copy for each alert's switch.
fn alert_hint_key(alert: notifications::Alert) -> &'static str {
    match alert {
        notifications::Alert::TurnEnded => "settings.notifications.hint_turn_ended",
        notifications::Alert::NeedsYou => "settings.notifications.hint_needs_you",
        notifications::Alert::ContextHigh => "settings.notifications.hint_context_high",
    }
}

/// One on/off setting of the Notifications section; `dim` while sounds are
/// off, when it doesn't apply.
#[allow(clippy::too_many_arguments)]
fn alert_switch(
    id: &'static str,
    label: impl Into<SharedString>,
    on: bool,
    hint: &'static str,
    dim: bool,
    test: Option<notifications::Alert>,
    test_running: Option<notifications::Alert>,
    change: impl Fn(bool) -> notifications::Change + 'static,
    cx: &mut Context<SettingsView>,
) -> Div {
    setting(
        label,
        Some(language::text(cx, hint).into()),
        h_flex()
            .gap_2()
            .child(switch(
                id,
                on,
                cx.listener(move |this, on: &bool, _, cx| this.set_notification(change(*on), cx)),
            ))
            .when_some(test, |controls, alert| {
                let testing = test_running == test;
                controls.child(
                    ActionButton::new(format!("{id}-test"))
                        .ghost()
                        .small()
                        .w(rems(TEST_BUTTON_REMS))
                        .icon(
                            Icon::new(if testing {
                                IconName::Volume2
                            } else {
                                IconName::Play
                            })
                            .xsmall(),
                        )
                        .label(language::text(
                            cx,
                            if testing {
                                "settings.notifications.test_testing"
                            } else {
                                "settings.notifications.test"
                            },
                        ))
                        .tooltip(language::text(cx, "settings.notifications.test_tooltip"))
                        .disabled(test_running.is_some())
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.test_notification(alert, cx)),
                        ),
                )
            }),
    )
    .when(dim, |row| row.opacity(0.6))
}

struct TestFeedback {
    alert: notifications::Alert,
    file: PathBuf,
    stamp: Option<Stamp>,
    outcome: alerts::TestOutcome,
}

/// Feedback for notification writes and sound tests.
#[derive(Default)]
pub(super) struct NotificationUiState {
    pub(super) note: Option<String>,
    test: Option<TestFeedback>,
    testing: Option<notifications::Alert>,
    test_task: Option<Task<()>>,
    test_discard: bool,
}

impl NotificationUiState {
    /// A switch changed the policy: remove the old result and prevent an
    /// in-flight Test from putting its now-stale result back.
    pub(super) fn invalidate_test(&mut self) {
        self.test = None;
        self.test_discard = true;
    }

    fn visible_test(
        &self,
        alert: notifications::Alert,
        file: &Path,
        stamp: Option<Stamp>,
    ) -> Option<&TestFeedback> {
        self.test.as_ref().filter(|feedback| {
            feedback.alert == alert && feedback.file == file && feedback.stamp == stamp
        })
    }
}

fn format_test_outcome(
    outcome: &alerts::TestOutcome,
    text: impl Fn(&'static str) -> String,
) -> (Tone, String) {
    match outcome {
        alerts::TestOutcome::Played => (Tone::Success, text("settings.notifications.test_played")),
        alerts::TestOutcome::Blocked { file, block } => {
            let file = file.display().to_string();
            let message = match block {
                notifications::TestBlock::FileMissing => {
                    text("settings.notifications.test_missing").replace("{path}", &file)
                }
                notifications::TestBlock::FileInvalid => {
                    text("settings.notifications.test_invalid").replace("{path}", &file)
                }
                notifications::TestBlock::FileUnreadable => {
                    text("settings.notifications.test_unreadable").replace("{path}", &file)
                }
                notifications::TestBlock::SoundsOff => {
                    text("settings.notifications.test_sounds_off").replace("{path}", &file)
                }
                notifications::TestBlock::AlertOff => {
                    text("settings.notifications.test_alert_off").replace("{path}", &file)
                }
            };
            (Tone::Warning, message)
        }
        alerts::TestOutcome::Busy => (Tone::Warning, text("settings.notifications.test_busy")),
        alerts::TestOutcome::CacheUnavailable => (
            Tone::Danger,
            text("settings.notifications.test_cache_unavailable"),
        ),
        alerts::TestOutcome::CacheWrite { dir, error } => (
            Tone::Danger,
            text("settings.notifications.test_cache_failed")
                .replace("{path}", &dir.display().to_string())
                .replace("{error}", error),
        ),
        alerts::TestOutcome::NoPlayer => {
            (Tone::Danger, text("settings.notifications.test_no_player"))
        }
        alerts::TestOutcome::Start(error) => (
            Tone::Danger,
            text("settings.notifications.test_start_failed").replace("{error}", error),
        ),
        alerts::TestOutcome::Exit { code, stderr } => {
            let code = code
                .as_ref()
                .map(|code| code.to_string())
                .unwrap_or_else(|| text("settings.notifications.test_exit_unknown"));
            let mut message = text("settings.notifications.test_exited").replace("{code}", &code);
            if !stderr.trim().is_empty() {
                message.push_str(&format!(
                    " {}",
                    text("settings.notifications.test_player_error")
                        .replace("{error}", stderr.trim())
                ));
            }
            (Tone::Danger, message)
        }
        alerts::TestOutcome::TimedOut => {
            (Tone::Danger, text("settings.notifications.test_timeout"))
        }
        alerts::TestOutcome::Wait(error) => (
            Tone::Danger,
            text("settings.notifications.test_wait_failed").replace("{error}", error),
        ),
    }
}

impl SettingsView {
    /// Gentle Shell's notification policy, shared with the terminal.
    pub(super) fn notifications_section(&self, cx: &mut Context<Self>) -> Div {
        let policy = self.notification_policy();
        let enabled = policy.enabled();
        let test_stamp = Stamp::of(&policy.file);
        let test_running = self.notifications.testing;
        let mut card = section(
            IconName::Bell,
            language::text(cx, "settings.notifications.section"),
        )
        .child(alert_switch(
            "alerts-enabled",
            language::text(cx, "settings.notifications.sounds"),
            enabled,
            "settings.notifications.sounds_hint",
            false,
            None,
            None,
            notifications::Change::Enabled,
            cx,
        ));
        for alert in notifications::Alert::ALL {
            let id = match alert {
                notifications::Alert::TurnEnded => "alert-turn-ended",
                notifications::Alert::NeedsYou => "alert-needs-you",
                notifications::Alert::ContextHigh => "alert-context-high",
            };
            card = card.child(alert_switch(
                id,
                language::text(cx, alert.label_key()),
                policy.sound(alert).is_some(),
                alert_hint_key(alert),
                !enabled,
                Some(alert),
                test_running,
                move |on| notifications::Change::Event(alert, on),
                cx,
            ));
            if let Some(feedback) = self
                .notifications
                .visible_test(alert, &policy.file, test_stamp)
            {
                let (tone, message) =
                    format_test_outcome(&feedback.outcome, |key| language::text(cx, key));
                card = card.child(note(tone, message));
            }
        }
        let warning = match policy.state {
            notifications::FileState::Invalid => Some("settings.notifications.invalid"),
            notifications::FileState::Unreadable => Some("settings.notifications.unreadable"),
            notifications::FileState::Missing | notifications::FileState::Valid => None,
        };
        card.child(row(
            language::text(cx, "settings.notifications.context_threshold"),
            format!(
                "{:.0} % ({})",
                alerts::context_threshold(cx),
                language::text(cx, "settings.notifications.threshold_fixed_by_shell")
            ),
        ))
        .child(row(
            language::text(cx, "settings.notifications.file"),
            policy.file.display().to_string(),
        ))
        .child(div().pt_2().child(note(
            Tone::Info,
            language::text(cx, "settings.notifications.note"),
        )))
        .when_some(warning, |d, key| {
            d.child(note(Tone::Warning, language::text(cx, key)))
        })
        .when_some(self.notifications.note.clone(), |d, text| {
            d.child(note(Tone::Danger, text))
        })
    }

    fn test_notification(&mut self, alert: notifications::Alert, cx: &mut Context<Self>) {
        if self.notifications.test_task.is_some() {
            return;
        }
        let result_file = alerts::policy_file();
        let stamp = Stamp::of(&result_file);
        self.notifications.test_discard = false;
        self.notifications.testing = Some(alert);
        self.notifications.test = None;
        let task = cx
            .background_executor()
            .spawn(async move { alerts::test(alert) });
        self.notifications.test_task = Some(cx.spawn(async move |this, cx| {
            let outcome = task.await;
            let _ = this.update(cx, |this, cx| {
                this.notifications.test_task = None;
                this.notifications.testing = None;
                if !this.notifications.test_discard {
                    this.notifications.test = Some(TestFeedback {
                        alert,
                        file: result_file,
                        stamp,
                        outcome,
                    });
                }
                cx.notify();
            });
        }));
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use gentle_core::locale::Catalog;
    use gentle_core::notifications;
    use pi_rpc::file_cache::Stamp;

    use super::{NotificationUiState, TestFeedback, format_test_outcome};
    use crate::features::alerts;

    #[test]
    fn test_results_hide_when_the_file_changes_and_clear_on_a_switch() {
        let dir =
            std::env::temp_dir().join(format!("notification-test-feedback-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("notifications.json");
        std::fs::write(&file, "one").unwrap();
        let stamp = Stamp::of(&file);
        let mut state = NotificationUiState {
            test: Some(TestFeedback {
                alert: notifications::Alert::TurnEnded,
                file: file.clone(),
                stamp,
                outcome: alerts::TestOutcome::Played,
            }),
            ..Default::default()
        };
        assert!(
            state
                .visible_test(notifications::Alert::TurnEnded, &file, stamp)
                .is_some()
        );

        std::fs::write(&file, "a longer policy").unwrap();
        let changed = Stamp::of(&file);
        assert_ne!(stamp, changed);
        assert!(
            state
                .visible_test(notifications::Alert::TurnEnded, &file, changed)
                .is_none()
        );

        state.invalidate_test();
        assert!(state.test.is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn stored_outcome_is_formatted_in_the_current_language() {
        let catalog = Catalog::builtin();
        let outcome = alerts::TestOutcome::Blocked {
            file: PathBuf::from("notifications.json"),
            block: notifications::TestBlock::SoundsOff,
        };
        let render = |language| {
            format_test_outcome(&outcome, |key| catalog.text(language, key).to_string()).1
        };
        let english = render("en");
        let spanish = render("es");
        assert!(english.contains("master Sounds switch"));
        assert!(spanish.contains("interruptor general Sonidos"));
        assert_ne!(english, spanish);
    }
}
