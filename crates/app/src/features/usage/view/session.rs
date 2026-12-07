//! Session tab: the active agent tab's own session, the figures the Stats
//! section of Gentle Shell's terminal shows (spend, turns, time, tokens,
//! cache hit rate, tool calls, what its subagents spent, one row per model).

use gentle_core::transcript::format_tokens;
use gentle_core::usage::session::{format_span, hit_percent};
use gentle_core::usage::stats::format_cost;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::features::usage::UsageView;
use crate::shared::{language, ui};

/// The widths of the model table's numeric columns: turns, tokens, cost.
const COLUMNS: [f32; 3] = [56., 64., 96.];

impl UsageView {
    pub(super) fn render_session(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(figures) = &self.figures else {
            let key = if self.session.is_some() {
                "usage.session.empty.not_reported"
            } else {
                "usage.session.empty.no_agent"
            };
            return div()
                .text_sm()
                .text_color(ui::muted())
                .child(language::text(cx, key))
                .into_any_element();
        };
        let stats = &figures.stats;
        // A subscription's cost is what its tokens would cost on the API.
        let subscription = language::text(cx, "usage.session.subscription");
        let cost = |value: f64| {
            if figures.subscription {
                format!("{} {subscription}", format_cost(value))
            } else {
                format_cost(value)
            }
        };
        let tokens = language::text(cx, "usage.session.detail.tokens");
        let cost_label = language::text(cx, "usage.session.detail.cost");

        let mut tiles = vec![
            (
                language::text(cx, "usage.session.tile.spent"),
                cost(stats.cost),
                ui::champagne(),
            ),
            (
                language::text(cx, "usage.session.tile.turns"),
                stats.turns.to_string(),
                ui::fg(),
            ),
            (
                language::text(cx, "usage.session.tile.duration"),
                format_span(stats.duration_ms),
                ui::fg(),
            ),
        ];
        if let Some(rate) = stats.cache_hit_rate {
            tiles.push((
                language::text(cx, "usage.session.tile.cache_hit"),
                format!("{}%", hit_percent(rate)),
                ui::fg(),
            ));
        }
        tiles.push((
            language::text(cx, "usage.session.tile.tool_calls"),
            stats.tool_calls.to_string(),
            ui::fg(),
        ));

        let mut details = vec![
            ("usage.stats.detail.input", stats.input),
            ("usage.stats.detail.output", stats.output),
            ("usage.stats.detail.cache_read", stats.cache_read),
            ("usage.stats.detail.cache_write", stats.cache_write),
        ]
        .into_iter()
        .map(|(key, value)| {
            Self::detail(language::text(cx, key), format_tokens(value), ui::muted())
        })
        .collect::<Vec<_>>();
        if stats.tool_errors > 0 {
            details.push(Self::detail(
                language::text(cx, "usage.session.detail.failed"),
                stats.tool_errors.to_string(),
                ui::warning(),
            ));
        }

        let agents = figures.agents.map(|agents| {
            ui::card()
                .gap_2()
                .p_3()
                .child(div().px_2().pt_1().child(ui::section_label(language::text(
                    cx,
                    "usage.session.agents",
                ))))
                .child(
                    h_flex()
                        .gap_4()
                        .flex_wrap()
                        .px_2()
                        .pb_1()
                        .child(Self::detail(
                            language::text(cx, "usage.session.detail.runs"),
                            agents.runs.to_string(),
                            ui::muted(),
                        ))
                        .child(Self::detail(
                            tokens.clone(),
                            format_tokens(agents.tokens),
                            ui::muted(),
                        ))
                        .child(Self::detail(
                            cost_label.clone(),
                            cost(agents.cost),
                            ui::muted(),
                        )),
                )
        });

        let models = (!stats.models.is_empty()).then(|| {
            let header = [
                language::text(cx, "usage.session.column.turns"),
                tokens.clone(),
                cost_label.clone(),
            ];
            ui::card()
                .gap_2()
                .p_3()
                .child(div().px_2().pt_1().child(ui::section_label(language::text(
                    cx,
                    "usage.session.models",
                ))))
                .child(
                    h_flex()
                        .px_2()
                        .pb_1p5()
                        .gap_2()
                        .border_b_1()
                        .border_color(ui::border())
                        .text_xs()
                        .text_color(ui::faint())
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(language::text(cx, "usage.session.column.model")),
                        )
                        .children(header.into_iter().zip(COLUMNS).map(|(label, width)| {
                            div()
                                .w(rems(width / 16.))
                                .flex_shrink_0()
                                .text_right()
                                .child(label)
                        })),
                )
                .child(
                    v_flex()
                        .gap_0p5()
                        .children(stats.models.iter().enumerate().map(|(i, model)| {
                            ui::appear(
                                ("usage-session-model", i),
                                Self::table_row(("usage-session-model-row", i))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_color(ui::fg())
                                            .child(model.model.clone()),
                                    )
                                    .child(Self::numeric(COLUMNS[0], model.turns.to_string()))
                                    .child(Self::numeric(COLUMNS[1], format_tokens(model.tokens)))
                                    .child(Self::numeric(COLUMNS[2], cost(model.cost))),
                            )
                        })),
                )
        });

        v_flex()
            .gap_4()
            .child(
                h_flex()
                    .gap_2()
                    .min_w_0()
                    .child(ui::section_label(language::text(
                        cx,
                        "usage.session.heading",
                    )))
                    .child(div().flex_1())
                    .when_some(figures.profile.clone(), |d, profile| {
                        d.child(
                            div()
                                .flex_shrink_0()
                                .text_xs()
                                .text_color(ui::faint())
                                .child(language::text(cx, "usage.session.profile")),
                        )
                        .child(ui::chip(profile, ui::info()).min_w_0().truncate())
                    }),
            )
            .child(
                v_flex()
                    .gap_2()
                    .child(
                        h_flex()
                            .gap_2()
                            .flex_wrap()
                            .children(tiles.into_iter().enumerate().map(
                                |(i, (label, value, color))| {
                                    Self::tile(("usage-session-tile", i), label, value, color)
                                },
                            )),
                    )
                    .child(h_flex().gap_4().flex_wrap().px_1().children(details)),
            )
            .children(agents)
            .children(models)
            .into_any_element()
    }
}
