//! The results of a finished round: the WPM that counts up, the record and
//! achievement tags, the score grid, the history and this round's curve, a
//! tip or progress line, the save note, and the streak and daily goal.

use std::time::Duration;

use gentle_core::typer::{DAILY_GOAL, RoundResult};
use gpui_kit::component::h_flex;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::charts::{paint_burst, round_curve, wpm_bars};
use super::parts::{label, pt, stat_cell};
use super::{TyperView, day_of, now};
use crate::shared::{language, ui};

/// The card's padding, in points.
const PADDING: f32 = 30.;
/// Narrower than this (points), the score grid goes under the WPM and the charts stack.
const NARROW: f32 = 460.;
/// The WPM counts up for this long.
const COUNT_UP: Duration = Duration::from_millis(600);
/// The record's burst, the longest of the one-shot animations.
const BURST: Duration = Duration::from_millis(1200);

impl TyperView {
    pub(super) fn render_results(
        &mut self,
        result: RoundResult,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let session = &self.session;
        let text = |key| language::text(cx, key);
        // The panel edge can be switched off; these lines are part of the layout.
        let edge = ui::border();
        let narrow = self.content_width(PADDING, window) < pt(NARROW).to_pixels(window.rem_size());
        // The one-shot animations play once, when the results appear: reduced motion, and any later draw (the
        // panel shown again), show everything at its end.
        let playing = !cx.reduce_motion() && self.finished.is_some_and(|at| at.elapsed() < BURST);
        let round = self.round_number as u64;
        let record = session.is_record();

        let wpm = div()
            .text_size(pt(104.))
            .line_height(relative(1.))
            .font_weight(FontWeight::EXTRA_BOLD)
            .text_color(ui::fg());
        let shown = |wpm: f64| format!("{}", wpm.round() as i64);
        let wpm = if playing {
            wpm.with_animation(
                ElementId::NamedInteger("typer-count".into(), round),
                Animation::new(COUNT_UP).with_easing(ease_out_quint()),
                move |wpm, t| wpm.child(shown(result.wpm * t as f64)),
            )
            .into_any_element()
        } else {
            wpm.child(shown(result.wpm)).into_any_element()
        };
        let burst = (playing && record).then(|| {
            div()
                .absolute()
                .left(relative(0.5))
                .top(relative(0.5))
                .w(px(320.))
                .h(px(220.))
                .ml(px(-160.))
                .mt(px(-110.))
                .with_animation(
                    ElementId::NamedInteger("typer-burst".into(), round),
                    Animation::new(BURST).with_easing(ease_out_quint()),
                    |burst, t| {
                        burst.child(
                            canvas(
                                |_, _, _| {},
                                move |bounds, _, window, _| paint_burst(bounds, t, window),
                            )
                            .size_full(),
                        )
                    },
                )
        });
        let tag = |text: String| {
            div()
                .px(pt(6.))
                .py(pt(2.))
                .rounded(px(3.))
                .border_1()
                .border_color(ui::warning().opacity(0.7))
                .font_family(ui::mono())
                .text_size(ui::code_rems(11.))
                .font_weight(FontWeight::BOLD)
                .text_color(ui::warning())
                .child(text)
        };
        let record_tag = record.then(|| {
            let record_tag = tag(text("typer.results.record")).flex_none();
            if playing {
                // GPUI has no scale: the tag fades and rises in after the count, where the reference pops it.
                ui::appear_after(
                    ElementId::NamedInteger("typer-record".into(), round),
                    Duration::from_millis(400),
                    6.,
                    record_tag,
                )
                .into_any_element()
            } else {
                record_tag.into_any_element()
            }
        });
        let delta = session.average_before().map(|average| {
            let delta = (result.wpm - average).round() as i64;
            let sign = if delta >= 0 { "+" } else { "−" };
            text("typer.results.over_average").replace("{}", &format!("{sign}{}", delta.abs()))
        });
        let achievements = session
            .new_achievements()
            .iter()
            .map(|achievement| text(achievement.name))
            .collect::<Vec<_>>()
            .join(", ");

        let score = div()
            .flex()
            .flex_col()
            .items_start()
            .flex_1()
            .min_w_0()
            .gap(pt(6.))
            .child(label(&text("typer.results.wpm")))
            .child(div().relative().children(burst).child(wpm))
            .child(
                h_flex()
                    .flex_wrap()
                    .gap(pt(8.))
                    .children(record_tag)
                    .children(delta.map(|delta| {
                        div()
                            .text_size(pt(13.))
                            .text_color(ui::muted())
                            .child(delta)
                    })),
            )
            .when(!achievements.is_empty(), |score| {
                score.child(tag(
                    text("typer.results.achievement").replace("{}", &achievements)
                ))
            });
        let cell = |value: String, caption, color| stat_cell(value, text(caption), color, 30.);
        let column = || div().flex().flex_col().flex_none().gap(pt(22.));
        let grid = h_flex()
            .items_start()
            .flex_1()
            .gap(pt(40.))
            .when(!narrow, |grid| grid.pl(pt(36.)))
            .child(
                column()
                    .child(cell(
                        format!("{}%", (result.accuracy * 100.).round() as i64),
                        "typer.accuracy",
                        ui::accent(),
                    ))
                    .child(cell(
                        session.round().correct().to_string(),
                        "typer.results.correct",
                        ui::accent(),
                    )),
            )
            .child(
                column()
                    .child(cell(
                        format!("{}s", result.seconds.round() as i64),
                        "typer.results.time",
                        ui::accent(),
                    ))
                    .child(cell(
                        session.round().errors().to_string(),
                        "typer.results.errors",
                        ui::danger(),
                    )),
            );

        // History and this round's curve share one row; either takes it alone when the other has nothing to show.
        let recent = session.recent_wpms();
        let history = &recent[recent.len().saturating_sub(15)..];
        let speeds = session.round().speeds();
        let (bars, curve) = (history.len() > 1, speeds.len() > 1);
        let charts = (bars || curve).then(|| {
            div()
                .flex()
                .when(narrow, |charts| charts.flex_col())
                .gap(pt(28.))
                .pt(pt(14.))
                .border_t_1()
                .border_color(edge)
                .when(bars, |charts| {
                    let count = if curve && !narrow {
                        "typer.results.rounds"
                    } else {
                        "typer.results.last_rounds"
                    };
                    charts.child(
                        chart(
                            label(&text("typer.results.history")),
                            div()
                                .text_color(ui::muted())
                                .child(text(count).replace("{}", &history.len().to_string())),
                        )
                        .child(wpm_bars(history, 48., None, None)),
                    )
                })
                .when(curve, |charts| {
                    let consistency = session.round().consistency().map(|consistency| {
                        h_flex()
                            .gap(pt(4.))
                            .text_color(ui::muted())
                            .child(text("typer.results.consistency"))
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(ui::fg())
                                    .child(format!("{}%", (consistency * 100.).round() as i64)),
                            )
                    });
                    charts.child(
                        chart(
                            label(&text("typer.results.this_round")),
                            div().children(consistency),
                        )
                        .child(round_curve(
                            speeds,
                            result.seconds,
                            text("typer.results.dip"),
                            text("typer.results.seconds"),
                        )),
                    )
                })
        });

