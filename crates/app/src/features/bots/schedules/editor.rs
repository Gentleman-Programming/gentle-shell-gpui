//! The schedule editor, in the sheet in the list's place: a name the key
//! comes from (the key alone, read-only, once saved), the work's text, the
//! kind and only that kind's fields, checked as they are typed with the
//! rule's own parser, whose reason shows as it is; the next runs on the
//! machine's clock while the rule is valid. Save sends it; a refusal keeps
//! the editor with the server's reason. A new schedule's key is fixed at
//! its first Save, so a retry replaces what that Save stored (the server
//! keeps one schedule per key) instead of adding another.

use gentle_core::bots::schedule_key;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::{Sizable as _, h_flex, v_flex};
use gpui_kit::*;
use pi_rpc::remote::schedule::{self, BotSchedule, Rule};
use serde_json::json;

use super::super::daily::{DAY_NAMES, WEEK, offset_text};
use super::super::settings::BotSheet;
use super::words::{self, Form, KINDS, Kind, NTHS, ONS, On};
use super::{BotSchedules, line, ring};
use crate::features::remote::ScheduleChange;
use crate::shared::{button::ActionButton, language, ui};

/// A schedule being written or changed.
pub(super) struct Editor {
    /// The listed schedule it changes; `None` while it is a new one.
    from: Option<BotSchedule>,
    /// A new schedule's key from its first Save on.
    pinned: Option<String>,
    /// Why the server refused this editor's last Save.
    pub(super) refused: Option<String>,
    name: Entity<InputState>,
    text: Entity<TextareaState>,
    kind: Kind,
    hours: bool,
    on: On,
    nth: i8,
    weekday: u8,
    /// Indexed by weekday, 0 being Sunday.
    days: [bool; 7],
    /// What of the rule read stays as it was ([`Form`]).
    keep_days: bool,
    keep_cycle: bool,
    /// Each kind's "every", so switching kinds keeps what each had.
    every_minutes: Entity<InputState>,
    every_days: Entity<InputState>,
    every_weeks: Entity<InputState>,
    every_months: Entity<InputState>,
    from_time: Entity<InputState>,
    to_time: Entity<InputState>,
    times: Entity<InputState>,
    date: Entity<InputState>,
    count: Entity<InputState>,
    day: Entity<InputState>,
    /// The changes its server had confirmed when Save sent it, until an
    /// answer comes.
    pub(super) saving: Option<u64>,
    /// Each weekday toggle's, Monday first.
    pub(super) day_focus: Vec<FocusHandle>,
    pub(super) cancel_focus: FocusHandle,
    pub(super) save_focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

/// What the editor shows for its kind, in order: each draws its caption and
/// controls, and gives its fields to Tab ([`Editor::parts`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    /// The kind's "every" (with minutes or hours for an interval).
    Every,
    Window,
    Times,
    Date,
    Count,
    /// Which day of the month: a day, the last, or the nth weekday.
    On,
    DayOfMonth,
    Nth,
    Days,
}

/// A field's change draws the editor again.
fn redraw<T>(_: &mut BotSheet, _: Entity<T>, event: &InputEvent, cx: &mut Context<BotSheet>) {
    if let InputEvent::Change = event {
        cx.notify();
    }
}

fn field(value: String, window: &mut Window, cx: &mut Context<BotSheet>) -> Entity<InputState> {
    cx.new(|cx| InputState::new(window, cx).default_value(value))
}

