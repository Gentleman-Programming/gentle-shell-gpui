//! The right-dock GitHub panel: one calm scroll with issues, pull requests
//! and CI runs, plus loading, empty, per-repository error and retry states.

use gentle_core::git::github::{Issue, PullRequest, WorkflowRun};
use gpui_kit::assets::IconName;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{GithubEvent, GithubView};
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

fn tone_color(tone: StatusTone) -> Hsla {
    match tone {
        StatusTone::Good => ui::success(),
        StatusTone::Bad => ui::danger(),
        StatusTone::Waiting => ui::info(),
        StatusTone::Quiet => ui::muted(),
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

impl GithubView {
    fn render_sections(&self, cx: &mut Context<Self>) -> AnyElement {
        let issues = self
            .issues
            .iter()
            .map(issue_row)
            .collect::<Vec<AnyElement>>();
        let pull_requests = self
            .pull_requests
            .iter()
            .map(|pull| pull_request_row(pull, cx))
            .collect::<Vec<AnyElement>>();
        let runs = self
            .runs
            .iter()
            .enumerate()
            .map(|(index, run)| run_row(index, run))
            .collect::<Vec<AnyElement>>();
        v_flex()
            .id("github-body")
            .debug_selector(|| "github-body".into())
            .size_full()
            .min_h_0()
            .scroll_y()
            .p_2()
            .gap_4()
            .child(section(
                language::text(cx, "github.section.issues"),
                language::text(cx, "github.empty.issues"),
                issues,
            ))
            .child(section(
                language::text(cx, "github.section.pull_requests"),
                language::text(cx, "github.empty.pull_requests"),
                pull_requests,
            ))
            .child(section(
                language::text(cx, "github.section.ci"),
                language::text(cx, "github.empty.runs"),
                runs,
            ))
            .into_any_element()
    }
}

fn section(title: String, empty: String, rows: Vec<AnyElement>) -> AnyElement {
    v_flex()
        .min_w_0()
        .gap_1p5()
        .child(ui::section_label(title))
        .when(rows.is_empty(), |d| {
            d.child(
                div()
                    .px_2()
                    .py_2()
                    .rounded_lg()
                    .bg(ui::surface())
                    .text_xs()
                    .text_color(ui::muted())
                    .child(empty),
            )
        })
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

fn issue_row(issue: &Issue) -> AnyElement {
    let author = author_text(&issue.author);
    let updated = short_updated_at(&issue.updated_at);
    v_flex()
        .min_w_0()
        .px_2()
        .py_1p5()
        .gap_1()
        .rounded_lg()
        .bg(ui::surface())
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
                ),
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
        .into_any_element()
}

fn pull_request_row(pull: &PullRequest, cx: &App) -> AnyElement {
    let author = author_text(&pull.author);
    let review = pull.review_decision.trim().to_string();
    let updated = short_updated_at(&pull.updated_at);
    let checks = pull.checks.passing + pull.checks.failing + pull.checks.pending;
    v_flex()
        .min_w_0()
        .px_2()
        .py_1p5()
        .gap_1()
        .rounded_lg()
        .bg(ui::surface())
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
                .when(pull.draft, |d| {
                    d.child(
                        ui::chip(language::text(cx, "github.pr.draft"), ui::warning()).flex_none(),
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
                    .child(ui::chip(
                        check_text(cx, "github.checks.passing", pull.checks.passing),
                        ui::success(),
                    ))
                    .child(ui::chip(
                        check_text(cx, "github.checks.failing", pull.checks.failing),
                        ui::danger(),
                    ))
                    .child(ui::chip(
                        check_text(cx, "github.checks.pending", pull.checks.pending),
                        ui::warning(),
                    )),
            )
        })
        .into_any_element()
}

fn run_row(index: usize, run: &WorkflowRun) -> AnyElement {
    let status = status_label(run);
    let color = tone_color(status_tone(&run.status, &run.conclusion));
    let updated = short_updated_at(&run.updated_at);
    v_flex()
        .min_w_0()
        .px_2()
        .py_1p5()
        .gap_1()
        .rounded_lg()
        .bg(ui::surface())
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
        .into_any_element()
}

impl Render for GithubView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let subtitle = self
            .repo
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_default();
        let body: AnyElement = if let Some(error) = self.error.clone() {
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
            self.render_sections(cx)
        };
        v_flex()
            .debug_selector(|| "github-dock".into())
            .size_full()
            .min_h_0()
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
    use gentle_core::git::github::WorkflowRun;

    use super::{StatusTone, author_text, clip, short_updated_at, status_label, status_tone};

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
    fn github_run_status_prefers_conclusion_and_names_its_tone() {
        let mut run = WorkflowRun {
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
