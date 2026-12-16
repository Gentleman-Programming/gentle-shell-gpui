//! The Review notes section: the kinds a note can have (Problem, Suggestion,
//! …), each with a theme colour. Kept in `settings.json` as
//! `reviewNoteKinds`; the rules (trimmed unique names, at least one kind)
//! are `gentle_core::review_notes`'.

use std::path::PathBuf;

use gentle_core::review_notes::{self, KIND_COLORS, KindError, NoteKind};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Icon, Sizable as _, h_flex};
use gpui_kit::*;

use super::SettingsView;
use super::layout::{section_described, setting};
use crate::features::review;
use crate::shared::button::ActionButton;
use crate::shared::note_editor::kind_color;
use crate::shared::{language, themes, ui};

/// A kind's name field with the subscription that applies its edits.
struct KindRow {
    input: Entity<InputState>,
    _events: Subscription,
}

pub(super) struct ReviewNotesUi {
    kinds: Vec<NoteKind>,
    rows: Vec<KindRow>,
    new_name: Entity<InputState>,
    _new: Subscription,
    _language: Subscription,
    /// The text key of what the last change refused.
    error: Option<&'static str>,
    /// Where the kinds are kept (`None` without a data dir).
    pub(super) settings: Option<PathBuf>,
}

impl ReviewNotesUi {
    pub(super) fn new(window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        let new_name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(language::text(cx, "settings.review_notes.new_placeholder"))
        });
        let new = cx.subscribe_in(
            &new_name,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.add_note_kind(window, cx);
                }
            },
        );
        let language = cx.observe_global_in::<crate::shared::language::InterfaceLanguage>(
            window,
            |this, window, cx| this.refresh_note_kind_language(window, cx),
        );
        let mut ui = Self {
            kinds: review::kinds(cx),
            rows: Vec::new(),
            new_name,
            _new: new,
            _language: language,
            error: None,
            settings: themes::store_path(),
        };
        ui.rebuild_rows(window, cx);
        ui
    }

    /// One name field per kind, after the kinds changed in number.
    fn rebuild_rows(&mut self, window: &mut Window, cx: &mut Context<SettingsView>) {
        self.rows = self
            .kinds
            .iter()
            .enumerate()
            .map(|(ix, kind)| {
                let input =
                    cx.new(|cx| InputState::new(window, cx).default_value(kind.name.clone()));
                let events =
                    cx.subscribe_in(&input, window, move |this, input, event, window, cx| {
                        if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                            let name = input.read(cx).value().to_string();
                            this.rename_note_kind(ix, &name, window, cx);
                        }
                    });
                KindRow {
                    input,
                    _events: events,
                }
            })
            .collect();
    }

    /// Make the fields read the kinds' names: rebuilt when a kind came or
    /// went, else only the field that differs is rewritten.
    fn show_kept_names(&mut self, window: &mut Window, cx: &mut Context<SettingsView>) {
        if self.rows.len() != self.kinds.len() {
            self.rebuild_rows(window, cx);
            return;
        }
        for (row, kind) in self.rows.iter().zip(&self.kinds) {
            if row.input.read(cx).value().as_ref() != kind.name {
                row.input.update(cx, |input, cx| {
                    input.set_value(kind.name.clone(), window, cx)
                });
            }
        }
    }

    #[cfg(test)]
    pub(super) fn row_input(&self, at: usize) -> Entity<InputState> {
        self.rows[at].input.clone()
    }

    #[cfg(test)]
    pub(super) fn kinds(&self) -> &[NoteKind] {
        &self.kinds
    }

    #[cfg(test)]
    pub(super) fn error(&self) -> Option<&'static str> {
        self.error
    }
}

fn refusal(error: KindError) -> &'static str {
    match error {
        KindError::Empty => "settings.review_notes.error_empty",
        KindError::Duplicate => "settings.review_notes.error_duplicate",
        KindError::Last => "settings.review_notes.error_last",
        KindError::Missing => "settings.review_notes.error_missing",
    }
}