impl Editor {
    /// On `listed`, or on a new schedule whose dates start `today`.
    pub(super) fn new(
        listed: Option<BotSchedule>,
        today: String,
        window: &mut Window,
        cx: &mut Context<BotSheet>,
    ) -> Self {
        let mut form = listed
            .as_ref()
            .map_or_else(|| Form::new(today.clone()), |listed| Form::of(&listed.rule));
        if form.date.is_empty() {
            form.date = today;
        }
        let every = |kind: Kind, otherwise: &str| {
            if form.kind == kind {
                form.every.clone()
            } else {
                otherwise.to_string()
            }
        };
        let [minutes, days, weeks, months] =
            [Kind::Interval, Kind::EveryDays, Kind::Weekly, Kind::Monthly]
                .map(|kind| every(kind, kind.default_every()));
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(language::text(cx, "bots.schedules.name_placeholder"))
        });
        let text = cx.new(|cx| {
            let area = TextareaState::new(window, cx)
                .auto_grow(2, 5)
                .placeholder(language::text(cx, "bots.schedules.text_placeholder"));
            match &listed {
                Some(listed) => area.default_value(listed.text.clone()),
                None => area,
            }
        });
        let mut editor = Self {
            from: listed,
            pinned: None,
            refused: None,
            name,
            text,
            kind: form.kind,
            hours: form.hours,
            on: form.on,
            nth: form.nth,
            weekday: form.weekday,
            days: form.days,
            keep_days: form.keep_days,
            keep_cycle: form.keep_cycle,
            every_minutes: field(minutes, window, cx),
            every_days: field(days, window, cx),
            every_weeks: field(weeks, window, cx),
            every_months: field(months, window, cx),
            from_time: field(form.from_time.clone(), window, cx),
            to_time: field(form.to_time.clone(), window, cx),
            times: field(form.times.clone(), window, cx),
            date: field(form.date.clone(), window, cx),
            count: field(form.count.clone(), window, cx),
            day: field(form.day.clone(), window, cx),
            saving: None,
            day_focus: (0..7).map(|_| cx.focus_handle()).collect(),
            cancel_focus: cx.focus_handle(),
            save_focus: cx.focus_handle(),
            _subscriptions: Vec::new(),
        };
        let mut subscriptions: Vec<Subscription> = (editor.inputs().into_iter())
            .map(|input| cx.subscribe(input, redraw))
            .collect();
        subscriptions.push(cx.subscribe(&editor.text, redraw));
        editor._subscriptions = subscriptions;
        editor
    }

    /// Every single-line field, whether its kind shows it or not.
    fn inputs(&self) -> [&Entity<InputState>; 11] {
        [
            &self.name,
            &self.every_minutes,
            &self.every_days,
            &self.every_weeks,
            &self.every_months,
            &self.from_time,
            &self.to_time,
            &self.times,
            &self.date,
            &self.count,
            &self.day,
        ]
    }

    /// The chosen kind's "every" field.
    fn every(&self) -> &Entity<InputState> {
        match self.kind {
            Kind::EveryDays => &self.every_days,
            Kind::Weekly => &self.every_weeks,
            Kind::Monthly => &self.every_months,
            _ => &self.every_minutes,
        }
    }

    fn value(input: &Entity<InputState>, cx: &App) -> String {
        input.read(cx).value().to_string()
    }

    /// What the fields hold now.
    fn form(&self, cx: &App) -> Form {
        Form {
            kind: self.kind,
            every: Self::value(self.every(), cx),
            hours: self.hours,
            from_time: Self::value(&self.from_time, cx),
            to_time: Self::value(&self.to_time, cx),
            times: Self::value(&self.times, cx),
            date: Self::value(&self.date, cx),
            count: Self::value(&self.count, cx),
            on: self.on,
            day: Self::value(&self.day, cx),
            nth: self.nth,
            weekday: self.weekday,
            days: self.days,
            keep_days: self.keep_days,
            keep_cycle: self.keep_cycle,
        }
    }

    /// The kind's parts, in the order they show: one list for drawing them
    /// and for Tab's order.
    fn parts(&self, cx: &App) -> Vec<Part> {
        use Part::*;
        match self.kind {
            Kind::Interval => vec![Every, Window, Days],
            Kind::Times => vec![Times, Days],
            Kind::EveryDays => vec![Every, Date, Times],
            Kind::Weekly => vec![Every, Date, Times, Days],
            Kind::Monthly => {
                let mut parts = vec![On];
                parts.extend(match self.on {
                    words::On::Day => Some(DayOfMonth),
                    words::On::Last => None,
                    words::On::Nth => Some(Nth),
                });
                parts.extend([Times, Every]);
                if self.form(cx).counts_months() {
                    parts.push(Date);
                }
                parts
            }
            Kind::Random => vec![Window, Count, Days],
        }
    }

    /// The fields of `part` that take the keyboard, in order.
    fn part_fields(&self, part: Part) -> Vec<&Entity<InputState>> {
        match part {
            Part::Every => vec![self.every()],
            Part::Window => vec![&self.from_time, &self.to_time],
            Part::Times => vec![&self.times],
            Part::Date => vec![&self.date],
            Part::Count => vec![&self.count],
            Part::DayOfMonth => vec![&self.day],
            Part::On | Part::Nth | Part::Days => Vec::new(),
        }
    }

    /// The places that take the keyboard, in Tab's order.
    pub(super) fn stops(&self, cx: &App) -> Vec<FocusHandle> {
        let mut stops = Vec::new();
        if self.from.is_none() {
            stops.push(self.name.read(cx).focus_handle(cx));
        }
        stops.push(self.text.read(cx).focus_handle(cx));
        for part in self.parts(cx) {
            let fields = self.part_fields(part).into_iter();
            stops.extend(fields.map(|input| input.read(cx).focus_handle(cx)));
            if part == Part::Days {
                stops.extend(self.day_focus.iter().cloned());
            }
        }
        stops.extend([self.cancel_focus.clone(), self.save_focus.clone()]);
        stops
    }

    /// Give the keyboard to the field whose place is `stop`; `false` when
    /// it is none of them.
    pub(super) fn focus(&self, stop: &FocusHandle, window: &mut Window, cx: &mut App) -> bool {
        if self.text.read(cx).focus_handle(cx) == *stop {
            self.text.update(cx, |area, cx| area.focus(window, cx));
            return true;
        }
        let input =
            (self.inputs().into_iter()).find(|input| input.read(cx).focus_handle(cx) == *stop);
        input.is_some_and(|input| {
            input.update(cx, |input, cx| input.focus(window, cx));
            true
        })
    }

    /// The name of a new schedule, else its text, takes the keyboard.
    pub(super) fn first_focus(&self, window: &mut Window, cx: &mut App) {
        if self.from.is_none() {
            self.name.update(cx, |input, cx| input.focus(window, cx));
        } else {
            self.text.update(cx, |area, cx| area.focus(window, cx));
        }
    }

    /// Its key: the one it was listed with, else the one its first Save
    /// sent, else one from its name that none of `taken` has.
    fn key(&self, taken: &[String], cx: &App) -> String {
        match (&self.from, &self.pinned) {
            (Some(listed), _) => listed.key.clone(),
            (None, Some(pinned)) => pinned.clone(),
            (None, None) => {
                let taken: Vec<&str> = taken.iter().map(String::as_str).collect();
                schedule_key(&Self::value(&self.name, cx), &taken)
            }
        }
    }
}

