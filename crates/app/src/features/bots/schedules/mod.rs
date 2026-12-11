//! A bot's schedules in its sheet, where its server keeps them
//! (`botSchedules`), below the daily work: each one's kind in words, the
//! first line of its work, its next run on the machine's clock, the runs it
//! skipped and what stops it; Edit and Remove (after a confirmation); Add
//! schedule while it has fewer than [`BOT_SCHEDULE_LIMIT`]. The editor
//! (`editor.rs`) takes the list's place while it is open. Its server keeps
//! the schedules and runs them; the list is read when the sheet opens and
//! after each change.

mod editor;
mod words;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::ButtonVariant;
use gpui_kit::component::{Icon, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::*;
use pi_rpc::remote::schedule::BOT_SCHEDULE_LIMIT;

use super::settings::BotSheet;
use crate::features::remote::{self, BotSchedules, ScheduleChange};
use crate::shared::{button::ActionButton, language, ui};
use editor::Editor;

/// What the sheet keeps of the bot's schedules.
pub(super) struct Schedules {
    editor: Option<Editor>,
    add_focus: FocusHandle,
    /// Read again, after a refused read.
    retry_focus: FocusHandle,
    /// Each listed schedule's Edit and Remove, in the list's order.
    row_focus: Vec<(FocusHandle, FocusHandle)>,
    send_error: Option<&'static str>,
    /// The changes its server had confirmed when a Remove went out, until
    /// its answer comes.
    removing: Option<u64>,
    /// Why the server refused the last Remove: the list's own refusal, as
    /// an editor keeps its Save's.
    refused: Option<String>,
}

impl Schedules {
    pub(super) fn new(cx: &mut App) -> Self {
        Self {
            editor: None,
            add_focus: cx.focus_handle(),
            retry_focus: cx.focus_handle(),
            row_focus: Vec::new(),
            send_error: None,
            removing: None,
            refused: None,
        }
    }

    pub(super) fn editing(&self) -> bool {
        self.editor.is_some()
    }
}

impl BotSheet {
    fn schedules_state<'a>(&self, cx: &'a App) -> Option<&'a BotSchedules> {
        super::machine(&self.target, cx)?.bot_schedules(&self.bot)
    }

    /// Read the bot's schedules (`change` is `None`), or change one.
    pub(super) fn request_schedules(&mut self, change: Option<ScheduleChange>, cx: &mut App) {
        self.schedules.send_error =
            remote::request_bot_schedules(&self.target, &self.bot, change, cx).err();
    }

    /// The places of the schedules that take the keyboard, in Tab's order.
    pub(super) fn schedule_stops(&self, cx: &App) -> Vec<FocusHandle> {
        match &self.schedules.editor {
            Some(editor) => editor.stops(cx),
            None => {
                let state = self.schedules_state(cx);
                let mut stops: Vec<FocusHandle> = Vec::new();
                if state.is_some_and(|s| s.read_refused.is_some()) {
                    stops.push(self.schedules.retry_focus.clone());
                }
                let listed = state.and_then(|s| s.list.as_ref()).into_iter().flatten();
                for (listed, (edit, remove)) in listed.zip(&self.schedules.row_focus) {
                    // One this version can't read has no Edit.
                    if listed.schedule.is_some() {
                        stops.push(edit.clone());
                    }
                    stops.push(remove.clone());
                }
                if self.can_add(cx) {
                    stops.push(self.schedules.add_focus.clone());
                }
                stops
            }
        }
    }

    /// Give the keyboard to `stop` when it is one of the editor's fields,
    /// which take it themselves; `false` for any other.
    pub(super) fn focus_schedule_field(
        &self,
        stop: &FocusHandle,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        (self.schedules.editor.as_ref()).is_some_and(|editor| editor.focus(stop, window, cx))
    }

    /// Whether the keyboard is in the schedule editor.
    pub(super) fn in_schedule_editor(&self, window: &Window, cx: &App) -> bool {
        (self.schedules.editor.as_ref()).is_some_and(|editor| {
            editor
                .stops(cx)
                .iter()
                .any(|s| s.contains_focused(window, cx))
        })
    }

    /// Enter or Space on one of the schedules' buttons; `false` when none
    /// has the keyboard.
    pub(super) fn press_schedule(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if let Some(editor) = &self.schedules.editor {
            if editor.save_focus.is_focused(window) {
                self.save_schedule(cx);
                return true;
            }
            if editor.cancel_focus.is_focused(window) {
                self.close_schedule_editor(window, cx);
                return true;
            }
            let day = (editor.day_focus.iter())
                .position(|focus| focus.is_focused(window))
                .map(|at| super::daily::WEEK[at]);
            if let Some(day) = day {
                self.toggle_schedule_day(day, cx);
            }
            return day.is_some();
        }
        if self.schedules.add_focus.is_focused(window) {
            self.open_schedule_editor(None, window, cx);
            return true;
        }
        if self.schedules.retry_focus.is_focused(window) {
            self.request_schedules(None, cx);
            cx.notify();
            return true;
        }
        let keys = self.listed_keys(cx);
        let pressed =
            (self.schedules.row_focus.iter().zip(keys)).find_map(|((edit, remove), key)| {
                if edit.is_focused(window) {
                    Some((key, true))
                } else if remove.is_focused(window) {
                    Some((key, false))
                } else {
                    None
                }
            });
        match pressed {
            Some((key, true)) => self.open_schedule_editor(Some(key), window, cx),
            Some((key, false)) => self.confirm_schedule_removal(key, window, cx),
            None => return false,
        }
        true
    }

    fn listed_keys(&self, cx: &App) -> Vec<String> {
        (self
            .schedules_state(cx)
            .and_then(|s| s.list.as_ref())
            .into_iter()
            .flatten())
        .map(|listed| listed.key.clone())
        .collect()
    }

    /// Whether Add schedule shows: the list was read, the last read went
    /// through, and the server holds fewer than its limit.
    fn can_add(&self, cx: &App) -> bool {
        self.schedules_state(cx).is_some_and(|s| {
            s.read_refused.is_none()
                && s.list
                    .as_ref()
                    .is_some_and(|list| list.len() < BOT_SCHEDULE_LIMIT)
        })
    }

    /// Open the editor on the listed schedule `key`, or on a new one.
    fn open_schedule_editor(
        &mut self,
        key: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let listed = key.as_ref().and_then(|key| {
            (self.schedules_state(cx)?.list.as_ref()?.iter())
                .find(|listed| listed.key == *key)?
                .schedule
                .clone()
        });
        if key.is_some() && listed.is_none() {
            return;
        }
        let today = self.machine_today(cx);
        let editor = Editor::new(listed, today, window, cx);
        editor.first_focus(window, cx);
        self.schedules.editor = Some(editor);
        self.schedules.send_error = None;
        self.schedules.refused = None;
        cx.notify();
    }

    pub(super) fn close_schedule_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.schedules.editor = None;
        self.schedules.send_error = None;
        self.focus_after_editor(window, cx);
        cx.notify();
    }

    /// Where the keyboard goes once the editor closes: to Add schedule, else
    /// Read again, else the first schedule's first button, else the sheet's
    /// Close; always something the sheet shows.
    fn focus_after_editor(&self, window: &mut Window, cx: &mut App) {
        let state = self.schedules_state(cx);
        let first = state
            .and_then(|s| s.list.as_ref()?.first())
            .zip(self.schedules.row_focus.first())
            .map(|(listed, (edit, remove))| match listed.schedule {
                Some(_) => edit,
                None => remove,
            });
        let target = if self.can_add(cx) {
            &self.schedules.add_focus
        } else if state.is_some_and(|s| s.read_refused.is_some()) {
            &self.schedules.retry_focus
        } else {
            first.unwrap_or(&self.close_focus)
        };
        target.clone().focus(window, cx);
    }

    /// Today's date on the machine's clock, as the list last reported its
    /// offset (UTC before any answer).
    fn machine_today(&self, cx: &App) -> String {
        let offset = self.machine_offset(cx).unwrap_or(0);
        gentle_core::bots::machine_time(now_secs(), offset).date
    }

    fn machine_offset(&self, cx: &App) -> Option<i32> {
        self.schedules_state(cx)?
            .clock
            .as_ref()
            .map(|clock| clock.utc_offset_minutes)
    }

    /// Ask before removing schedule `key`; only the confirmation sends it.
    fn confirm_schedule_removal(
        &mut self,
        key: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let title = language::text(cx, "bots.schedules.remove_title").replace("{}", &key);
        let why = language::text(cx, "bots.schedules.remove_why").replace("{}", &self.place);
        let (target, bot, sheet) = (
            self.target.clone(),
            self.bot.clone(),
            cx.entity().downgrade(),
        );
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let (target, bot, key, sheet) =
                (target.clone(), bot.clone(), key.clone(), sheet.clone());
            alert
                .title(title.clone())
                .description(why.clone())
                .ok_text(language::text(cx, "bots.schedules.remove_ok"))
                .ok_variant(ButtonVariant::Danger)
                .show_cancel(true)
                .on_ok(move |_, _, cx| {
                    let change = Some(ScheduleChange::Remove(key.clone()));
                    let sent = remote::request_bot_schedules(&target, &bot, change, cx);
                    let _ = sheet.update(cx, |sheet, cx| {
                        let changed = sheet.schedules_state(cx).map_or(0, |s| s.changed);
                        sheet.schedules.removing = sent.is_ok().then_some(changed);
                        sheet.schedules.refused = None;
                        sheet.schedules.send_error = sent.err();
                        cx.notify();
                    });
                    true
                })
        });
    }

    /// The schedules' part of the sheet, and the editor's actions while it
    /// is open; `None` where the machine keeps no schedules.
    pub(super) fn schedules_section(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(Div, Option<Div>)> {
        super::machine(&self.target, cx).filter(|m| m.schedules_online())?;
        self.settle_schedule_save(window, cx);
        let section = v_flex()
            .min_w_0()
            .gap_1()
            .pt_3()
            .debug_selector(|| "bot-schedules".into())
            .child(ui::section_label(language::text(
                cx,
                "bots.schedules.title",
            )));
        if self.schedules.editor.is_some() {
            let (editor, actions) = self.schedule_editor(cx);
            return Some((section.child(editor), Some(actions)));
        }
        let state = self.schedules_state(cx);
        let pending = state.is_some_and(BotSchedules::is_pending);
        let read_refused = state.and_then(|s| s.read_refused.clone());
        let list = state.and_then(|s| s.list.clone());
        let offset = self.machine_offset(cx).unwrap_or(0);
        let can_add = self.can_add(cx);
        let mut section = section;
        // A read the server refused says why, and offers to read again.
        if let Some(why) = read_refused {
            let text = language::text(cx, "bots.schedules.read_refused").replace("{}", &why);
            section = section
                .child(line(
                    "bot-schedules-read-refused".into(),
                    ui::warning(),
                    text,
                ))
                .child(
                    h_flex().pt_1().child(
                        ring(&self.schedules.retry_focus).child(
                            ActionButton::new("bot-schedules-retry")
                                .secondary()
                                .small()
                                .label(language::text(cx, "bots.schedules.retry"))
                                .disabled(pending)
                                .min_w_0()
                                .flex_shrink(1.)
                                .debug_selector(|| "bot-schedules-retry".into())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.request_schedules(None, cx);
                                    cx.notify();
                                })),
                        ),
                    ),
                );
        }
        let Some(list) = list else {
            let loading = language::text(cx, "bots.schedules.loading");
            let loading =
                pending.then(|| line("bot-schedules-loading".into(), ui::muted(), loading));
            return Some((section.children(loading), None));
        };
        if list.is_empty() {
            section = section.child(line(
                "bot-schedules-empty".into(),
                ui::muted(),
                language::text(cx, "bots.schedules.empty"),
            ));
        }
        while self.schedules.row_focus.len() < list.len() {
            self.schedules
                .row_focus
                .push((cx.focus_handle(), cx.focus_handle()));
        }
        let t = |key: &'static str| language::text(cx, key);
        for (listed, (edit_focus, remove_focus)) in list.iter().zip(&self.schedules.row_focus) {
            let key = listed.key.clone();
            let mut about = v_flex().flex_1().min_w_0().gap_0p5();
            about = match &listed.schedule {
                Some(schedule) => about
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(ui::fg())
                            .whitespace_normal()
                            .child(words::summary(&schedule.rule, &t)),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(ui::muted())
                            .child(super::title(&schedule.text)),
                    ),
                // A newer kind of schedule: named, never dropped.
                None => about.child(line(
                    format!("bot-schedule-{key}-unreadable"),
                    ui::muted(),
                    t("bots.schedules.unreadable").replace("{}", &key),
                )),
            };
            if let Some(next) = listed.next.first() {
                let when = words::run_text(next, offset, &t);
                about = about.child(line(
                    format!("bot-schedule-{key}-next"),
                    ui::faint(),
                    t("bots.schedules.next").replace("{}", &when),
                ));
            }
            if let Some(reason) = listed.last_skip.as_ref().filter(|_| listed.skipped > 0) {
                about = about.child(line(
                    format!("bot-schedule-{key}-skipped"),
                    ui::warning(),
                    t("bots.schedules.skipped")
                        .replace("{count}", &listed.skipped.to_string())
                        .replace("{reason}", reason),
                ));
            }
            if let Some(error) = &listed.error {
                let tag = format!("bot-schedule-{key}-error");
                about = about.child(
                    h_flex()
                        .min_w_0()
                        .items_start()
                        .gap_1()
                        .debug_selector(move || tag)
                        .child(
                            Icon::new(IconName::CircleAlert)
                                .xsmall()
                                .text_color(ui::danger()),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .text_xs()
                                .text_color(ui::danger())
                                .whitespace_normal()
                                .child(t("bots.schedules.error").replace("{}", error)),
                        ),
                );
            }
            let (edit_key, remove_key) = (key.clone(), key.clone());
            let edit = listed.schedule.is_some().then(|| {
                ring(edit_focus).child(
                    ActionButton::new(SharedString::from(format!("bot-schedule-edit-{key}")))
                        .ghost()
                        .xsmall()
                        .icon(IconName::Pencil)
                        .tooltip(t("bots.schedules.edit"))
                        .debug_selector({
                            let tag = format!("bot-schedule-edit-{key}");
                            move || tag
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_schedule_editor(Some(edit_key.clone()), window, cx)
                        })),
                )
            });
            let actions = h_flex().flex_none().gap_0p5().children(edit).child(
                ring(remove_focus).child(
                    ActionButton::new(SharedString::from(format!("bot-schedule-remove-{key}")))
                        .ghost()
                        .xsmall()
                        .icon(IconName::Trash)
                        .tooltip(t("bots.schedules.remove"))
                        .disabled(pending)
                        .debug_selector({
                            let tag = format!("bot-schedule-remove-{key}");
                            move || tag
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.confirm_schedule_removal(remove_key.clone(), window, cx)
                        })),
                ),
            );
            section = section.child(
                h_flex()
                    .min_w_0()
                    .items_start()
                    .gap_2()
                    .px_2()
                    .py_1p5()
                    .rounded_lg()
                    .bg(ui::well())
                    .debug_selector({
                        let tag = format!("bot-schedule-{key}");
                        move || tag
                    })
                    .child(about)
                    .child(actions),
            );
        }
        if can_add {
            section = section.child(
                h_flex().pt_1().child(
                    ring(&self.schedules.add_focus).child(
                        ActionButton::new("bot-schedule-add")
                            .secondary()
                            .small()
                            .icon(IconName::Plus)
                            .label(t("bots.schedules.add"))
                            .min_w_0()
                            .flex_shrink(1.)
                            .debug_selector(|| "bot-schedule-add".into())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_schedule_editor(None, window, cx)
                            })),
                    ),
                ),
            );
        } else if list.len() >= BOT_SCHEDULE_LIMIT {
            section = section.child(line(
                "bot-schedules-full".into(),
                ui::muted(),
                t("bots.schedules.full"),
            ));
        }
        let error = (self.schedules.refused.as_ref())
            .map(|why| t("bots.schedules.refused").replace("{}", why))
            .or_else(|| self.schedules.send_error.map(t));
        let error = error.map(|error| line("bot-schedules-refused".into(), ui::warning(), error));
        Some((section.children(error), None))
    }

    /// Close the editor once its server confirmed what it saved (the
    /// keyboard it had stays on the sheet); let it save again, with the
    /// server's reason, once an answer came that didn't. A Remove's refusal
    /// goes to the list the same way. A refusal reaches only what sent it.
    fn settle_schedule_save(&mut self, window: &mut Window, cx: &mut App) {
        let state = self.schedules_state(cx);
        let pending = state.is_some_and(BotSchedules::is_pending);
        let changed = state.map_or(0, |s| s.changed);
        let refused = state.and_then(|s| s.refused.clone());
        if let Some(at) = self.schedules.removing.filter(|_| !pending) {
            self.schedules.removing = None;
            if changed <= at {
                self.schedules.refused = refused.clone();
            }
        }
        let Some(editor) = &mut self.schedules.editor else {
            return;
        };
        match editor.saving {
            Some(at) if changed > at => {
                let had = (editor.stops(cx).iter()).any(|stop| stop.contains_focused(window, cx));
                self.schedules.editor = None;
                if had {
                    self.focus_after_editor(window, cx);
                }
            }
            Some(_) if !pending => {
                editor.saving = None;
                editor.refused = refused;
            }
            _ => {}
        }
    }
}

/// A line of small text, found in tests by `tag`.
fn line(tag: String, color: Hsla, text: String) -> Div {
    div()
        .min_w_0()
        .text_xs()
        .text_color(color)
        .whitespace_normal()
        .debug_selector(move || tag)
        .child(text)
}

/// A focus ring around a button the keyboard can reach.
fn ring(focus: &FocusHandle) -> Div {
    div()
        .flex_none()
        .track_focus(focus)
        .rounded_lg()
        .border_1()
        .border_color(transparent_black())
        .focus_visible(|s| s.border_color(ui::petal()))
}

/// Unix seconds now, on this computer's clock.
fn now_secs() -> i64 {
    crate::features::usage::now_ms().div_euclid(1000)
}
