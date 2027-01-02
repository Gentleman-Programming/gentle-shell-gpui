//! A bot's scheduled work in its sheet: what it does, when it runs (a time
//! and weekdays on the machine's clock, where its server takes them), the
//! plain sentence of when that is, Save and Turn off. Its server keeps the
//! rule and runs it.

use std::time::{Duration, Instant};

use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::*;
use pi_rpc::remote::relay::{BotDailyActivation, MachineClock, minute_of_day};

use super::settings::BotSheet;
use crate::features::remote;
use crate::shared::{button::ActionButton, language, ui};

/// Weekdays as the server numbers them (0 is Sunday), shown Monday first.
pub(super) const WEEK: [u8; 7] = [1, 2, 3, 4, 5, 6, 0];

const DAY_NAMES: [&str; 7] = [
    "bots.daily.day.0",
    "bots.daily.day.1",
    "bots.daily.day.2",
    "bots.daily.day.3",
    "bots.daily.day.4",
    "bots.daily.day.5",
    "bots.daily.day.6",
];

/// The time and weekdays being chosen, and the rule they were filled from.
pub(super) struct Schedule {
    from: Option<BotDailyActivation>,
    pub(super) time: Entity<InputState>,
    /// Indexed by weekday, 0 being Sunday.
    days: [bool; 7],
    _subscription: Subscription,
}

