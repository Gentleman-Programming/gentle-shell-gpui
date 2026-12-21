//! The right-dock GitHub panel: one calm scroll with issues, pull requests
//! and CI runs, plus open/closed filtering, item details and the loading,
//! empty, per-repository error and retry states.

use gentle_core::git::github::{
    Comment, Issue, IssueDetail, PullRequest, PullRequestDetail, RunDetail, RunFilter, RunJob,
    RunStep, WorkflowRun,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{DetailBody, DetailState, Filter, GithubEvent, GithubView, Item};
use crate::shared::button::ActionButton;
use crate::shared::language;
use crate::shared::ui::{self, ScrollArea as _};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StatusTone {
    Good,
    Bad,
    Waiting,
    Quiet,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ItemState {
    Open,
    Closed,
    Merged,
    Other,
}

fn run_filter_index(filter: RunFilter) -> usize {
    RunFilter::ALL
        .iter()
        .position(|candidate| *candidate == filter)
        .unwrap_or(0)
}

fn run_filter_from_index(index: usize) -> RunFilter {
    RunFilter::ALL.get(index).copied().unwrap_or(RunFilter::Run)
}

fn tone_color(tone: StatusTone) -> Hsla {
    match tone {
        StatusTone::Good => ui::success(),
        StatusTone::Bad => ui::danger(),
        StatusTone::Waiting => ui::info(),
        StatusTone::Quiet => ui::muted(),
    }
}

fn item_state(state: &str) -> ItemState {
    match state.trim().to_ascii_lowercase().as_str() {
        "open" => ItemState::Open,
        "closed" => ItemState::Closed,
        "merged" => ItemState::Merged,
        _ => ItemState::Other,
    }
}

fn state_color(state: &str) -> Hsla {
    match item_state(state) {
        ItemState::Open => ui::success(),
        ItemState::Closed => ui::muted(),
        ItemState::Merged => ui::purple(),
        ItemState::Other => ui::info(),
    }
}

fn state_label(cx: &App, state: &str) -> String {
    match item_state(state) {
        ItemState::Open => language::text(cx, "github.state.open"),
        ItemState::Closed => language::text(cx, "github.state.closed"),
        ItemState::Merged => language::text(cx, "github.state.merged"),
        ItemState::Other => state.trim().to_string(),
    }
}

/// `conclusion` decides a finished run; `status` describes one still going.
fn status_label(run: &WorkflowRun) -> String {
    let conclusion = run.conclusion.trim();
    if !conclusion.is_empty() {
        conclusion.to_string()
    } else {
        run.status.trim().to_string()
    }
}

fn status_tone(status: &str, conclusion: &str) -> StatusTone {
    let conclusion = conclusion.trim();
    let value = if conclusion.is_empty() {
        status.trim()
    } else {
        conclusion
    }
    .to_ascii_lowercase();
    match value.as_str() {
        "success" => StatusTone::Good,
        "failure" | "cancelled" | "timed_out" | "startup_failure" | "action_required" => {
            StatusTone::Bad
        }
        "in_progress" | "queued" | "pending" | "requested" | "waiting" => StatusTone::Waiting,
        _ => StatusTone::Quiet,
    }
}

/// At most `max` characters, with an ellipsis when cut.
fn clip(text: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    if text.chars().count() <= max {
        return text.to_string();
    }
    let cut: String = text.chars().take(max.saturating_sub(1)).collect();
    format!("{cut}…")
}

/// An ISO timestamp shortened for a row: `2024-05-01 10:00`.
fn short_updated_at(value: &str) -> String {
    let value = value.trim();
    if value.is_empty() {
        return String::new();
    }
    value.get(..16).unwrap_or(value).replace('T', " ")
}

fn author_text(author: &str) -> String {
    let author = author.trim();
    if author.is_empty() {
        String::new()
    } else {
        format!("@{author}")
    }
}

fn branch_text(head: &str, base: &str) -> String {
    let (head, base) = (head.trim(), base.trim());
    match (head.is_empty(), base.is_empty()) {
        (false, false) => format!("{head} → {base}"),
        (false, true) => head.to_string(),
        (true, false) => base.to_string(),
        (true, true) => String::new(),
    }
}

fn check_text(cx: &App, key: &'static str, count: u32) -> String {
    language::text(cx, key).replace("{}", &count.to_string())
}

fn truncated_text(id: impl Into<ElementId>, text: String) -> Stateful<Div> {
    let tip = text.clone();
    div()
        .id(id)
        .min_w_0()
        .truncate()
        .child(text)
        .tooltip(move |window, cx| ui::tooltip(tip.clone()).build(window, cx))
}

fn state_chip(cx: &App, state: &str) -> Div {
    ui::chip(state_label(cx, state), state_color(state)).flex_none()
}

fn check_chips(cx: &App, checks: &gentle_core::git::github::ChecksSummary) -> Vec<Div> {
    vec![
        ui::chip(
            check_text(cx, "github.checks.passing", checks.passing),
            ui::success(),
        ),
        ui::chip(
            check_text(cx, "github.checks.failing", checks.failing),
            ui::danger(),
        ),
        ui::chip(
            check_text(cx, "github.checks.pending", checks.pending),
            ui::warning(),
        ),
    ]
}

fn run_state_chips(status: &str, conclusion: &str) -> Vec<Div> {
    let mut chips = Vec::new();
    let status = status.trim();
    if !status.is_empty() {
        chips.push(ui::chip(status.to_string(), tone_color(status_tone(status, ""))).flex_none());
    }
    let conclusion = conclusion.trim();
    if !conclusion.is_empty() {
        chips.push(
            ui::chip(
                conclusion.to_string(),
                tone_color(status_tone("", conclusion)),
            )
            .flex_none(),
        );
    }
    chips
}

impl GithubView {
    fn render_sections(&self, cx: &mut Context<Self>) -> AnyElement {
        let issues = self
            .issues
            .iter()
            .map(|issue| self.issue_row(issue, cx))
            .collect::<Vec<AnyElement>>();
        let pull_requests = self
            .pull_requests
            .iter()
            .map(|pull| self.pull_request_row(pull, cx))
            .collect::<Vec<AnyElement>>();
        let runs = self
            .runs
            .iter()
            .enumerate()
            .filter(|(_, run)| self.run_filter.matches(run))
            .map(|(index, run)| self.run_row(index, run, cx))
            .collect::<Vec<AnyElement>>();
        let (issues_empty, pulls_empty) = match self.filter {
            Filter::Open => (
                language::text(cx, "github.empty.issues"),
                language::text(cx, "github.empty.pull_requests"),
            ),
            Filter::Closed => (
                language::text(cx, "github.empty.closed_issues"),
                language::text(cx, "github.empty.closed_pull_requests"),
            ),
        };
        v_flex()
            .id("github-body")
            .debug_selector(|| "github-body".into())
            .size_full()
            .min_h_0()
            .scroll_y()
            .p_2()
            .pt_0()
            .gap_4()
            .child(section(
                language::text(cx, "github.section.issues"),
                issues_empty,
                issues,
            ))
            .child(section(
                language::text(cx, "github.section.pull_requests"),
                pulls_empty,
                pull_requests,
            ))
            .child(self.ci_section(cx, runs))
            .into_any_element()
    }

    fn ci_section(&self, cx: &mut Context<Self>, rows: Vec<AnyElement>) -> AnyElement {
        let labels = RunFilter::ALL.map(|filter| match filter {
            RunFilter::Run => language::text(cx, "github.ci.filter.run"),
            RunFilter::Success => language::text(cx, "github.ci.filter.success"),
            RunFilter::Failed => language::text(cx, "github.ci.filter.failed"),
        });
        let empty = match self.run_filter {
            RunFilter::Run => language::text(cx, "github.empty.runs.run"),
            RunFilter::Success => language::text(cx, "github.empty.runs.success"),
            RunFilter::Failed => language::text(cx, "github.empty.runs.failed"),
        };
        v_flex()
            .min_w_0()
            .gap_1p5()
            .child(
                h_flex()
                    .flex_wrap()
                    .min_w_0()
                    .items_center()
                    .gap_2()
                    .child(ui::section_label(language::text(cx, "github.section.ci")))
                    .child(
                        ui::segmented(
                            "github-ci-filter",
                            language::text(cx, "github.ci.filter.label"),
                            &labels,
                            Some(run_filter_index(self.run_filter)),
                            cx.listener(|this, index: &usize, _, cx| {
                                this.set_run_filter(run_filter_from_index(*index), cx)
                            }),
                        )
                        .debug_selector(|| "github-ci-filter".into()),
                    ),
            )
            .when(rows.is_empty(), |d| d.child(empty_box(empty)))
            .children(rows)
            .into_any_element()
    }

    fn render_filter(&self, cx: &mut Context<Self>) -> Div {
        let labels = Filter::ALL.map(|filter| match filter {
            Filter::Open => language::text(cx, "github.filter.open"),
            Filter::Closed => language::text(cx, "github.filter.closed"),
        });
        h_flex()
            .flex_none()
            .min_w_0()
            .px_2()
            .pt_2()
            .pb_2()
            .gap_2()
            .items_center()
            .child(
                ui::segmented(
                    "github-filter",
                    language::text(cx, "github.filter.label"),
                    &labels,
                    Some(self.filter.index()),
                    cx.listener(|this, index: &usize, _, cx| {
                        this.set_filter(Filter::from_index(*index), cx)
                    }),
                )
                .debug_selector(|| "github-filter".into()),
            )
            .when(self.loading && self.detail.is_none(), |d| {
                d.child(
                    div()
                        .flex_none()
                        .child(Spinner::new().xsmall().color(ui::muted())),
                )
            })
    }

    fn render_list(&self, cx: &mut Context<Self>) -> AnyElement {
        v_flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .child(self.render_filter(cx))
            .child(self.render_sections(cx))
            .into_any_element()
    }

    fn issue_row(&self, issue: &Issue, cx: &mut Context<Self>) -> AnyElement {
        let author = author_text(&issue.author);
        let updated = short_updated_at(&issue.updated_at);
        let state = state_label(cx, &issue.state);
        let state_color = state_color(&issue.state);
        let has_state = !issue.state.trim().is_empty();
        let selected = self.selected == Some(Item::Issue(issue.number));
        let number = issue.number;
        v_flex()
            .id(("github-issue", number))
            .min_w_0()
            .px_2()
            .py_1p5()
            .gap_1()
            .rounded_lg()
            .bg(ui::surface())
            .when(selected, |d| d.bg(ui::raised()))
            .when(!selected, |d| d.hover(|d| d.bg(ui::surface_hover())))
            .cursor_pointer()
            .role(Role::ListBoxOption)
            .aria_label(issue.title.clone())
            .aria_selected(selected)
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                this.focus.focus(window, cx);
                this.selected = Some(Item::Issue(number));
                if event.click_count() > 1 {
                    this.open_detail(Item::Issue(number), cx);
                }
                cx.notify();
            }))
            .child(
                h_flex()
                    .min_w_0()
                    .gap_1p5()
                    .items_baseline()
                    .child(number_chip(issue.number))
                    .child(
                        truncated_text(("github-issue-title", issue.number), issue.title.clone())
                            .flex_1()
                            .text_sm()
                            .text_color(ui::fg()),
                    )
                    .when(has_state, |d| {
                        d.child(ui::chip(state.clone(), state_color).flex_none())
                    }),
            )
            .when(!issue.labels.is_empty(), |d| {
                d.child(
                    h_flex()
                        .flex_wrap()
                        .min_w_0()
                        .gap_1()
                        .children(issue.labels.iter().map(|label| {
                            div()
                                .min_w_0()
                                .max_w_full()
                                .overflow_hidden()
                                .child(ui::chip(clip(label, 24), ui::info()))
                        })),
                )
            })
            .when(!author.is_empty() || !updated.is_empty(), |d| {
                d.child(
                    h_flex()
                        .min_w_0()
                        .gap_2()
                        .text_xs()
                        .when(!author.is_empty(), |d| {
                            d.child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(ui::muted())
                                    .child(author),
                            )
                        })
                        .when(!updated.is_empty(), |d| {
                            d.child(
                                div()
                                    .flex_none()
                                    .font_family(ui::mono())
                                    .text_size(ui::code_rems(11.))
                                    .text_color(ui::faint())
                                    .child(updated),
                            )
                        }),
                )
            })
            .test_support()
            .into_any_element()
    }

    fn pull_request_row(&self, pull: &PullRequest, cx: &mut Context<Self>) -> AnyElement {
        let author = author_text(&pull.author);
        let review = pull.review_decision.trim().to_string();
        let updated = short_updated_at(&pull.updated_at);
        let checks = pull.checks.passing + pull.checks.failing + pull.checks.pending;
        let state = state_label(cx, &pull.state);
        let state_color = state_color(&pull.state);
        let has_state = !pull.state.trim().is_empty();
        let selected = self.selected == Some(Item::PullRequest(pull.number));
        let number = pull.number;
        v_flex()
            .id(("github-pull", number))
            .min_w_0()
            .px_2()
            .py_1p5()
            .gap_1()
            .rounded_lg()
            .bg(ui::surface())
            .when(selected, |d| d.bg(ui::raised()))
            .when(!selected, |d| d.hover(|d| d.bg(ui::surface_hover())))
            .cursor_pointer()
            .role(Role::ListBoxOption)
            .aria_label(pull.title.clone())
            .aria_selected(selected)
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                this.focus.focus(window, cx);
                this.selected = Some(Item::PullRequest(number));
                if event.click_count() > 1 {
                    this.open_detail(Item::PullRequest(number), cx);
                }
                cx.notify();
            }))
            .child(
                h_flex()
                    .min_w_0()
                    .gap_1p5()
                    .items_baseline()
                    .child(number_chip(pull.number))
                    .child(
                        truncated_text(("github-pr-title", pull.number), pull.title.clone())
                            .flex_1()
                            .text_sm()
                            .text_color(ui::fg()),
                    )
                    .when(has_state, |d| {
                        d.child(ui::chip(state.clone(), state_color).flex_none())
                    })
                    .when(pull.draft, |d| {
                        d.child(
                            ui::chip(language::text(cx, "github.pr.draft"), ui::warning())
                                .flex_none(),
                        )
                    }),
            )
            .when(!pull.branch.is_empty(), |d| {
                d.child(
                    h_flex()
                        .min_w_0()
                        .items_center()
                        .gap_1()
                        .child(
                            Icon::new(IconName::GitBranch)
                                .xsmall()
                                .text_color(ui::faint()),
                        )
                        .child(
                            truncated_text(("github-pr-branch", pull.number), pull.branch.clone())
                                .flex_1()
                                .font_family(ui::mono())
                                .text_size(ui::code_rems(11.))
                                .text_color(ui::muted()),
                        ),
                )
            })
            .when(
                !author.is_empty() || !review.is_empty() || !updated.is_empty(),
                |d| {
                    d.child(
                        h_flex()
                            .flex_wrap()
                            .min_w_0()
                            .items_center()
                            .gap_1p5()
                            .text_xs()
                            .when(!author.is_empty(), |d| {
                                d.child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_color(ui::muted())
                                        .child(author),
                                )
                            })
                            .when(!review.is_empty(), |d| {
                                d.child(ui::chip(review.clone(), ui::info()).flex_none())
                            })
                            .when(!updated.is_empty(), |d| {
                                d.child(
                                    div()
                                        .flex_none()
                                        .font_family(ui::mono())
                                        .text_size(ui::code_rems(11.))
                                        .text_color(ui::faint())
                                        .child(updated),
                                )
                            }),
                    )
                },
            )
            .when(checks > 0, |d| {
                d.child(
                    h_flex()
                        .flex_wrap()
                        .min_w_0()
                        .gap_1()
                        .children(check_chips(cx, &pull.checks)),
                )
            })
            .test_support()
            .into_any_element()
    }

    fn run_row(&self, index: usize, run: &WorkflowRun, cx: &mut Context<Self>) -> AnyElement {
        let status = status_label(run);
        let color = tone_color(status_tone(&run.status, &run.conclusion));
        let updated = short_updated_at(&run.updated_at);
        let id = run.id;
        let selected = id != 0 && self.selected == Some(Item::Run(id));
        v_flex()
            .id(("github-run-row", index))
            .min_w_0()
            .px_2()
            .py_1p5()
            .gap_1()
            .rounded_lg()
            .bg(ui::surface())
            .when(selected, |d| d.bg(ui::raised()))
            .when(!selected, |d| d.hover(|d| d.bg(ui::surface_hover())))
            .cursor_pointer()
            .role(Role::ListBoxOption)
            .aria_label(run.title.clone())
            .aria_selected(selected)
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                this.focus.focus(window, cx);
                if id == 0 {
                    this.selected = None;
                } else {
                    this.selected = Some(Item::Run(id));
                    if event.click_count() > 1 {
                        this.open_detail(Item::Run(id), cx);
                    }
                }
                cx.notify();
            }))
            .child(
                h_flex()
                    .min_w_0()
                    .items_center()
                    .gap_1p5()
                    .child(
                        Icon::new(IconName::Workflow)
                            .xsmall()
                            .text_color(ui::info())
                            .flex_none(),
                    )
                    .child(
                        truncated_text(("github-run-workflow", index), run.workflow.clone())
                            .flex_1()
                            .text_sm()
                            .text_color(ui::fg()),
                    )
                    .when(!status.is_empty(), |d| {
                        d.child(ui::chip(status.clone(), color).flex_none())
                    }),
            )
            .when(!run.title.is_empty(), |d| {
                d.child(
                    truncated_text(("github-run-title", index), run.title.clone())
                        .text_xs()
                        .text_color(ui::muted()),
                )
            })
            .when(!run.branch.is_empty() || !updated.is_empty(), |d| {
                d.child(
                    h_flex()
                        .min_w_0()
                        .items_center()
                        .gap_2()
                        .text_xs()
                        .when(!run.branch.is_empty(), |d| {
                            d.child(
                                h_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .items_center()
                                    .gap_1()
                                    .child(
                                        Icon::new(IconName::GitBranch)
                                            .xsmall()
                                            .text_color(ui::faint()),
                                    )
                                    .child(
                                        truncated_text(
                                            ("github-run-branch", index),
                                            run.branch.clone(),
                                        )
                                        .flex_1()
                                        .font_family(ui::mono())
                                        .text_size(ui::code_rems(11.))
                                        .text_color(ui::muted()),
                                    ),
                            )
                        })
                        .when(!updated.is_empty(), |d| {
                            d.child(
                                div()
                                    .flex_none()
                                    .font_family(ui::mono())
                                    .text_size(ui::code_rems(11.))
                                    .text_color(ui::faint())
                                    .child(updated),
                            )
                        }),
                )
            })
            .test_support()
            .into_any_element()
    }

    fn render_detail(&self, state: &DetailState, cx: &mut Context<Self>) -> AnyElement {
        let item = state.item();
        let back = language::text(cx, "github.detail.back");
        let top = h_flex()
            .flex_none()
            .min_w_0()
            .items_center()
            .gap_2()
            .px_2()
            .pt_2()
            .pb_2()
            .child(
                ActionButton::new("github-detail-back")
                    .debug_selector(|| "github-detail-back".into())
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::ArrowLeft))
                    .aria_label(back.clone())
                    .tooltip(back)
                    .on_click(cx.listener(|this, _, _, cx| this.close_detail(cx))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(ui::mono())
                    .text_size(ui::code_rems(11.))
                    .text_color(ui::muted())
                    .child(format!("#{}", item.number())),
            );
        let content: AnyElement = match state {
            DetailState::Loading { .. } => v_flex()
                .flex_1()
                .min_h_0()
                .items_center()
                .justify_center()
                .gap_2()
                .child(Spinner::new().small().color(ui::muted()))
                .child(
                    div()
                        .text_sm()
                        .text_color(ui::muted())
                        .child(language::text(cx, "github.detail.loading")),
                )
                .into_any_element(),
            DetailState::Failed { item, error } => {
                let item = *item;
                v_flex()
                    .debug_selector(|| "github-detail-error".into())
                    .flex_1()
                    .min_h_0()
                    .items_center()
                    .justify_center()
                    .p_4()
                    .gap_2()
                    .child(
                        Icon::new(IconName::CircleAlert)
                            .small()
                            .text_color(ui::danger()),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_center()
                            .text_color(ui::danger())
                            .child(error.clone()),
                    )
                    .child(
                        ActionButton::new("github-detail-retry")
                            .debug_selector(|| "github-detail-retry".into())
                            .small()
                            .ghost()
                            .icon(Icon::new(IconName::RefreshCw))
                            .label(language::text(cx, "github.retry"))
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.open_detail(item, cx)),
                            ),
                    )
                    .into_any_element()
            }
            DetailState::Ready { body, .. } => {
                let content: AnyElement = match body.as_ref() {
                    DetailBody::Issue(detail) => issue_detail_body(detail, cx),
                    DetailBody::PullRequest(detail) => pull_request_detail_body(detail, cx),
                    DetailBody::Run(detail) => run_detail_body(detail, cx),
                };
                v_flex()
                    .id("github-detail-body")
                    .debug_selector(|| "github-detail-body".into())
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .scroll_y()
                    .p_2()
                    .pt_0()
                    .gap_3()
                    .child(content)
                    .into_any_element()
            }
        };
        v_flex()
            .size_full()
            .min_h_0()
            .min_w_0()
            .child(top)
            .child(content)
            .into_any_element()
    }
}

