//! The History tab: the streaks, the activity calendar, the achievements, the
//! speed numbers, the last 20 rounds as bars with the chosen one's detail, and
//! the last three rounds.

use std::rc::Rc;

use gentle_core::typer::{
    CALENDAR_CELL, CALENDAR_STEP, Lang, MONTH_NAMES, RoundResult, WEEKDAY_NAMES, When,
    calendar_cell, calendar_months, calendar_start, calendar_tint, civil_date, clock_24, weekday,
    weeks_that_fit, when,
};
use gentle_core::usage::time::{MONTH_KEYS, short_date};
use gpui_kit::component::h_flex;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::super::charts::{SelectBar, wpm_bars};
use super::super::parts::{pt, stat_cell};
use super::super::{TyperView, day_of};
use super::settings::toggle_keys;
use super::{PADDING, percent, section};
use crate::features::usage::local_offset_secs;
use crate::shared::{language, ui};

/// The weekday initials' column and the gap after it, in points.
const INSET: f32 = 24.;
const CELL: f32 = CALENDAR_CELL as f32;
const STEP: f32 = CALENDAR_STEP as f32;

impl TyperView {
    pub(super) fn render_history(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let text = |key| language::text(cx, key);
        let tab = || div().debug_selector(|| "typer-history".into());
        let muted = |size: f32| div().text_size(pt(size)).text_color(ui::muted());
        let rounds = self.session.rounds();
        let width = self.content_width(PADDING, window);
        let empty = || {
            let keys = toggle_keys(cx).join(" ");
            tab()
                .pt(pt(22.))
                .child(muted(13.).child(text("typer.history.empty").replace("{}", &keys)))
        };
        let Some(stats) = self.stats.as_mut().filter(|_| !rounds.is_empty()) else {
            return empty();
        };

        // The weeks that fit the tab as it is on screen; their days are counted again only when that changes.
        let points = width / window.rem_size() * 16.;
        let weeks = weeks_that_fit((points - INSET) as f64);
        let start = calendar_start(stats.today, weeks);
        if stats.calendar.0 != weeks {
            let counts = (start..=stats.today)
                .map(|day| stats.per_day.get(&day).copied().unwrap_or(0))
                .collect();
            stats.calendar = (weeks, counts);
            stats.hovered = None;
            stats.pinned = None;
        }
        let Some(stats) = &self.stats else {
            return empty();
        };
        let edge = ui::border();
        let rounds_text = |count: usize| {
            let unit = if count == 1 {
                "typer.history.round"
            } else {
                "typer.history.rounds"
            };
            format!("{count} {}", text(unit))
        };

        let number = |value: String, caption: String, color| stat_cell(value, caption, color, 26.);
        let whole = |value: f64| format!("{}", value.round() as i64);
        let recent = &stats.recent;
        let average = recent.iter().sum::<f64>() / recent.len().max(1) as f64;
        let records = [Lang::Es, Lang::En]
            .into_iter()
            .zip(stats.records)
            .filter_map(|(lang, record)| {
                let caption = text("typer.history.record").replace("{}", lang.label());
                Some(number(whole(record?), caption, ui::accent()))
            });
        let unit = if rounds.len() == 1 {
            "typer.history.round"
        } else {
            "typer.history.rounds"
        };

        let chart = (recent.len() > 1).then(|| {
            let selected = stats.bar.unwrap_or(recent.len() - 1);
            let view = cx.entity().downgrade();
            let select: SelectBar = Rc::new(move |bar, _, cx| {
                let _ = view.update(cx, |this, cx| {
                    if let Some(stats) = &mut this.stats {
                        stats.bar = Some(bar);
                        cx.notify();
                    }
                });
            });
            let round = rounds[rounds.len() - recent.len() + selected];
            div()
                .flex()
                .flex_col()
                .child(
                    wpm_bars(recent, 90., Some(selected), Some(select))
                        .justify_center()
                        .mt(pt(20.))
                        .border_b_1()
                        .border_color(edge),
                )
                .child(round_detail(
                    round,
                    selected == recent.len() - 1,
                    average,
                    stats.today,
                    &text,
                ))
        });
        let last = rounds.iter().rev().take(3).map(|round| {
            let figure = |text: String, width: f32| {
                div()
                    .flex_none()
                    .w(pt(width))
                    .flex()
                    .justify_end()
                    .font_family(ui::mono())
                    .text_size(ui::code_rems(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(text)
            };
            h_flex()
                .py(pt(7.))
                .border_b_1()
                .border_color(edge)
                .text_size(pt(13.))
                .child(
                    div()
                        .flex_none()
                        .w(pt(120.))
                        .text_color(ui::muted())
                        .child(when_text(round.date, stats.today, &text)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(round.lang.label()),
                )
                .child(figure(
                    format!("{} {}", whole(round.wpm), text("typer.wpm")),
                    80.,
                ))
                .child(figure(percent(round.accuracy), 60.))
        });

        tab()
            .flex()
            .flex_col()
            .child(
                h_flex()
                    .gap(pt(34.))
                    .pt(pt(22.))
                    .child(number(
                        stats.streak.to_string(),
                        text("typer.history.streak"),
                        ui::fg(),
                    ))
                    .child(number(
                        stats.best_streak.to_string(),
                        text("typer.history.best_streak"),
                        ui::fg(),
                    )),
            )
            .child(self.calendar(weeks, start, &rounds_text, cx).mt(pt(14.)))
            .child(section(&text("typer.history.achievements")))
            .child(
                // Two per row: the names and their dates or rules fit the width.
                div()
                    .grid()
                    .grid_cols(2)
                    .gap_x(pt(24.))
                    .gap_y(pt(12.))
                    .pb(pt(4.))
                    .children(stats.achievements.iter().map(|(achievement, earned)| {
                        let detail = match earned {
                            Some(date) => full_date(day_of(*date), &text),
                            None => text(achievement.rule),
                        };
                        div()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .gap(pt(2.))
                            .child(
                                div()
                                    .text_size(pt(13.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .when(earned.is_none(), |name| name.text_color(ui::muted()))
                                    .child(text(achievement.name)),
                            )
                            .child(muted(12.).child(detail))
                    })),
            )
            .child(section(&text("typer.history.speed")))
            .child(
                h_flex()
                    .flex_wrap()
                    .items_start()
                    .gap_x(pt(34.))
                    .gap_y(pt(12.))
                    .child(number(
                        whole(average),
                        text("typer.history.average").replace("{}", &recent.len().to_string()),
                        ui::accent(),
                    ))
                    .children(records)
                    .child(number(
                        percent(stats.mean_accuracy),
                        text("typer.history.mean_accuracy"),
                        ui::accent(),
                    ))
                    .child(number(rounds.len().to_string(), text(unit), ui::accent())),
            )
            .children(chart)
            .child(div().flex().flex_col().pt(pt(14.)).children(last))
    }

    /// One column per week, the oldest on the left and the current one cut at today; each day tinted by its
    /// rounds. A day under the mouse, or the clicked one, says its date and its rounds.
    fn calendar(
        &self,
        weeks: usize,
        start: i64,
        rounds_text: &dyn Fn(usize) -> String,
        cx: &Context<Self>,
    ) -> Div {
        let text = |key| language::text(cx, key);
        let Some(stats) = &self.stats else {
            return div();
        };
        let counts: Rc<[usize]> = stats.calendar.1.as_slice().into();
        let (hovered, pinned) = (stats.hovered, stats.pinned);
        let muted = |size: f32| div().text_size(pt(size)).text_color(ui::muted());
        let swatch = |rounds: usize| {
            div()
                .flex_none()
                .size(pt(12.))
                .rounded(px(3.))
                .bg(day_fill(rounds))
        };

        let months = calendar_months(start, stats.today)
            .into_iter()
            .map(|(column, month)| {
                div()
                    .absolute()
                    .top_0()
                    .left(pt(column as f32 * STEP))
                    .whitespace_nowrap()
                    .child(text(MONTH_KEYS[month as usize - 1]))
            });
        // Monday, Wednesday and Friday: a name every other row.
        let initials = text("typer.history.weekday_initials");
        let mut initials = initials.split_whitespace();
        let weekdays = (0..7).map(|row| {
            let initial = (row % 2 == 0 && row < 6).then(|| initials.next()).flatten();
            div()
                .size(pt(CELL))
                .children(initial.map(|initial| initial.to_string()))
        });

        let view = cx.entity().downgrade();
        let cells = canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |bounds, hitbox, window, _| {
                let rem = window.rem_size();
                let (cell, step) = (pt(CELL).to_pixels(rem), pt(STEP).to_pixels(rem));
                let rect = |index: usize| {
                    let origin = point(step * (index / 7) as f32, step * (index % 7) as f32);
                    Bounds::new(bounds.origin + origin, size(cell, cell))
                };
                for (index, rounds) in counts.iter().enumerate() {
                    window.paint_quad(fill(rect(index), day_fill(*rounds)).corner_radii(px(3.)));
                }
                // Today in the text color, the clicked day in the accent.
                let today = counts.len().checked_sub(1).map(|index| (index, ui::fg()));
                let pinned = pinned.map(|index| (index, ui::accent()));
                for (index, color) in today.into_iter().chain(pinned) {
                    window.paint_quad(
                        fill(rect(index).dilate(px(1.75)), transparent_black())
                            .corner_radii(px(4.5))
                            .border_widths(px(1.5))
                            .border_color(color),
                    );
                }
                window.set_cursor_style(CursorStyle::PointingHand, &hitbox);
                let count = counts.len();
                let day_at = move |position: Point<Pixels>| {
                    let at = position - bounds.origin;
                    calendar_cell((at.x / step) as f64, (at.y / step) as f64, weeks, count)
                };
                window.on_mouse_event({
                    let (hitbox, view) = (hitbox.clone(), view.clone());
                    move |event: &MouseMoveEvent, phase, window, cx| {
                        if phase != DispatchPhase::Bubble {
                            return;
                        }
                        let day = day_at(event.position).filter(|_| hitbox.is_hovered(window));
                        if day != hovered {
                            let _ = view.update(cx, |this, cx| {
                                if let Some(stats) = &mut this.stats {
                                    stats.hovered = day;
                                    cx.notify();
                                }
                            });
                        }
                    }
                });
                window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                    let day = day_at(event.position).filter(|_| {
                        phase == DispatchPhase::Bubble
                            && event.button == MouseButton::Left
                            && hitbox.is_hovered(window)
                    });
                    let Some(day) = day else {
                        return;
                    };
                    let _ = view.update(cx, |this, cx| {
                        if let Some(stats) = &mut this.stats {
                            stats.pinned = (stats.pinned != Some(day)).then_some(day);
                            cx.notify();
                        }
                    });
                });
            },
        )
        .flex_none()
        .w(pt(weeks as f32 * STEP - (STEP - CELL)))
        .h(pt(7. * STEP - (STEP - CELL)));

        let shown = pinned
            .or(hovered)
            .filter(|day| *day < stats.calendar.1.len());
        let day_label = shown.map(|index| {
            let day = start + index as i64;
            let (_, month, date) = civil_date(day);
            let label = text("typer.history.day")
                .replace("{weekday}", &text(WEEKDAY_NAMES[weekday(day)]))
                .replace("{day}", &date.to_string())
                .replace("{month}", &text(MONTH_NAMES[month as usize - 1]))
                .replace("{rounds}", &rounds_text(stats.calendar.1[index]));
            // Left half: the label starts at the cell; right half: it ends there, so it never leaves the card.
            let left = index / 7 < weeks / 2;
            let x = INSET + (index / 7) as f32 * STEP + if left { 0. } else { CELL };
            let y = 16. + (index % 7) as f32 * STEP - 4.;
            div().absolute().left(pt(x)).top(pt(y)).child(
                div()
                    .debug_selector(|| "typer-day-label".into())
                    .absolute()
                    .bottom_0()
                    .map(|label| {
                        if left {
                            label.left_0()
                        } else {
                            label.right_0()
                        }
                    })
                    .px(pt(8.))
                    .py(pt(4.))
                    .rounded(pt(6.))
                    .bg(ui::fg())
                    .text_color(ui::popover_bg())
                    .text_size(pt(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .whitespace_nowrap()
                    .child(label),
            )
        });

        div()
            .relative()
            .flex()
            .flex_col()
            .child(
                muted(11.)
                    .relative()
                    .h(pt(16.))
                    .ml(pt(INSET))
                    .children(months),
            )
            .child(
                h_flex()
                    .items_start()
                    .gap(pt(INSET - CELL))
                    .child(
                        muted(10.)
                            .flex()
                            .flex_col()
                            .flex_none()
                            .gap(pt(STEP - CELL))
                            .children(weekdays),
                    )
                    .child(
                        div()
                            .debug_selector(|| "typer-calendar".into())
                            .flex_none()
                            .child(cells),
                    ),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .gap(pt(6.))
                    .pt(pt(10.))
                    .pl(pt(INSET))
                    .children([(0, "0"), (1, "1–2"), (3, "3–5")].into_iter().flat_map(
                        |(rounds, range)| [swatch(rounds), muted(11.).pr(pt(8.)).child(range)],
                    ))
                    .child(swatch(6))
                    .child(muted(11.).child(text("typer.history.legend_most"))),
            )
            .children(day_label)
    }
}

/// A calendar day's color by its rounds.
fn day_fill(rounds: usize) -> Hsla {
    if rounds == 0 {
        ui::border()
    } else {
        ui::danger().opacity(calendar_tint(rounds))
    }
}

/// "3 Oct 2026", as the interface language orders it.
fn full_date(day: i64, text: &dyn Fn(&'static str) -> String) -> String {
    let (year, ..) = civil_date(day);
    format!(
        "{}{}{year}",
        short_date(day, text),
        text("date.full.before_year")
    )
}

/// "Today, 22:41", "Yesterday, 19:05" or "3 Oct, 18:20", in the user's time zone.
fn when_text(date: i64, today: i64, text: &dyn Fn(&'static str) -> String) -> String {
    let time = clock_24(date, local_offset_secs());
    let day = day_of(date);
    match when(day, today) {
        When::Today => text("typer.history.today").replace("{}", &time),
        When::Yesterday => text("typer.history.yesterday").replace("{}", &time),
        When::Date => format!("{}, {time}", short_date(day, text)),
    }
}

/// The numbers of the round whose bar is selected.
fn round_detail(
    round: RoundResult,
    latest: bool,
    average: f64,
    today: i64,
    text: &dyn Fn(&'static str) -> String,
) -> Div {
    let delta = (round.wpm - average).round() as i64;
    let sign = if delta >= 0 { "+" } else { "−" };
    let number = |value: String, caption| stat_cell(value, text(caption), ui::accent(), 26.);
    let muted = || div().text_size(pt(12.)).text_color(ui::muted());
    div()
        .debug_selector(|| "typer-round-detail".into())
        .flex()
        .flex_col()
        .gap(pt(10.))
        .mt(pt(14.))
        .p(pt(14.))
        .rounded(pt(10.))
        .border_1()
        .border_color(ui::border())
        .child(
            h_flex()
                .flex_wrap()
                .gap_x(pt(8.))
                .child(
                    div()
                        .text_size(pt(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(format!(
                            "{} · {}",
                            when_text(round.date, today, text),
                            round.lang.label()
                        )),
                )
                .when(latest, |row| {
                    row.child(muted().child(text("typer.history.latest")))
                })
                .child(div().flex_1())
                .child(muted().child(text("typer.history.bar_hint"))),
        )
        .child(
            h_flex()
                .flex_wrap()
                .items_start()
                .gap_x(pt(34.))
                .gap_y(pt(12.))
                .child(number(format!("{}", round.wpm.round() as i64), "typer.wpm"))
                .child(number(percent(round.accuracy), "typer.accuracy"))
                .child(number(
                    format!("{}s", round.seconds.round() as i64),
                    "typer.results.time",
                ))
                .child(number(
                    format!("{sign}{}", delta.abs()),
                    "typer.history.over_average",
                )),
        )
}