/// `days` in words: every day, or Monday-first names with runs of three or
/// more as ranges ("Mon–Fri", "Mon, Wed").
fn days_text(days: Option<&[u8]>, every: String, name: impl Fn(u8) -> String) -> String {
    let Some(days) = days.filter(|days| days.len() < 7) else {
        return every;
    };
    let mut runs: Vec<Vec<u8>> = Vec::new();
    for (at, day) in WEEK.iter().enumerate().filter(|(_, d)| days.contains(d)) {
        match runs.last_mut() {
            Some(run) if WEEK.get(at.wrapping_sub(1)) == run.last() => run.push(*day),
            _ => runs.push(vec![*day]),
        }
    }
    runs.iter()
        .flat_map(|run| match run.as_slice() {
            [first, .., last] if run.len() >= 3 => {
                vec![format!("{}–{}", name(*first), name(*last))]
            }
            run => run.iter().map(|day| name(*day)).collect(),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// How long a change must be in flight before its pending state shows:
/// a local server answers in milliseconds, and showing the pending state
/// for that long only flashes it.
pub(super) const PENDING_VISIBLE_AFTER: Duration = Duration::from_millis(300);

/// How long a confirmation stays next to the actions after a change lands.
pub(super) const CONFIRMED_FOR: Duration = Duration::from_millis(2_500);

/// What a settled change confirms.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DailyConfirmation {
    Saved,
    TurnedOff,
}

/// A saved rule as sent, without its work key (the server fills that
/// in): its text, time and days.
type DailyRuleSig = (String, Option<String>, Option<Vec<u8>>);

/// One change of scheduled work in flight, and its confirmation after it
/// lands: the flight is taken exactly once when the server's answer
/// clears the pending request and the rule read matches the one sent,
/// and a failure (or a mismatched read, e.g. after a reconnect) confirms
/// nothing, leaving the error line to say so.
#[derive(Default)]
pub(super) struct DailySave {
    in_flight: Option<(DailyConfirmation, Instant, Option<DailyRuleSig>)>,
    confirmed: Option<(DailyConfirmation, Instant)>,
    _wake: Option<Task<()>>,
}

impl DailySave {
    /// Start a change, expecting `expected` (`None` for a Turn off);
    /// `false` while one is already in flight, so a second Save or
    /// Turn off never sends again.
    fn begin(
        &mut self,
        kind: DailyConfirmation,
        expected: Option<DailyRuleSig>,
        now: Instant,
    ) -> bool {
        if self.in_flight.is_some() {
            return false;
        }
        self.confirmed = None;
        self.in_flight = Some((kind, now, expected));
        true
    }

    /// Drop the confirmation a failed attempt would otherwise leave up
    /// beside its error.
    fn forget_confirmation(&mut self) {
        self.confirmed = None;
    }

    /// Take the flight once the request is no longer pending and the
    /// rule has been read (`rule` is that read), confirming it only
    /// when nothing failed, the rule read is the one this flight sent
    /// (for a Turn off, none), and this change's own reply landed
    /// (`applied`): a read after a reconnect returning the old rule —
    /// even one matching an unchanged save — confirms nothing, since
    /// no reply to this request was ever received. `true` only on
    /// that one render.
    fn settle(
        &mut self,
        pending: bool,
        failed: bool,
        applied: bool,
        rule: Option<&Option<BotDailyActivation>>,
        now: Instant,
    ) -> bool {
        if pending {
            return false;
        }
        let Some(rule) = rule else {
            return false;
        };
        let Some((kind, _, expected)) = self.in_flight.take() else {
            return false;
        };
        let matched = match (&expected, rule) {
            (Some(sig), Some(actual)) => {
                actual.text == sig.0 && actual.time == sig.1 && actual.days == sig.2
            }
            (None, None) => true,
            _ => false,
        };
        if !failed && matched && applied {
            self.confirmed = Some((kind, now));
        }
        true
    }

    /// Whether the pending state shows: for a change, only once it has
    /// taken long enough to be read; a read in flight shows at once.
    fn pending_visible(&self, pending: bool, now: Instant) -> bool {
        if !pending {
            return false;
        }
        match self.in_flight {
            Some((_, since, _)) => now.saturating_duration_since(since) >= PENDING_VISIBLE_AFTER,
            None => true,
        }
    }

    /// The confirmation still on show at `now`.
    fn confirmation(&mut self, now: Instant) -> Option<DailyConfirmation> {
        let (kind, at) = self.confirmed?;
        if now.saturating_duration_since(at) >= CONFIRMED_FOR {
            self.confirmed = None;
            None
        } else {
            Some(kind)
        }
    }
}

fn offset_text(minutes: i32) -> String {
    let sign = if minutes < 0 { '-' } else { '+' };
    let minutes = minutes.unsigned_abs();
    format!("{sign}{:02}:{:02}", minutes / 60, minutes % 60)
}

impl BotSheet {
    /// Read the rule (`set` is `None`), save `Some(rule)` (its work key is
    /// the one read) or turn it off.
    pub(super) fn request(
        &mut self,
        set: Option<Option<BotDailyActivation>>,
        cx: &mut Context<Self>,
    ) {
        let kind = match &set {
            Some(Some(_)) => Some(DailyConfirmation::Saved),
            Some(None) => Some(DailyConfirmation::TurnedOff),
            None => None,
        };
        let expected = match &set {
            Some(Some(daily)) => Some((daily.text.clone(), daily.time.clone(), daily.days.clone())),
            _ => None,
        };
        self.send_error = remote::request_bot_daily(&self.target, &self.bot, set, cx).err();
        if let Some(kind) = kind {
            if self.send_error.is_some() {
                self.daily_save.forget_confirmation();
            } else if self.daily_save.begin(kind, expected, Instant::now()) {
                self.wake_after(PENDING_VISIBLE_AFTER, cx);
            }
        }
        cx.notify();
    }

    /// Redraw after `delay`, so the pending state and the confirmation
    /// appear and go at their times even if nothing else redraws.
    fn wake_after(&mut self, delay: Duration, cx: &mut Context<Self>) {
        self.daily_save._wake = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |_, cx| cx.notify());
        }));
    }

    pub(super) fn save(&mut self, cx: &mut Context<Self>) {
        if self.pending(cx) {
            return;
        }
        if let Some((_, editor)) = &self.editor {
            let text = editor.read(cx).value().to_string();
            let Ok(schedule) = self.chosen(cx) else {
                return;
            };
            let (time, days) = schedule.unzip();
            let daily = BotDailyActivation {
                work_key: String::new(),
                text,
                time,
                days,
            };
            self.request(Some(Some(daily)), cx);
        }
    }

    /// The time and days to send: none where the server takes none, or for
    /// a rule at 00:00 UTC whose time and days are left as shown; an error
    /// while they can't be saved.
    fn chosen(&self, cx: &App) -> Result<Option<(String, Vec<u8>)>, ()> {
        let Some(schedule) = &self.schedule else {
            return Ok(None);
        };
        if self.clock(cx).is_none() {
            return Ok(None);
        }
        let time = schedule.time.read(cx).value().to_string();
        let days: Vec<u8> = (0..7).filter(|day| schedule.days[*day as usize]).collect();
        if minute_of_day(&time).is_none() || days.is_empty() {
            return Err(());
        }
        let utc = schedule
            .from
            .as_ref()
            .is_some_and(|rule| rule.time.is_none());
        if utc && time == "00:00" && days.len() == 7 {
            return Ok(None);
        }
        Ok(Some((time, days)))
    }

    pub(super) fn toggle_day(&mut self, day: u8, cx: &mut Context<Self>) {
        if let Some(schedule) = &mut self.schedule {
            schedule.days[day as usize] ^= true;
            cx.notify();
        }
    }

    pub(super) fn turn_off(&mut self, cx: &mut Context<Self>) {
        if !self.pending(cx) && self.daily_text(cx).is_some() {
            self.request(Some(None), cx);
        }
    }

    pub(super) fn pending(&self, cx: &App) -> bool {
        super::machine(&self.target, cx)
            .and_then(|m| m.bot_daily(&self.bot))
            .is_some_and(|daily| daily.is_pending())
    }

    /// The machine's clock, where its server takes a time and days.
    pub(super) fn clock(&self, cx: &App) -> Option<MachineClock> {
        super::machine(&self.target, cx)?
            .bot_daily(&self.bot)?
            .clock
            .clone()
    }

    /// The daily work's text while it is on, once read.
    pub(super) fn daily_text(&self, cx: &App) -> Option<String> {
        super::machine(&self.target, cx)?
            .bot_daily(&self.bot)?
            .rule
            .clone()?
            .map(|rule| rule.text)
    }

    /// The time field and day toggles, filled again when the rule read
    /// changes.
    fn fill_schedule(
        &mut self,
        rule: &Option<BotDailyActivation>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.schedule.as_ref().is_some_and(|s| s.from == *rule) {
            return;
        }
        // A new rule starts at 09:00 every day; one at 00:00 UTC shows 00:00.
        let shown = match rule {
            Some(rule) => rule.time.clone().unwrap_or_else(|| "00:00".into()),
            None => "09:00".into(),
        };
        let time = cx.new(|cx| InputState::new(window, cx).default_value(shown));
        let mut days = [true; 7];
        if let Some(chosen) = rule.as_ref().and_then(|rule| rule.days.as_ref()) {
            days = [false; 7];
            for day in chosen {
                days[*day as usize] = true;
            }
        }
        let subscription = cx.subscribe(&time, |_, _, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                cx.notify();
            }
        });
        self.schedule = Some(Schedule {
            from: rule.clone(),
            time,
            days,
            _subscription: subscription,
        });
    }

    /// The daily work's part: what it does each day, when it runs, and Save
    /// and Turn off; `None` where the machine has no daily work.
    pub(super) fn daily(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(Div, Div)> {
        let machine = super::machine(&self.target, cx).filter(|m| m.daily_online())?;
        let state = machine.bot_daily(&self.bot);
        let pending = state.is_some_and(|state| state.is_pending());
        let refused = state.and_then(|state| state.refused.clone());
        let rule = state.and_then(|state| state.rule.clone());
        let clock = self.clock(cx);
        // The answer to a change clears its pending request; taking the
        // flight here confirms it once, and only when the rule read is
        // the one sent. A refusal or a failed send keeps the error line
        // below; a settle with neither (a reconnect read of the old
        // rule) says the work is unavailable instead of confirming.
        let failed = refused.is_some() || self.send_error.is_some();
        let applied = state.is_some_and(|state| state.change_applied());
        if self
            .daily_save
            .settle(pending, failed, applied, rule.as_ref(), Instant::now())
        {
            if self.daily_save.confirmed.is_some() {
                self.wake_after(CONFIRMED_FOR, cx);
            } else if refused.is_none() && self.send_error.is_none() {
                self.send_error = Some("bots.daily.unavailable");
            }
        }
        let pending_visible = self.daily_save.pending_visible(pending, Instant::now());
        let confirmation = self.daily_save.confirmation(Instant::now());
        let label = |tag: &'static str, text: String| {
            div()
                .text_xs()
                .text_color(ui::muted())
                .whitespace_normal()
                .debug_selector(move || format!("bot-daily-{tag}"))
                .child(text)
        };
        // When it runs, in words, from the rule itself; the fixed 00:00 UTC
        // for a server without chosen times and for a rule without one.
        let when = match (&clock, rule.as_ref().and_then(Option::as_ref)) {
            (Some(_), Some(rule)) if rule.time.is_some() => Some(label(
                "when",
                language::text(cx, "bots.daily.when")
                    .replace(
                        "{days}",
                        &days_text(
                            rule.days.as_deref(),
                            language::text(cx, "bots.daily.every_day"),
                            |day| language::text(cx, DAY_NAMES[day as usize]),
                        ),
                    )
                    .replace("{time}", rule.time.as_deref().unwrap_or_default()),
            )),
            (Some(_), None) if rule.is_some() => None,
            _ => Some(label("hint", language::text(cx, "bots.daily.hint"))),
        };
        let mut section = v_flex()
            .min_w_0()
            .gap_1()
            .pt_2()
            .child(ui::section_label(language::text(cx, "bots.daily.title")))
            .children(when);
        let error = refused
            .map(|why| language::text(cx, "bots.daily.refused").replace("{}", &why))
            .or_else(|| self.send_error.map(|key| language::text(cx, key)))
            .map(|message| {
                div()
                    .text_xs()
                    .text_color(ui::warning())
                    .whitespace_normal()
                    .debug_selector(|| "bot-daily-error".into())
                    .child(message)
            });
        let Some(rule) = rule else {
            let loading =
                pending_visible.then(|| label("loading", language::text(cx, "bots.daily.loading")));
            return Some((section.children(loading).children(error), h_flex()));
        };
        self.fill_schedule(&rule, window, cx);
        let text = rule.map(|rule| rule.text);
        if self.editor.as_ref().is_none_or(|(from, _)| *from != text) {
            let editor = cx.new(|cx| {
                let field = TextareaState::new(window, cx)
                    .auto_grow(2, 5)
                    .placeholder(language::text(cx, "bots.daily.placeholder"));
                match &text {
                    Some(text) => field.default_value(text.clone()),
                    None => field,
                }
            });
            // The first editor takes the keyboard, and one refilled after a
            // change keeps it, or takes it from Turn off, which goes.
            let had = self.off_focus.is_focused(window)
                || self.editor.as_ref().is_some_and(|(_, old)| {
                    old.read(cx).focus_handle(cx).contains_focused(window, cx)
                });
            if self.editor.is_none() || had {
                editor.update(cx, |input, cx| input.focus(window, cx));
            }
            self._subscription = Some(cx.subscribe(&editor, |_, _, event: &InputEvent, cx| {
                if let InputEvent::Change = event {
                    cx.notify();
                }
            }));
            self.editor = Some((text.clone(), editor));
        }
        let editor = &self.editor.as_ref().unwrap().1;
        section = section
            .child(if text.is_some() {
                label("on", language::text(cx, "bots.daily.on"))
            } else {
                label("none", language::text(cx, "bots.daily.off"))
            })
            .child(
                div()
                    .rounded_lg()
                    .bg(ui::well())
                    .border_1()
                    .border_color(ui::input())
                    .debug_selector(|| "bot-daily-editor".into())
                    .child(Textarea::new(editor).appearance(false)),
            );
        let ring = |focus: &FocusHandle| {
            div()
                .flex_none()
                .track_focus(focus)
                .rounded_lg()
                .border_1()
                .border_color(transparent_black())
                .focus_visible(|s| s.border_color(ui::petal()))
        };
        if let (Some(clock), Some(schedule)) = (&clock, &self.schedule) {
            let caption = |key| {
                div()
                    .text_xs()
                    .text_color(ui::muted())
                    .child(language::text(cx, key))
            };
            let now = language::text(cx, "bots.daily.clock")
                .replace("{time}", &clock.time)
                .replace("{offset}", &offset_text(clock.utc_offset_minutes));
            let days = WEEK.iter().zip(&self.day_focus).map(|(&day, focus)| {
                let on = schedule.days[day as usize];
                div()
                    .id(("bot-daily-day", day as usize))
                    .role(Role::CheckBox)
                    .aria_label(language::text(cx, DAY_NAMES[day as usize]))
                    .aria_toggled(if on { Toggled::True } else { Toggled::False })
                    .flex_none()
                    .track_focus(focus)
                    .rounded_md()
                    .border_1()
                    .border_color(transparent_black())
                    .focus_visible(|s| s.border_color(ui::petal()))
                    .cursor_pointer()
                    .debug_selector(move || format!("bot-daily-day-{day}"))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_day(day, cx)))
                    .child(ui::chip(
                        language::text(cx, DAY_NAMES[day as usize]),
                        if on { ui::accent() } else { ui::muted() },
                    ))
                    .test_support()
            });
            section = section
                .child(caption("bots.daily.time"))
                .child(
                    h_flex()
                        .min_w_0()
                        .gap_2()
                        .child(
                            ui::field()
                                .flex_none()
                                .w(rems(72. / 16.))
                                .debug_selector(|| "bot-daily-time".into())
                                .child(Input::new(&schedule.time).appearance(false).small()),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .text_xs()
                                .text_color(ui::muted())
                                .whitespace_normal()
                                .debug_selector(|| "bot-daily-clock".into())
                                .child(now),
                        ),
                )
                .child(caption("bots.daily.days"))
                .child(h_flex().flex_wrap().gap_1().children(days));
        }
        section = section
            .children(
                pending_visible
                    .then(|| label("pending", language::text(cx, "bots.assignments.pending"))),
            )
            .children(error);
        let confirmed = confirmation.map(|kind| {
            let word = match kind {
                DailyConfirmation::Saved => language::text(cx, "files.viewer.saved"),
                DailyConfirmation::TurnedOff => language::text(cx, "bots.daily.off"),
            };
            div().debug_selector(|| "bot-daily-saved".into()).child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .child(Icon::new(IconName::Check).xsmall().text_color(ui::accent()))
                    .child(div().text_xs().text_color(ui::muted()).child(word)),
            )
        });
        let turn_off = text.is_some().then(|| {
            ring(&self.off_focus).child(
                ActionButton::new("bot-daily-turn-off")
                    .secondary()
                    .small()
                    .label(language::text(cx, "bots.daily.turn_off"))
                    .disabled(pending)
                    .debug_selector(|| "bot-daily-turn-off".into())
                    .on_click(cx.listener(|this, _, _, cx| this.turn_off(cx))),
            )
        });
        let empty = editor.read(cx).value().trim().is_empty();
        let unsaveable = empty || self.chosen(cx).is_err();
        let save = ring(&self.save_focus).child(
            ActionButton::new("bot-daily-save")
                .primary()
                .small()
                .label(language::text(cx, "bots.daily.save"))
                .disabled(pending || unsaveable)
                .loading(pending_visible)
                .debug_selector(|| "bot-daily-save".into())
                .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
        );
        Some((
            section,
            h_flex()
                .gap_2()
                .items_center()
                .children(confirmed)
                .children(turn_off)
                .child(save),
        ))
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{
        BotDailyActivation, CONFIRMED_FOR, DailyConfirmation, DailySave, PENDING_VISIBLE_AFTER,
        days_text, offset_text,
    };

    fn saved_rule(text: &str) -> BotDailyActivation {
        BotDailyActivation {
            work_key: "daily".into(),
            text: text.into(),
            time: Some("09:00".into()),
            days: Some(vec![1, 2, 3, 4, 5]),
        }
    }

    fn saved_sig(text: &str) -> (String, Option<String>, Option<Vec<u8>>) {
        (text.into(), Some("09:00".into()), Some(vec![1, 2, 3, 4, 5]))
    }

    #[test]
    fn days_read_as_every_day_ranges_or_names_monday_first() {
        let names = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
        let text = |days: Option<&[u8]>| {
            days_text(days, "every day".into(), |day| names[day as usize].into())
        };
        assert_eq!(text(None), "every day");
        assert_eq!(text(Some(&[0, 1, 2, 3, 4, 5, 6])), "every day");
        assert_eq!(text(Some(&[1, 2, 3, 4, 5])), "Mon–Fri");
        assert_eq!(text(Some(&[1, 3])), "Mon, Wed");
        assert_eq!(text(Some(&[1, 2, 4, 5, 6])), "Mon, Tue, Thu–Sat");
        assert_eq!(text(Some(&[0, 5, 6])), "Fri–Sun");
        assert_eq!(text(Some(&[0, 1])), "Mon, Sun");
        assert_eq!(offset_text(-300), "-05:00");
        assert_eq!(offset_text(330), "+05:30");
        assert_eq!(offset_text(0), "+00:00");
    }

    #[test]
    fn fast_save_confirms_without_showing_pending() {
        let start = Instant::now();
        let mut save = DailySave::default();
        assert!(save.begin(DailyConfirmation::Saved, Some(saved_sig("Do x")), start));
        // Answered almost immediately: the pending state never shows.
        assert!(!save.pending_visible(true, start + Duration::from_millis(10)));
        // Settling clears the flight exactly once and confirms.
        let settled = start + Duration::from_millis(20);
        let rule = Some(saved_rule("Do x"));
        assert!(save.settle(false, false, true, Some(&rule), settled));
        assert!(!save.settle(
            false,
            false,
            true,
            Some(&rule),
            settled + Duration::from_millis(1)
        ));
        assert_eq!(
            save.confirmation(settled + Duration::from_millis(10)),
            Some(DailyConfirmation::Saved)
        );
        // Expiry runs from the settlement time, not from the send.
        assert_eq!(
            save.confirmation(settled + CONFIRMED_FOR - Duration::from_millis(1)),
            Some(DailyConfirmation::Saved)
        );
        assert_eq!(save.confirmation(settled + CONFIRMED_FOR), None);
        assert!(!save.pending_visible(false, start + Duration::from_millis(40)));
    }

    #[test]
    fn slow_save_shows_pending_only_after_the_threshold() {
        let start = Instant::now();
        let mut save = DailySave::default();
        assert!(save.begin(DailyConfirmation::Saved, Some(saved_sig("Do x")), start));
        assert!(!save.pending_visible(
            true,
            start + PENDING_VISIBLE_AFTER - Duration::from_millis(1)
        ));
        assert!(save.pending_visible(true, start + PENDING_VISIBLE_AFTER));
        let rule = Some(saved_rule("Do x"));
        assert!(save.settle(
            false,
            false,
            true,
            Some(&rule),
            start + PENDING_VISIBLE_AFTER
        ));
        assert_eq!(
            save.confirmation(start + PENDING_VISIBLE_AFTER),
            Some(DailyConfirmation::Saved)
        );
    }

    #[test]
    fn failed_save_confirms_nothing_and_clears_pending() {
        let start = Instant::now();
        let mut save = DailySave::default();
        assert!(save.begin(DailyConfirmation::Saved, Some(saved_sig("Do x")), start));
        let rule = Some(saved_rule("Do x"));
        assert!(save.settle(
            false,
            true,
            false,
            Some(&rule),
            start + Duration::from_millis(10)
        ));
        assert_eq!(save.confirmation(start + Duration::from_millis(20)), None);
        assert!(!save.pending_visible(false, start + Duration::from_millis(20)));
        // The flight is cleared, so saving again is possible.
        assert!(save.begin(
            DailyConfirmation::Saved,
            Some(saved_sig("Do x")),
            start + Duration::from_millis(30)
        ));
    }

    #[test]
    fn turn_off_confirms_as_turned_off_and_a_second_save_is_not_started() {
        let start = Instant::now();
        let mut save = DailySave::default();
        assert!(save.begin(DailyConfirmation::TurnedOff, None, start));
        assert!(!save.begin(DailyConfirmation::Saved, Some(saved_sig("Do x")), start));
        assert!(save.settle(
            false,
            false,
            true,
            Some(&None),
            start + Duration::from_millis(10)
        ));
        assert_eq!(
            save.confirmation(start + Duration::from_millis(20)),
            Some(DailyConfirmation::TurnedOff)
        );
    }

    #[test]
    fn a_reconnect_read_of_the_old_rule_does_not_confirm_the_abandoned_change() {
        let start = Instant::now();
        // Save sent, connection dropped before its reply, then a read
        // after reconnect returns the unchanged old rule: no confirmation,
        // and the flight is taken so a later read cannot confirm it either.
        let mut save = DailySave::default();
        assert!(save.begin(DailyConfirmation::Saved, Some(saved_sig("new")), start));
        let old = Some(saved_rule("old"));
        assert!(save.settle(
            false,
            false,
            false,
            Some(&old),
            start + Duration::from_millis(10)
        ));
        assert_eq!(save.confirmation(start + Duration::from_millis(20)), None);
        let new = Some(saved_rule("new"));
        assert!(!save.settle(
            false,
            false,
            true,
            Some(&new),
            start + Duration::from_millis(30)
        ));
        // The same for a Turn off whose read still shows the old rule.
        let mut off = DailySave::default();
        assert!(off.begin(DailyConfirmation::TurnedOff, None, start));
        assert!(off.settle(
            false,
            false,
            false,
            Some(&old),
            start + Duration::from_millis(10)
        ));
        assert_eq!(off.confirmation(start + Duration::from_millis(20)), None);
    }

    #[test]
    fn an_unread_rule_neither_settles_nor_confirms() {
        let start = Instant::now();
        let mut save = DailySave::default();
        assert!(save.begin(DailyConfirmation::Saved, Some(saved_sig("new")), start));
        // No rule read yet (the map was cleared on disconnect): wait.
        assert!(!save.settle(false, false, false, None, start + Duration::from_millis(10)));
        assert_eq!(save.confirmation(start + Duration::from_millis(10)), None);
        // The reply that lands on the saved rule then confirms the flight.
        let new = Some(saved_rule("new"));
        assert!(save.settle(
            false,
            false,
            true,
            Some(&new),
            start + Duration::from_millis(20)
        ));
        assert_eq!(
            save.confirmation(start + Duration::from_millis(30)),
            Some(DailyConfirmation::Saved)
        );
    }

    #[test]
    fn unchanged_save_abandoned_by_a_disconnect_is_not_confirmed_by_the_replacement_read() {
        let start = Instant::now();
        // Save with unchanged values sent; the connection drops before
        // its reply (the daily map is cleared, so no change reply is
        // ever recorded); after reconnect a replacement read returns
        // the same rule. Matching values alone must not confirm.
        let mut save = DailySave::default();
        assert!(save.begin(DailyConfirmation::Saved, Some(saved_sig("Do x")), start));
        let rule = Some(saved_rule("Do x"));
        assert!(save.settle(
            false,
            false,
            false,
            Some(&rule),
            start + Duration::from_millis(10)
        ));
        assert_eq!(save.confirmation(start + Duration::from_millis(20)), None);
        // Nor can a later applied signal revive the taken flight.
        assert!(!save.settle(
            false,
            false,
            true,
            Some(&rule),
            start + Duration::from_millis(30)
        ));
        assert_eq!(save.confirmation(start + Duration::from_millis(40)), None);
        // The unchanged save WITH its own reply still confirms.
        assert!(save.begin(
            DailyConfirmation::Saved,
            Some(saved_sig("Do x")),
            start + Duration::from_millis(50)
        ));
        assert!(save.settle(
            false,
            false,
            true,
            Some(&rule),
            start + Duration::from_millis(60)
        ));
        assert_eq!(
            save.confirmation(start + Duration::from_millis(70)),
            Some(DailyConfirmation::Saved)
        );
        // Turn off parity: abandoned before its reply, a replacement
        // read of no rule confirms nothing either.
        let mut off = DailySave::default();
        assert!(off.begin(DailyConfirmation::TurnedOff, None, start));
        assert!(off.settle(
            false,
            false,
            false,
            Some(&None),
            start + Duration::from_millis(10)
        ));
        assert_eq!(off.confirmation(start + Duration::from_millis(20)), None);
    }

    #[test]
    fn a_read_still_shows_pending_and_settles_nothing() {
        let start = Instant::now();
        let mut save = DailySave::default();
        assert!(save.pending_visible(true, start));
        let rule = Some(saved_rule("Do x"));
        assert!(!save.settle(false, false, false, Some(&rule), start));
        assert_eq!(save.confirmation(start), None);
    }
}