fn empty_box(empty: String) -> Div {
    div()
        .px_2()
        .py_2()
        .rounded_lg()
        .bg(ui::surface())
        .text_xs()
        .text_color(ui::muted())
        .child(empty)
}

fn section(title: String, empty: String, rows: Vec<AnyElement>) -> AnyElement {
    v_flex()
        .min_w_0()
        .gap_1p5()
        .child(ui::section_label(title))
        .when(rows.is_empty(), |d| d.child(empty_box(empty)))
        .children(rows)
        .into_any_element()
}

fn number_chip(number: u64) -> Div {
    div()
        .flex_none()
        .font_family(ui::mono())
        .text_size(ui::code_rems(11.))
        .text_color(ui::faint())
        .child(format!("#{number}"))
}

fn detail_meta(cx: &App, state: &str, author: &str, created: &str, updated: &str) -> Div {
    let author = author_text(author);
    let created = short_updated_at(created);
    let updated = short_updated_at(updated);
    let mut times = Vec::new();
    if !created.is_empty() {
        times.push(format!(
            "{} {created}",
            language::text(cx, "github.detail.created")
        ));
    }
    if !updated.is_empty() {
        times.push(format!(
            "{} {updated}",
            language::text(cx, "github.detail.updated")
        ));
    }
    let times = times.join(" · ");
    h_flex()
        .flex_wrap()
        .min_w_0()
        .items_center()
        .gap_1p5()
        .text_xs()
        .when(!state.trim().is_empty(), |d| d.child(state_chip(cx, state)))
        .when(!author.is_empty(), |d| {
            d.child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(ui::muted())
                    .child(author),
            )
        })
        .when(!times.is_empty(), |d| {
            d.child(
                div()
                    .min_w_0()
                    .whitespace_normal()
                    .font_family(ui::mono())
                    .text_size(ui::code_rems(11.))
                    .text_color(ui::faint())
                    .child(times),
            )
        })
}