impl BotSheet {
    /// The schedule the editor holds, as it would be sent; `None` while its
    /// text is blank, or with the parser's reason while it isn't valid.
    fn edited_schedule(&self, cx: &App) -> Option<Result<BotSchedule, String>> {
        let editor = self.schedules.editor.as_ref()?;
        let text = editor.text.read(cx).value().to_string();
        let form = editor.form(cx);
        if let Some(why) = words::problem(&form, &|key| language::text(cx, key)) {
            return Some(Err(why));
        }
        let rule = form.rule();
        if text.trim().is_empty() {
            return None;
        }
        let key = editor.key(&self.listed_keys(cx), cx);
        Some(BotSchedule::parse(
            &json!({"key": key, "text": text, "rule": rule}),
        ))
    }

    pub(in super::super) fn save_schedule(&mut self, cx: &mut Context<Self>) {
        let Some(Ok(schedule)) = self.edited_schedule(cx) else {
            return;
        };
        let state = self.schedules_state(cx);
        let changed = state.map_or(0, |s| s.changed);
        if state.is_some_and(BotSchedules::is_pending)
            || (self.schedules.editor.as_ref()).is_none_or(|e| e.saving.is_some())
        {
            return;
        }
        let key = schedule.key.clone();
        self.request_schedules(Some(ScheduleChange::Set(schedule)), cx);
        if self.schedules.send_error.is_none()
            && let Some(editor) = &mut self.schedules.editor
        {
            editor.saving = Some(changed);
            editor.refused = None;
            editor.pinned.get_or_insert(key);
        }
        cx.notify();
    }