impl SettingsView {
    /// Apply a change to the kinds: kept and saved when allowed, else the
    /// reason is shown and nothing changes.
    fn change_note_kinds(
        &mut self,
        change: impl FnOnce(&mut Vec<NoteKind>) -> Result<(), KindError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut kinds = self.review_notes.kinds.clone();
        let result = change(&mut kinds);
        self.review_notes.error = result.err().map(refusal);
        let mut kept = result.is_ok();
        if kept {
            match review::set_kinds(kinds.clone(), self.review_notes.settings.as_deref(), cx) {
                Ok(()) => self.review_notes.kinds = kinds,
                Err(err) => {
                    eprintln!("gentle-shell-gpui: could not save the note kinds: {err}");
                    self.review_notes.error = Some("settings.review_notes.error_save");
                    kept = false;
                }
            }
        }
        // Names are shown as kept, also after a refused edit. The fields
        // stay when the kinds are the same in number: dropping the one being
        // left would blur it again and repeat the refused rename.
        self.review_notes.show_kept_names(window, cx);
        cx.notify();
        kept
    }

    /// The interface language changed: kinds nobody set are the defaults in
    /// the new language (the ones the user set keep their names), and the
    /// field for a new one asks in it.
    fn refresh_note_kind_language(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let placeholder = language::text(cx, "settings.review_notes.new_placeholder");
        self.review_notes.new_name.update(cx, |state, cx| {
            state.set_placeholder(placeholder, window, cx)
        });
        if review::follows_default_kinds(cx) {
            self.review_notes.kinds = review::kinds(cx);
            self.review_notes.rebuild_rows(window, cx);
        }
        cx.notify();
    }