fn detail_title(title: &str) -> Div {
    div()
        .min_w_0()
        .whitespace_normal()
        .text_base()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(ui::fg())
        .child(title.to_string())
}

fn detail_labels(cx: &App, labels: &[String]) -> Div {
    v_flex()
        .min_w_0()
        .gap_1()
        .child(ui::section_label(language::text(
            cx,
            "github.detail.labels",
        )))
        .child(
            h_flex()
                .flex_wrap()
                .min_w_0()
                .gap_1()
                .children(labels.iter().map(|label| {
                    div()
                        .min_w_0()
                        .max_w_full()
                        .overflow_hidden()
                        .child(ui::chip(clip(label, 32), ui::info()))
                })),
        )
}

fn detail_body(cx: &App, body: &str) -> Div {
    let empty = body.trim().is_empty();
    v_flex()
        .min_w_0()
        .gap_1()
        .child(ui::section_label(language::text(cx, "github.detail.body")))
        .child(
            div()
                .min_w_0()
                .whitespace_normal()
                .text_sm()
                .text_color(if empty { ui::muted() } else { ui::fg() })
                .child(if empty {
                    language::text(cx, "github.detail.empty_body")
                } else {
                    body.to_string()
                }),
        )
}

fn detail_comments(cx: &App, comments: &[Comment]) -> Div {
    v_flex()
        .min_w_0()
        .gap_2()
        .child(ui::section_label(language::text(
            cx,
            "github.detail.comments",
        )))
        .when(comments.is_empty(), |d| {
            d.child(
                div()
                    .text_sm()
                    .text_color(ui::muted())
                    .child(language::text(cx, "github.detail.empty_comments")),
            )
        })
        .children(comments.iter().map(|comment| {
            let author = author_text(&comment.author);
            v_flex()
                .min_w_0()
                .px_2()
                .py_1p5()
                .gap_1()
                .rounded_lg()
                .bg(ui::surface())
                .when(!author.is_empty(), |d| {
                    d.child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(ui::muted())
                            .child(author),
                    )
                })
                .child(
                    div()
                        .min_w_0()
                        .whitespace_normal()
                        .text_sm()
                        .text_color(ui::fg())
                        .child(comment.body.clone()),
                )
        }))
}