    /// A picker's handler: `choose` the option picked in the editor, and
    /// draw it again.
    fn choose(
        choose: impl Fn(&mut Editor, usize) + 'static,
        cx: &Context<Self>,
    ) -> impl Fn(&usize, &mut Window, &mut App) + 'static {
        let sheet = cx.entity().downgrade();
        move |picked, _, cx| {
            let _ = sheet.update(cx, |sheet, cx| {
                if let Some(editor) = &mut sheet.schedules.editor {
                    choose(editor, *picked);
                }
                cx.notify();
            });
        }
    }

    /// The editor, in the list's place, and its Cancel and Save, which the
    /// sheet keeps with its own actions, out of its scrolling body.
    pub(super) fn schedule_editor(&mut self, cx: &mut Context<Self>) -> (Div, Div) {
        let checked = self.edited_schedule(cx);
        let state = self.schedules_state(cx);
        let pending = state.is_some_and(BotSchedules::is_pending);
        let clock = state.and_then(|s| s.clock.clone());
        let taken = self.listed_keys(cx);
        let Some(editor) = &self.schedules.editor else {
            return (v_flex(), h_flex());
        };
        let t = |key: &'static str| language::text(cx, key);
        let caption = |key: &'static str| {
            div()
                .pt_1()
                .text_xs()
                .text_color(ui::muted())
                .child(language::text(cx, key))
        };
        let input = |state: &Entity<InputState>, tag: &'static str, width: Option<f32>| {
            let field = ui::field()
                .debug_selector(move || tag.into())
                .child(Input::new(state).appearance(false).small());
            match width {
                Some(width) => field.flex_none().w(rems(width / 16.)),
                None => field.flex_1().min_w_0(),
            }
        };
        let key = editor.key(&taken, cx);
        let mut body = v_flex()
            .min_w_0()
            .gap_1()
            .debug_selector(|| "bot-schedule-editor".into());
        if editor.from.is_none() {
            body = body
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .child(t("bots.schedules.new")),
                )
                .child(caption("bots.schedules.name"))
                .child(h_flex().child(input(&editor.name, "bot-schedule-name", None)));
        }
        body = body
            .child(line(
                "bot-schedule-key".into(),
                ui::faint(),
                t("bots.schedules.key").replace("{}", &key),
            ))
            .child(
                div()
                    .mt_1()
                    .rounded_lg()
                    .bg(ui::well())
                    .border_1()
                    .border_color(ui::input())
                    .debug_selector(|| "bot-schedule-text".into())
                    .child(Textarea::new(&editor.text).appearance(false)),
            )
            .child(caption("bots.schedules.kind"))
            .child(
                div().debug_selector(|| "bot-schedule-kinds".into()).child(
                    ui::segmented(
                        "bot-schedule-kind",
                        &KINDS.map(|kind| kind.name(&t)),
                        KINDS.iter().position(|kind| *kind == editor.kind),
                        Self::choose(|editor, at| editor.kind = KINDS[at], cx),
                    )
                    .flex_wrap(),
                ),
            );
        for part in editor.parts(cx) {
            body = match part {
                Part::Every => {
                    let caption_key = match editor.kind {
                        Kind::EveryDays => "bots.schedules.every_days",
                        Kind::Weekly => "bots.schedules.every_weeks",
                        Kind::Monthly => "bots.schedules.every_months",
                        _ => "bots.schedules.every_minutes",
                    };
                    let units = [
                        t("bots.schedules.unit.minutes"),
                        t("bots.schedules.unit.hours"),
                    ];
                    let unit = (editor.kind == Kind::Interval).then(|| {
                        ui::segmented(
                            "bot-schedule-unit",
                            &units,
                            Some(usize::from(editor.hours)),
                            Self::choose(|editor, at| editor.hours = at == 1, cx),
                        )
                    });
                    body.child(caption(caption_key)).child(
                        h_flex()
                            .min_w_0()
                            .flex_wrap()
                            .gap_2()
                            .child(input(editor.every(), "bot-schedule-every", Some(72.)))
                            .children(unit),
                    )
                }
                Part::Window => body
                    .child(caption(match editor.kind {
                        Kind::Random => "bots.schedules.window_required",
                        _ => "bots.schedules.window",
                    }))
                    .child(
                        h_flex()
                            .min_w_0()
                            .gap_1()
                            .debug_selector(|| "bot-schedule-window".into())
                            .child(input(
                                &editor.from_time,
                                "bot-schedule-from-time",
                                Some(84.),
                            ))
                            .child(div().text_xs().text_color(ui::muted()).child("–"))
                            .child(input(&editor.to_time, "bot-schedule-to-time", Some(84.))),
                    ),
                Part::Times => body
                    .child(caption("bots.schedules.times"))
                    .child(h_flex().child(input(&editor.times, "bot-schedule-times", None))),
                Part::Date => body
                    .child(caption("bots.schedules.from"))
                    .child(h_flex().child(input(&editor.date, "bot-schedule-date", Some(120.)))),
                Part::Count => body
                    .child(caption("bots.schedules.count"))
                    .child(h_flex().child(input(&editor.count, "bot-schedule-count", Some(72.)))),
                Part::On => body.child(caption("bots.schedules.on")).child(
                    div().child(
                        ui::segmented(
                            "bot-schedule-on",
                            &ONS.map(|on| on.name(&t)),
                            ONS.iter().position(|on| *on == editor.on),
                            Self::choose(|editor, at| editor.on = ONS[at], cx),
                        )
                        .flex_wrap(),
                    ),
                ),
                Part::DayOfMonth => body.child(h_flex().child(input(
                    &editor.day,
                    "bot-schedule-day-of-month",
                    Some(72.),
                ))),
                Part::Nth => {
                    let nths = NTHS.map(|nth| words::nth_choice(nth, &t));
                    let days = WEEK.map(|day| t(DAY_NAMES[day as usize]));
                    body.child(
                        div().child(
                            ui::segmented(
                                "bot-schedule-nth",
                                &nths,
                                NTHS.iter().position(|nth| *nth == editor.nth),
                                Self::choose(|editor, at| editor.nth = NTHS[at], cx),
                            )
                            .flex_wrap(),
                        ),
                    )
                    .child(
                        div().child(
                            ui::segmented(
                                "bot-schedule-weekday",
                                &days,
                                WEEK.iter().position(|day| *day == editor.weekday),
                                Self::choose(|editor, at| editor.weekday = WEEK[at], cx),
                            )
                            .flex_wrap(),
                        ),
                    )
                }
                Part::Days => {
                    let days =
                        WEEK.iter().zip(&editor.day_focus).map(|(&day, focus)| {
                            let on = editor.days[day as usize];
                            div()
                                .id(("bot-schedule-day", day as usize))
                                .flex_none()
                                .track_focus(focus)
                                .rounded_md()
                                .border_1()
                                .border_color(transparent_black())
                                .focus_visible(|s| s.border_color(ui::petal()))
                                .cursor_pointer()
                                .debug_selector(move || format!("bot-schedule-day-{day}"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.toggle_schedule_day(day, cx)
                                }))
                                .child(ui::chip(
                                    language::text(cx, DAY_NAMES[day as usize]),
                                    if on { ui::accent() } else { ui::muted() },
                                ))
                        });
                    body.child(caption("bots.schedules.days"))
                        .child(h_flex().flex_wrap().gap_1().children(days))
                }
            };
        }
        match (&checked, &clock) {
            (Some(Err(why)), _) => {
                body = body.child(line(
                    "bot-schedule-invalid".into(),
                    ui::warning(),
                    t("bots.schedules.invalid").replace("{}", why),
                ));
            }
            (_, Some(clock)) => {
                // A blank text doesn't stop the runs from showing.
                if let Ok(rule) = Rule::parse(&editor.form(cx).rule()) {
                    // One offset for every run: the app can't tell when the
                    // machine's zone changes it (its server can, and sends
                    // each listed run's own); a preview past a daylight
                    // saving change may read an hour off until it is saved.
                    let offset = clock.utc_offset_minutes;
                    let seed = schedule::seed(&self.bot, &key);
                    let runs = schedule::upcoming(&rule, &seed, super::now_secs(), 3, &|_| {
                        i64::from(offset) * 60
                    });
                    let now = t("bots.daily.clock")
                        .replace("{time}", &clock.time)
                        .replace("{offset}", &offset_text(offset));
                    body = body.child(
                        v_flex()
                            .min_w_0()
                            .pt_1()
                            .debug_selector(|| "bot-schedule-preview".into())
                            .child(caption("bots.schedules.preview"))
                            .children(runs.iter().map(|run| {
                                div()
                                    .text_xs()
                                    .font_family(ui::mono())
                                    .text_color(ui::fg())
                                    .child(words::when(run.at, offset, &t))
                            }))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(ui::faint())
                                    .whitespace_normal()
                                    .child(now),
                            ),
                    );
                }
            }
            _ => {}
        }
        let saving = editor.saving.is_some();
        if saving {
            body = body.child(line(
                "bot-schedule-pending".into(),
                ui::muted(),
                t("bots.schedules.pending"),
            ));
        }
        let error = (editor.refused.as_ref())
            .map(|why| t("bots.schedules.refused").replace("{}", why))
            .or_else(|| self.schedules.send_error.map(t));
        body = body
            .children(error.map(|error| line("bot-schedule-refused".into(), ui::warning(), error)));
        let unsaveable = !matches!(checked, Some(Ok(_)));
        let actions = h_flex()
            .gap_2()
            .child(
                ring(&editor.cancel_focus).child(
                    ActionButton::new("bot-schedule-cancel")
                        .ghost()
                        .small()
                        .label(t("bots.schedules.cancel"))
                        .debug_selector(|| "bot-schedule-cancel".into())
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.close_schedule_editor(window, cx)
                        })),
                ),
            )
            .child(
                ring(&editor.save_focus).child(
                    ActionButton::new("bot-schedule-save")
                        .primary()
                        .small()
                        .label(t("bots.schedules.save"))
                        .disabled(pending || saving || unsaveable)
                        .loading(saving)
                        .debug_selector(|| "bot-schedule-save".into())
                        .on_click(cx.listener(|this, _, _, cx| this.save_schedule(cx))),
                ),
            );
        (body, actions)
    }

    pub(super) fn toggle_schedule_day(&mut self, day: u8, cx: &mut Context<Self>) {
        if let Some(editor) = &mut self.schedules.editor {
            editor.days[day as usize] ^= true;
            cx.notify();
        }
    }
}