    pub(super) fn add_note_kind(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.review_notes.new_name.read(cx).value().to_string();
        let color = KIND_COLORS[self.review_notes.kinds.len() % KIND_COLORS.len()];
        if self.change_note_kinds(|k| review_notes::add_kind(k, &name, color), window, cx) {
            self.review_notes
                .new_name
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
    }

    pub(super) fn rename_note_kind(
        &mut self,
        at: usize,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .review_notes
            .kinds
            .get(at)
            .is_some_and(|k| k.name == name)
        {
            return;
        }
        self.change_note_kinds(|k| review_notes::rename_kind(k, at, name), window, cx);
    }

    pub(super) fn recolor_note_kind(
        &mut self,
        at: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(current) = self.review_notes.kinds.get(at) else {
            return;
        };
        let next = KIND_COLORS
            .iter()
            .position(|c| *c == current.color)
            .map_or(0, |i| (i + 1) % KIND_COLORS.len());
        self.change_note_kinds(
            |k| review_notes::recolor_kind(k, at, KIND_COLORS[next]),
            window,
            cx,
        );
    }

    pub(super) fn remove_note_kind(
        &mut self,
        at: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.change_note_kinds(|k| review_notes::remove_kind(k, at), window, cx);
    }

    pub(super) fn review_notes_section(&self, cx: &mut Context<Self>) -> Div {
        let ui_state = &self.review_notes;
        let last = ui_state.kinds.len() == 1;
        let mut section = section_described(
            IconName::MessageSquare,
            language::text(cx, "settings.review_notes.section"),
            language::text(cx, "settings.review_notes.description"),
        );
        for (ix, (kind, row)) in ui_state.kinds.iter().zip(&ui_state.rows).enumerate() {
            let color = kind_color(&kind.color);
            section = section.child(
                h_flex()
                    .w_full()
                    .py_2()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .id(SharedString::from(format!("note-kind-color-{ix}")))
                            .flex_none()
                            .size(rems(1.))
                            .rounded_full()
                            .bg(color)
                            .cursor_pointer()
                            .tooltip({
                                let tip = language::text(cx, "settings.review_notes.recolor");
                                move |window, cx| ui::tooltip(tip.clone()).build(window, cx)
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.recolor_note_kind(ix, window, cx)
                            })),
                    )
                    .child(
                        ui::field()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&row.input).appearance(false).small()),
                    )
                    .child(
                        ActionButton::new(SharedString::from(format!("note-kind-remove-{ix}")))
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::Trash))
                            .tooltip(language::text(cx, "settings.review_notes.remove"))
                            .disabled(last)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.remove_note_kind(ix, window, cx)
                            })),
                    ),
            );
        }
        section = section.child(setting(
            language::text(cx, "settings.review_notes.add"),
            ui_state.error.map(|key| language::text(cx, key).into()),
            h_flex()
                .gap_2()
                .child(
                    ui::field()
                        .w(rems(180. / 16.))
                        .child(Input::new(&ui_state.new_name).appearance(false).small()),
                )
                .child(
                    ActionButton::new("note-kind-add")
                        .secondary()
                        .xsmall()
                        .icon(Icon::new(IconName::Plus))
                        .label(language::text(cx, "settings.review_notes.add_button"))
                        .on_click(
                            cx.listener(|this, _, window, cx| this.add_note_kind(window, cx)),
                        ),
                ),
        ));
        section
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::TestAppContext;
    use gpui_kit::component::input::InputEvent;

    use crate::features::workspace::{isolate_test_homes, settings_capture_window};

    /// S4: kinds are added, renamed, recoloured and removed in Settings, kept
    /// in `settings.json` as `reviewNoteKinds`, and the last one stays.
    #[gpui::test]
    fn kinds_are_edited_saved_and_the_last_one_cannot_be_removed(cx: &mut TestAppContext) {
        if isolate_test_homes(
            "features::settings::review_notes::tests::kinds_are_edited_saved_and_the_last_one_cannot_be_removed",
        ) {
            return;
        }
        let (settings, mut cx) = settings_capture_window(cx);
        let file = std::env::temp_dir().join(format!("gs-kinds-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&file);
        settings.update_in(&mut cx, |s, _, _| {
            s.review_notes.settings = Some(file.clone())
        });
        let names = |cx: &mut gpui_kit::VisualTestContext| {
            settings.read_with(cx, |s, _| {
                s.review_notes
                    .kinds()
                    .iter()
                    .map(|k| k.name.clone())
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(names(&mut cx).len(), 4, "the four defaults");

        settings.update_in(&mut cx, |s, window, cx| {
            s.review_notes
                .new_name
                .update(cx, |i, cx| i.set_value("Perf", window, cx));
            s.add_note_kind(window, cx);
            s.rename_note_kind(0, "Bug", window, cx);
            s.recolor_note_kind(0, window, cx);
        });
        let after = names(&mut cx);
        assert_eq!(after.len(), 5);
        assert_eq!((after[0].as_str(), after[4].as_str()), ("Bug", "Perf"));
        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        let kinds = saved["reviewNoteKinds"].as_array().unwrap();
        assert_eq!(kinds.len(), 5);
        assert_eq!(kinds[0]["name"], "Bug");
        assert_eq!(kinds[4]["name"], "Perf");

        settings.update_in(&mut cx, |s, window, cx| {
            // A duplicate or empty rename is refused and says why.
            s.rename_note_kind(1, "bug", window, cx);
        });
        settings.read_with(&cx, |s, _| {
            assert_eq!(
                s.review_notes.error(),
                Some("settings.review_notes.error_duplicate")
            );
            assert_eq!(s.review_notes.kinds()[1].name, "Suggestion");
        });

        settings.update_in(&mut cx, |s, window, cx| {
            for _ in 0..4 {
                s.remove_note_kind(0, window, cx);
            }
        });
        assert_eq!(names(&mut cx), ["Perf"]);
        settings.update_in(&mut cx, |s, window, cx| s.remove_note_kind(0, window, cx));
        assert_eq!(names(&mut cx), ["Perf"], "the last kind stays");
        settings.read_with(&cx, |s, _| {
            assert_eq!(
                s.review_notes.error(),
                Some("settings.review_notes.error_last")
            );
        });
        let _ = std::fs::remove_file(&file);
    }

    /// Advisory (e): a rename refused when the field loses focus keeps the
    /// field (no rebuild, so no second blur from a dropped field), shows the
    /// kept name and the reason, and a repeated blur changes nothing.
    #[gpui::test]
    fn a_refused_rename_on_blur_does_not_loop(cx: &mut TestAppContext) {
        if isolate_test_homes(
            "features::settings::review_notes::tests::a_refused_rename_on_blur_does_not_loop",
        ) {
            return;
        }
        let (settings, mut cx) = settings_capture_window(cx);
        let file = std::env::temp_dir().join(format!("gs-kinds-blur-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&file);
        settings.update_in(&mut cx, |s, _, _| {
            s.review_notes.settings = Some(file.clone())
        });
        let field = |cx: &mut gpui_kit::VisualTestContext| {
            settings.read_with(cx, |s, _| s.review_notes.row_input(1))
        };
        let before = field(&mut cx);
        // Typed a name another kind has, then left the field.
        settings.update_in(&mut cx, |s, window, cx| {
            let input = s.review_notes.row_input(1);
            input.update(cx, |i, cx| i.set_value("problem", window, cx));
            input.update(cx, |_, cx| cx.emit(InputEvent::Blur));
        });
        cx.run_until_parked();
        settings.read_with(&cx, |s, cx| {
            assert_eq!(
                s.review_notes.error(),
                Some("settings.review_notes.error_duplicate")
            );
            assert_eq!(s.review_notes.kinds()[1].name, "Suggestion");
            assert_eq!(
                s.review_notes.row_input(1).read(cx).value().to_string(),
                "Suggestion",
                "the field shows the name that was kept"
            );
        });
        let after = field(&mut cx);
        assert_eq!(
            before.entity_id(),
            after.entity_id(),
            "the field was not rebuilt, so it cannot blur again"
        );
        // Blurring the (now unchanged) field again is a no-op.
        settings.update_in(&mut cx, |s, _, cx| {
            s.review_notes
                .row_input(1)
                .update(cx, |_, cx| cx.emit(InputEvent::Blur));
        });
        cx.run_until_parked();
        settings.read_with(&cx, |s, cx| {
            assert_eq!(s.review_notes.kinds()[1].name, "Suggestion");
            assert_eq!(
                s.review_notes.row_input(1).read(cx).value().to_string(),
                "Suggestion"
            );
        });
        let _ = std::fs::remove_file(&file);
    }

    /// CR-40: kinds that can't be written are not shown as saved: the reason
    /// is shown, nothing changes, and a retry after fixing it works.
    #[gpui::test]
    fn kinds_that_cannot_be_saved_say_so_and_stay_as_they_were(cx: &mut TestAppContext) {
        if isolate_test_homes(
            "features::settings::review_notes::tests::kinds_that_cannot_be_saved_say_so_and_stay_as_they_were",
        ) {
            return;
        }
        let (settings, mut cx) = settings_capture_window(cx);
        let dir = std::env::temp_dir().join(format!("gs-kinds-fail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // A file where the settings' folder should be: the write can't land.
        std::fs::write(dir.join("blocked"), "x").unwrap();
        let file = dir.join("blocked").join("settings.json");
        settings.update_in(&mut cx, |s, _, _| {
            s.review_notes.settings = Some(file.clone())
        });
        settings.update_in(&mut cx, |s, window, cx| {
            s.review_notes
                .new_name
                .update(cx, |i, cx| i.set_value("Perf", window, cx));
            s.add_note_kind(window, cx);
        });
        settings.read_with(&cx, |s, cx| {
            assert_eq!(
                s.review_notes.error(),
                Some("settings.review_notes.error_save")
            );
            assert_eq!(s.review_notes.kinds().len(), 4, "nothing changed");
            assert_eq!(
                s.review_notes.new_name.read(cx).value().as_ref(),
                "Perf",
                "the name stays, to retry"
            );
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// CR-42: while the kinds are the defaults, a language change shows them
    /// in the new language; kinds the user set keep their names.
    #[gpui::test]
    fn default_kinds_follow_the_language_and_set_ones_do_not(cx: &mut TestAppContext) {
        if isolate_test_homes(
            "features::settings::review_notes::tests::default_kinds_follow_the_language_and_set_ones_do_not",
        ) {
            return;
        }
        let (settings, mut cx) = settings_capture_window(cx);
        let file = std::env::temp_dir().join(format!("gs-kinds-lang-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&file);
        settings.update_in(&mut cx, |s, _, _| {
            s.review_notes.settings = Some(file.clone())
        });
        let first = |cx: &mut gpui_kit::VisualTestContext| {
            settings.read_with(cx, |s, _| s.review_notes.kinds()[0].name.clone())
        };
        assert_eq!(first(&mut cx), "Problem");
        cx.update(|_, cx| crate::shared::language::use_for_test("es", cx));
        cx.run_until_parked();
        assert_eq!(first(&mut cx), "Problema", "defaults in the new language");
        settings.update_in(&mut cx, |s, window, cx| {
            s.rename_note_kind(1, "Bug", window, cx)
        });
        cx.update(|_, cx| crate::shared::language::use_for_test("en", cx));
        cx.run_until_parked();
        assert_eq!(first(&mut cx), "Problema", "set kinds keep their names");
        let _ = std::fs::remove_file(&file);
    }
}