fn issue_detail_body(detail: &IssueDetail, cx: &App) -> AnyElement {
    v_flex()
        .min_w_0()
        .gap_3()
        .child(detail_title(&detail.title))
        .child(detail_meta(
            cx,
            &detail.state,
            &detail.author,
            &detail.created_at,
            &detail.updated_at,
        ))
        .when(!detail.labels.is_empty(), |d| {
            d.child(detail_labels(cx, &detail.labels))
        })
        .child(detail_body(cx, &detail.body))
        .child(detail_comments(cx, &detail.comments))
        .into_any_element()
}

fn pull_request_detail_body(detail: &PullRequestDetail, cx: &App) -> AnyElement {
    let branches = branch_text(&detail.head_branch, &detail.base_branch);
    let review = detail.review_decision.trim().to_string();
    let checks = detail.checks.passing + detail.checks.failing + detail.checks.pending;
    v_flex()
        .min_w_0()
        .gap_3()
        .child(detail_title(&detail.title))
        .child(detail_meta(
            cx,
            &detail.state,
            &detail.author,
            &detail.created_at,
            &detail.updated_at,
        ))
        .when(!branches.is_empty(), |d| {
            d.child(
                v_flex()
                    .min_w_0()
                    .gap_1()
                    .child(ui::section_label(language::text(
                        cx,
                        "github.detail.branches",
                    )))
                    .child(
                        h_flex()
                            .min_w_0()
                            .items_start()
                            .gap_1()
                            .child(
                                Icon::new(IconName::GitBranch)
                                    .xsmall()
                                    .text_color(ui::faint()),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .whitespace_normal()
                                    .font_family(ui::mono())
                                    .text_size(ui::code_rems(11.))
                                    .text_color(ui::fg())
                                    .child(branches),
                            ),
                    ),
            )
        })
        .when(!review.is_empty(), |d| {
            d.child(
                v_flex()
                    .min_w_0()
                    .gap_1()
                    .child(ui::section_label(language::text(
                        cx,
                        "github.detail.review",
                    )))
                    .child(
                        h_flex()
                            .min_w_0()
                            .child(ui::chip(review.clone(), ui::info())),
                    ),
            )
        })
        .when(checks > 0, |d| {
            d.child(
                v_flex()
                    .min_w_0()
                    .gap_1()
                    .child(ui::section_label(language::text(
                        cx,
                        "github.detail.checks",
                    )))
                    .child(
                        h_flex()
                            .flex_wrap()
                            .min_w_0()
                            .gap_1()
                            .children(check_chips(cx, &detail.checks)),
                    ),
            )
        })
        .child(detail_body(cx, &detail.body))
        .child(detail_comments(cx, &detail.comments))
        .into_any_element()
}