        let tip = session
            .progress()
            .map(|progress| ("typer.results.progress", progress.render(&text)))
            .or_else(|| {
                let tip = session.stats().tips().into_iter().next()?;
                Some(("typer.results.tip", tip.render(&text)))
            });
        let note = session.note().map(|note| note.render(&text));

        let today = session.rounds_today(&day_of, now() as i64);
        let streak = session.streak(&day_of, now() as i64);
        let strong = || {
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(ui::accent())
        };
        let goal = if today >= DAILY_GOAL {
            strong().child(format!("✓ {}", text("typer.results.goal_met")))
        } else {
            h_flex()
                .gap(pt(6.))
                .text_color(ui::muted())
                .child(
                    text("typer.results.today")
                        .replacen("{}", &today.to_string(), 1)
                        .replacen("{}", &DAILY_GOAL.to_string(), 1),
                )
                .child(h_flex().gap(pt(4.)).children((0..DAILY_GOAL).map(|done| {
                    div()
                        .size(pt(7.))
                        .rounded_full()
                        .border_1()
                        .border_color(ui::accent())
                        .when(done < today, |dot| dot.bg(ui::accent()))
                })))
        };

        div()
            .debug_selector(|| "typer-results".into())
            .flex()
            .flex_col()
            .gap(pt(18.))
            .p(pt(PADDING))
            .child(
                div()
                    .flex()
                    .map(|top| {
                        if narrow {
                            top.flex_col().gap(pt(18.))
                        } else {
                            top.items_center()
                        }
                    })
                    .child(score)
                    .when(!narrow, |top| {
                        top.child(
                            div()
                                .flex_none()
                                .self_stretch()
                                .w(px(1.))
                                .my(pt(6.))
                                .bg(edge),
                        )
                    })
                    .child(grid),
            )
            .children(charts)
            .children(tip.map(|(heading, tip)| {
                div()
                    .flex()
                    .flex_col()
                    .gap(pt(6.))
                    .child(label(&text(heading)))
                    .child(div().text_size(pt(13.)).child(tip))
            }))
            .children(note.map(|note| {
                div()
                    .text_size(pt(12.))
                    .text_color(ui::danger())
                    .child(note)
            }))
            .child(
                h_flex()
                    .flex_wrap()
                    .justify_between()
                    .gap(pt(10.))
                    .child(
                        h_flex()
                            .gap(pt(12.))
                            .text_size(pt(13.))
                            .when(streak >= 2, |row| {
                                row.child(strong().child(
                                    text("typer.results.streak").replace("{}", &streak.to_string()),
                                ))
                                .child(div().text_color(ui::muted()).child("·"))
                            })
                            .child(goal),
                    )
                    .child(self.round_actions(cx)),
            )
    }
}

/// A chart's column: its heading and a note at the ends of one line, the drawing under it.
fn chart(heading: Div, note: Div) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .gap(pt(10.))
        .child(
            h_flex()
                .justify_between()
                .gap(pt(8.))
                .child(heading)
                .child(note.flex_none().text_size(pt(12.))),
        )
}