fn run_detail_body(detail: &RunDetail, cx: &App) -> AnyElement {
    let workflow = detail.workflow.trim().to_string();
    let title = detail.title.trim().to_string();
    let branch = detail.branch.trim().to_string();
    let event = detail.event.trim().to_string();
    let created = short_updated_at(&detail.created_at);
    let updated = short_updated_at(&detail.updated_at);
    let mut times = Vec::new();
    if !created.is_empty() {
        times.push(format!(
            "{} {created}",
            language::text(cx, "github.detail.created")
        ));
    }
    if !updated.is_empty() {
        times.push(format!(
            "{} {updated}",
            language::text(cx, "github.detail.updated")
        ));
    }
    let times = times.join(" · ");
    v_flex()
        .min_w_0()
        .gap_3()
        .when(!workflow.is_empty(), |d| {
            d.child(
                h_flex()
                    .min_w_0()
                    .items_center()
                    .gap_1()
                    .child(Icon::new(IconName::Workflow).small().text_color(ui::info()))
                    .child(
                        div()
                            .min_w_0()
                            .whitespace_normal()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(ui::info())
                            .child(workflow),
                    ),
            )
        })
        .when(!title.is_empty(), |d| d.child(detail_title(&title)))
        .child(
            h_flex()
                .flex_wrap()
                .min_w_0()
                .items_center()
                .gap_1p5()
                .text_xs()
                .children(run_state_chips(&detail.status, &detail.conclusion))
                .when(!times.is_empty(), |d| {
                    d.child(
                        div()
                            .min_w_0()
                            .whitespace_normal()
                            .font_family(ui::mono())
                            .text_size(ui::code_rems(11.))
                            .text_color(ui::faint())
                            .child(times),
                    )
                }),
        )
        .when(!event.is_empty(), |d| {
            d.child(
                h_flex()
                    .min_w_0()
                    .items_center()
                    .gap_2()
                    .child(ui::section_label(language::text(
                        cx,
                        "github.detail.run.event",
                    )))
                    .child(ui::chip(event, ui::purple())),
            )
        })
        .when(!branch.is_empty(), |d| {
            d.child(
                v_flex()
                    .min_w_0()
                    .gap_1()
                    .child(ui::section_label(language::text(
                        cx,
                        "github.detail.run.branch",
                    )))
                    .child(
                        h_flex()
                            .min_w_0()
                            .items_start()
                            .gap_1()
                            .child(
                                Icon::new(IconName::GitBranch)
                                    .xsmall()
                                    .text_color(ui::faint()),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .whitespace_normal()
                                    .font_family(ui::mono())
                                    .text_size(ui::code_rems(11.))
                                    .text_color(ui::fg())
                                    .child(branch),
                            ),
                    ),
            )
        })
        .child(
            v_flex()
                .min_w_0()
                .gap_2()
                .child(ui::section_label(language::text(
                    cx,
                    "github.detail.run.jobs",
                )))
                .when(detail.jobs.is_empty(), |d| {
                    d.child(
                        div()
                            .text_sm()
                            .text_color(ui::muted())
                            .child(language::text(cx, "github.detail.run.empty_jobs")),
                    )
                })
                .children(
                    detail
                        .jobs
                        .iter()
                        .enumerate()
                        .map(|(index, job)| run_job_card(index, job, cx)),
                ),
        )
        .into_any_element()
}

fn run_job_card(index: usize, job: &RunJob, cx: &App) -> AnyElement {
    v_flex()
        .id(("github-run-job", index))
        .min_w_0()
        .px_2()
        .py_1p5()
        .gap_1()
        .rounded_lg()
        .bg(ui::surface())
        .child(
            h_flex()
                .flex_wrap()
                .min_w_0()
                .items_center()
                .gap_1p5()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(ui::fg())
                        .child(job.name.clone()),
                )
                .children(run_state_chips(&job.status, &job.conclusion)),
        )
        .when(!job.steps.is_empty(), |d| {
            d.child(
                v_flex()
                    .min_w_0()
                    .gap_1()
                    .pt_1()
                    .child(ui::section_label(language::text(
                        cx,
                        "github.detail.run.steps",
                    )))
                    .children(
                        job.steps
                            .iter()
                            .enumerate()
                            .map(|(step_index, step)| run_step_row(index, step_index, step)),
                    ),
            )
        })
        .into_any_element()
}

fn run_step_row(job_index: usize, step_index: usize, step: &RunStep) -> AnyElement {
    v_flex()
        .id((
            "github-run-step",
            (job_index.saturating_mul(1024) + step_index) as u64,
        ))
        .min_w_0()
        .px_1p5()
        .py_1()
        .gap_0p5()
        .rounded_md()
        .bg(ui::well())
        .child(
            h_flex()
                .flex_wrap()
                .min_w_0()
                .items_center()
                .gap_1p5()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .text_color(ui::muted())
                        .child(step.name.clone()),
                )
                .children(run_state_chips(&step.status, &step.conclusion)),
        )
        .into_any_element()
}

impl Render for GithubView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let subtitle = self
            .repo
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_default();
        let body: AnyElement = if let Some(detail) = self.detail.as_ref() {
            self.render_detail(detail, cx)
        } else if let Some(error) = self.error.clone() {
            v_flex()
                .debug_selector(|| "github-error".into())
                .flex_1()
                .min_h_0()
                .items_center()
                .justify_center()
                .p_4()
                .gap_2()
                .child(
                    Icon::new(IconName::CircleAlert)
                        .small()
                        .text_color(ui::danger()),
                )
                .child(
                    div()
                        .text_sm()
                        .text_center()
                        .text_color(ui::danger())
                        .child(error),
                )
                .child(
                    ActionButton::new("github-retry")
                        .debug_selector(|| "github-retry".into())
                        .small()
                        .ghost()
                        .icon(Icon::new(IconName::RefreshCw))
                        .label(language::text(cx, "github.retry"))
                        .on_click(cx.listener(|this, _, _, cx| this.reload(cx))),
                )
                .into_any_element()
        } else if self.loading
            && self.repo.is_none()
            && self.issues.is_empty()
            && self.pull_requests.is_empty()
            && self.runs.is_empty()
        {
            v_flex()
                .flex_1()
                .min_h_0()
                .items_center()
                .justify_center()
                .gap_2()
                .child(Spinner::new().small().color(ui::muted()))
                .child(
                    div()
                        .text_sm()
                        .text_color(ui::muted())
                        .child(language::text(cx, "github.loading")),
                )
                .into_any_element()
        } else {
            self.render_list(cx)
        };
        v_flex()
            .track_focus(&self.focus)
            .debug_selector(|| "github-dock".into())
            .size_full()
            .min_h_0()
            .on_key_down(
                cx.listener(|this, event: &KeyDownEvent, _window, cx| this.on_key(event, cx)),
            )
            .child(
                ui::screen_header()
                    .child(Icon::new(IconName::Github).small().text_color(ui::muted()))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(ui::fg())
                            .child(language::text(cx, "github.title")),
                    )
                    .child(
                        div()
                            .debug_selector(|| "github-repo".into())
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(ui::muted())
                            .child(subtitle),
                    )
                    .child(
                        ActionButton::new("github-refresh")
                            .debug_selector(|| "github-refresh".into())
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::RefreshCw))
                            .loading(self.loading)
                            .tooltip(language::text(cx, "github.refresh"))
                            .on_click(cx.listener(|this, _, _, cx| this.reload(cx))),
                    )
                    .child(
                        ActionButton::new("github-close")
                            .debug_selector(|| "github-close".into())
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::X))
                            .aria_label(language::text(cx, "ui.close"))
                            .tooltip(language::text(cx, "ui.close"))
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(GithubEvent::Close))),
                    ),
            )
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use gentle_core::git::github::{RunFilter, WorkflowRun};

    use super::{
        ItemState, StatusTone, author_text, branch_text, clip, item_state, run_filter_from_index,
        run_filter_index, short_updated_at, status_label, status_tone,
    };

    #[test]
    fn github_row_text_stays_short_and_readable() {
        assert_eq!(short_updated_at("2024-05-01T10:00:00Z"), "2024-05-01 10:00");
        assert_eq!(short_updated_at(""), "");
        assert_eq!(clip("abcdefghij", 6), "abcde…");
        assert_eq!(clip("short", 6), "short");
        assert_eq!(clip("abc", 0), "");
        assert_eq!(author_text("ana"), "@ana");
        assert_eq!(author_text("  "), "");
    }

    #[test]
    fn github_item_state_reads_open_closed_merged_and_unknown() {
        assert_eq!(item_state("OPEN"), ItemState::Open);
        assert_eq!(item_state("closed"), ItemState::Closed);
        assert_eq!(item_state(" Merged "), ItemState::Merged);
        assert_eq!(item_state(""), ItemState::Other);
        assert_eq!(item_state("something"), ItemState::Other);
    }

    #[test]
    fn github_detail_branch_text_joins_head_and_base() {
        assert_eq!(branch_text("feat/x", "main"), "feat/x → main");
        assert_eq!(branch_text("feat/x", ""), "feat/x");
        assert_eq!(branch_text("", "main"), "main");
        assert_eq!(branch_text(" ", " "), "");
    }

    #[test]
    fn github_run_filter_index_round_trips() {
        for (index, filter) in RunFilter::ALL.into_iter().enumerate() {
            assert_eq!(run_filter_index(filter), index);
            assert_eq!(run_filter_from_index(index), filter);
        }
        assert_eq!(run_filter_from_index(9), RunFilter::Run);
    }

    #[test]
    fn github_run_status_prefers_conclusion_and_names_its_tone() {
        let mut run = WorkflowRun {
            id: 1,
            workflow: "CI".into(),
            title: "Build".into(),
            branch: "main".into(),
            status: "in_progress".into(),
            conclusion: String::new(),
            updated_at: String::new(),
        };
        assert_eq!(status_label(&run), "in_progress");
        assert_eq!(
            status_tone(&run.status, &run.conclusion),
            StatusTone::Waiting
        );
        run.status = "completed".into();
        run.conclusion = "success".into();
        assert_eq!(status_label(&run), "success");
        assert_eq!(status_tone(&run.status, &run.conclusion), StatusTone::Good);
        run.conclusion = "failure".into();
        assert_eq!(status_label(&run), "failure");
        assert_eq!(status_tone(&run.status, &run.conclusion), StatusTone::Bad);
        run.conclusion = String::new();
        run.status = "queued".into();
        assert_eq!(
            status_tone(&run.status, &run.conclusion),
            StatusTone::Waiting
        );
        run.status = "mystery".into();
        assert_eq!(status_tone(&run.status, &run.conclusion), StatusTone::Quiet);
    }
}
