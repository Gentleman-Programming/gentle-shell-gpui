//! The composer's plan-limits chip: the session's subscription windows
//! ("Plan usage limits · plus", one row per window with its reset clock),
//! just after the effort picker, sharing the Usage screen's data. A profile
//! that routes to several providers lists each one, most pressing first.

use crate::shared::button::ActionButton;
use std::collections::BTreeMap;

use gpui_kit::assets::IconName;
use gpui_kit::component::popover::{Popover, PopoverState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;

use gentle_core::usage::subscription::{
    LimitTone, ProviderUsage, UsageWindow, legacy_notice_cleared, limit_tone, reset_clock_label,
    same_subscription, scope_usage, window_display_label, window_is_expired, windows_by_length,
};
use pi_rpc::desktop_rpc::{ProviderUsage as RpcProviderUsage, UsageStatus};

use super::activity::{ChipHeaderAction, ChipPopoverOptions, chip_popover};
use super::live::RateLimit;
use crate::features::session::SessionView;
use crate::features::usage::{
    local_offset_secs, now_ms, rpc_provider_title, rpc_provider_to_core, updated_ago,
};
use crate::shared::language;
use crate::shared::ui;

/// An older Shell keeps its windows out of Desktop RPC: the popover says so
/// instead of inventing rows.
const LEGACY_KEY: &str = "session.plan.legacy";
/// How often a hidden plan-limits chip asks for the usage again.
const PLAN_SEED_EVERY: std::time::Duration = std::time::Duration::from_secs(30);
/// A Shell that offers the methods but has not reported windows yet.
const NO_DATA_KEY: &str = "session.plan.no_data";

/// One window row of the plan-limits card.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct PlanRow {
    /// "5-hour limit", "Weekly · all models", "period" (NaN's billing-period
    /// allowance).
    pub(super) label: String,
    /// "resets at 5:30 p.m." today, "resets Sun 6:00 a.m." later, "" unknown.
    pub(super) reset: String,
    pub(super) percent: i64,
}

/// What the plan-limits chip shows, as plain values so the decision is
/// testable without a session.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct PlanChip {
    /// The most-used window's percent: the trigger's label and tone.
    pub(super) percent: i64,
    /// The provider's plan, when it reports one ("Plan usage limits · plus").
    pub(super) plan: Option<String>,
    /// One row per window, shortest first. Empty when only the legacy
    /// notices exist.
    pub(super) rows: Vec<PlanRow>,
    /// Freshness of the structured data ("updated 3m ago", "stale", …).
    pub(super) status_line: Option<PlanStatus>,
    /// When there are no structured windows, the key of the one line the
    /// popover shows.
    pub(super) fallback_line: Option<&'static str>,
    /// A profile routed to several providers: one entry each, most pressing
    /// first. Empty for a single provider, whose windows are `rows`.
    pub(super) providers: Vec<PlanProvider>,
    /// The latest reset time among the windows that have already reset
    /// (shown as available): the chip asks for the usage again once for it.
    pub(super) expired_reset: Option<i64>,
}

/// One provider of a mixed profile's card: its most-used window.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct PlanProvider {
    /// "Claude Code · bridge · max".
    pub(super) title: String,
    pub(super) row: PlanRow,
    pub(super) status_line: PlanStatus,
}

/// The freshness line under the rows: the shared helper's own text while the
/// data is good, or the state the app names itself.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum PlanStatus {
    /// [`updated_ago`]'s text ("updated 2m ago"), which reads the clock.
    Updated(String),
    Updating,
    Stale,
    Failed,
    Unavailable,
}

/// The freshness line as the interface language draws it.
fn status_text(status: &PlanStatus, cx: &App) -> String {
    match status {
        PlanStatus::Updated(ago) => ago.clone(),
        PlanStatus::Updating => language::text(cx, "session.plan.updating"),
        PlanStatus::Stale => language::text(cx, "session.plan.stale"),
        PlanStatus::Failed => language::text(cx, "session.plan.failed"),
        PlanStatus::Unavailable => language::text(cx, "session.plan.unavailable"),
    }
}

/// What the composer's plan-limits chip shows for this session, from the
/// providers it spends from (`scope`: its model's provider, then its
/// profile's routes). One provider with windows: the trigger percent from
/// its most-used window and the card rows ordered shortest first. Several:
/// one entry each with its most-used window, most pressing first, the
/// trigger showing the first. None: the legacy notices' highest percent over
/// an honest fallback line. `None` hides the chip: nothing reports plan
/// usage at all, or the legacy limit chips (visible on the activity line)
/// are what would feed it, so no percent is duplicated.
pub(super) fn plan_chip(
    providers: &[RpcProviderUsage],
    legacy_snapshot: bool,
    legacy_chips_shown: bool,
    rate_limits: &BTreeMap<String, RateLimit>,
    scope: &[String],
    offset_secs: i64,
    now: i64,
) -> Option<PlanChip> {
    // Only the providers this session spends from are converted.
    let reported: Vec<&RpcProviderUsage> = providers
        .iter()
        .filter(|provider| {
            scope
                .iter()
                .any(|scoped| same_subscription(scoped, &provider.provider))
        })
        .collect();
    let mut usages: Vec<ProviderUsage> = reported
        .iter()
        .map(|provider| rpc_provider_to_core(provider, now))
        .collect();
    // A window past its reset time reports the window that ended: it reads
    // as available (0%, calm, no reset clock), never as today's usage.
    let mut expired_reset: Option<i64> = None;
    for window in usages
        .iter_mut()
        .flat_map(|usage| usage.limits.iter_mut())
        .flat_map(|limit| limit.windows.iter_mut())
    {
        if window_is_expired(window.reset_at, now) {
            window.used_percent = 0.0;
            expired_reset = expired_reset.max(window.reset_at);
        }
    }
    let entries = scope_usage(scope, &usages);
    let percent = |value: f64| value.round().clamp(0.0, 100.0) as i64;
    let row = |window: &UsageWindow| PlanRow {
        label: window_display_label(window),
        reset: reset_clock_label(window.reset_at, now, offset_secs),
        percent: percent(window.used_percent),
    };
    let status_line = |index: usize| match reported[index].status {
        UsageStatus::Ok => PlanStatus::Updated(updated_ago(usages[index].fetched_at, now)),
        UsageStatus::Pending => PlanStatus::Updating,
        UsageStatus::Stale => PlanStatus::Stale,
        UsageStatus::Failed => PlanStatus::Failed,
        UsageStatus::Unavailable => PlanStatus::Unavailable,
    };
    match entries.as_slice() {
        [] => {}
        [only] => {
            let core = &usages[only.index];
            return Some(PlanChip {
                percent: percent(only.most_used.used_percent),
                plan: core.plan.clone(),
                status_line: Some(status_line(only.index)),
                rows: windows_by_length(&core.limits).iter().map(row).collect(),
                fallback_line: None,
                providers: Vec::new(),
                expired_reset,
            });
        }
        [first, ..] => {
            return Some(PlanChip {
                percent: percent(first.most_used.used_percent),
                plan: None,
                rows: Vec::new(),
                status_line: None,
                fallback_line: None,
                providers: entries
                    .iter()
                    .map(|entry| {
                        let core = &usages[entry.index];
                        let name = rpc_provider_title(&core.provider);
                        PlanProvider {
                            title: match &core.plan {
                                Some(plan) => format!("{name} · {plan}"),
                                None => name.to_string(),
                            },
                            row: row(&entry.most_used),
                            status_line: status_line(entry.index),
                        }
                    })
                    .collect(),
                expired_reset,
            });
        }
    }
    // No structured windows: the legacy notices decide, but only when the
    // activity line is not already showing them as limit chips (one number,
    // never the same percent twice).
    if legacy_chips_shown {
        return None;
    }
    let percent = live_rate_limits(rate_limits, providers, now)
        .into_iter()
        .map(|(_, notice)| notice.percent)
        .max()?;
    Some(PlanChip {
        percent: i64::from(percent),
        plan: None,
        rows: Vec::new(),
        status_line: None,
        fallback_line: Some(if legacy_snapshot {
            LEGACY_KEY
        } else {
            NO_DATA_KEY
        }),
        providers: Vec::new(),
        expired_reset: None,
    })
}

/// The legacy limit notices that still describe a live window, in window
/// order: a notice whose reset time has passed is gone, and so is one a
/// newer Claude snapshot reports as reset or below the warning threshold
/// for the same window. Providers without a fetched time are never newer.
pub(super) fn live_rate_limits<'a>(
    rate_limits: &'a BTreeMap<String, RateLimit>,
    providers: &[RpcProviderUsage],
    now: i64,
) -> Vec<(&'a String, &'a RateLimit)> {
    if rate_limits.is_empty() {
        return Vec::new();
    }
    let fetched: Vec<ProviderUsage> = providers
        .iter()
        .filter(|provider| provider.fetched_at.is_some())
        .map(|provider| rpc_provider_to_core(provider, now))
        .collect();
    rate_limits
        .iter()
        .filter(|(window, notice)| {
            !window_is_expired(notice.reset_at, now)
                && !fetched
                    .iter()
                    .any(|usage| legacy_notice_cleared(window, notice.received_at, usage, now))
        })
        .collect()
}

/// Drop the legacy limit notices that no longer describe a live window
/// ([`live_rate_limits`]): once a newer snapshot has cleared one, a later
/// snapshot must not bring its old percent back. True if any was dropped.
pub(super) fn prune_rate_limits(
    rate_limits: &mut BTreeMap<String, RateLimit>,
    providers: &[RpcProviderUsage],
    now: i64,
) -> bool {
    let live: Vec<String> = live_rate_limits(rate_limits, providers, now)
        .into_iter()
        .map(|(window, _)| window.clone())
        .collect();
    let before = rate_limits.len();
    rate_limits.retain(|window, _| live.contains(window));
    rate_limits.len() != before
}

/// The earliest reset still ahead of `now`, among the snapshot's windows and
/// the legacy notices: when the chips next have to be drawn again.
pub(super) fn next_reset_at(
    providers: &[RpcProviderUsage],
    rate_limits: &BTreeMap<String, RateLimit>,
    now: i64,
) -> Option<i64> {
    providers
        .iter()
        .map(|provider| rpc_provider_to_core(provider, now))
        .flat_map(|usage| usage.limits)
        .flat_map(|limit| limit.windows)
        .map(|window| window.reset_at)
        .chain(rate_limits.values().map(|notice| notice.reset_at))
        .flatten()
        .filter(|at| *at > now)
        .min()
}

/// A row's meter fill and percent color, from the shared 80/95 thresholds.
fn row_color(percent: i64) -> Hsla {
    match limit_tone(percent as f64) {
        LimitTone::Danger => ui::danger(),
        LimitTone::Warning => ui::warning(),
        LimitTone::Calm => ui::muted(),
    }
}

/// One window row: its label, reset clock and percent over a meter.
fn plan_row(row: &PlanRow) -> Div {
    let color = row_color(row.percent);
    v_flex()
        .gap_1()
        .child(
            h_flex()
                .gap_2()
                .min_w_0()
                .child(
                    div()
                        .flex_shrink_0()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .text_color(ui::muted())
                        .child(row.label.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .text_color(ui::faint())
                        .child(row.reset.clone()),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(ui::code_rems(12.))
                        .font_family(ui::mono())
                        .text_color(color)
                        .child(format!("{}%", row.percent)),
                ),
        )
        .child(
            div()
                .w_full()
                .h(px(4.))
                .rounded_full()
                .bg(ui::well())
                .border_1()
                .border_color(ui::border())
                .overflow_hidden()
                .child(
                    div()
                        .h_full()
                        .w(relative((row.percent as f32 / 100.0).min(1.0)))
                        .rounded_full()
                        .bg(color),
                ),
        )
}

impl SessionView {
    /// The plan-limits chip, inside the composer's box just after the effort
    /// picker: the plan usage of the providers this session spends from,
    /// toned by the shared 80/95 thresholds. With several, the trigger shows
    /// the most pressing and how many more there are (not when `compact`);
    /// the card lists them all. While it has nothing to show and the session
    /// has a model, it asks for the subscription usage itself — outside the
    /// render pass, at most once per [`PLAN_SEED_EVERY`] (seeding is
    /// idempotent, like the Usage screen's).
    pub(super) fn render_plan_limits_chip(
        &self,
        legacy_chips_shown: bool,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> Option<Popover> {
        let snapshot = self.subscription_snapshot(cx);
        let chip = plan_chip(
            &snapshot.providers,
            snapshot.legacy,
            legacy_chips_shown,
            &self.extension.rate_limits,
            &self.usage_scope(),
            *self.local_offset.get_or_init(local_offset_secs),
            now_ms(),
        );
        let Some(chip) = chip else {
            // Hidden without data, so its card can't open to ask for it: once
            // the session has a model, ask here (seeding is idempotent and a
            // no-op on Shells without the method), throttled.
            if self.models.current.is_some() {
                self.ask_plan_usage(cx);
            }
            return None;
        };
        // A window has reset since the last snapshot: ask for a fresh one.
        if let Some(reset_at) = chip.expired_reset {
            self.reask_plan_usage(reset_at, cx);
        }
        let weak = cx.entity().downgrade();
        let color = row_color(chip.percent);
        let more = chip.providers.len().saturating_sub(1);
        let title: SharedString = match &chip.plan {
            Some(plan) => format!(
                "{} {plan}",
                language::text(cx, "session.plan.with_plan.prefix")
            )
            .into(),
            None if more > 0 => format!(
                "{} {} {}",
                language::text(cx, "session.plan.with_plan.prefix"),
                more + 1,
                language::text(cx, "session.plan.providers_suffix")
            )
            .into(),
            None => language::text(cx, "session.plan.title").into(),
        };
        let label = if more > 0 && !compact {
            format!("{}% +{more}", chip.percent)
        } else {
            format!("{}%", chip.percent)
        };
        let rows = chip.rows;
        // The card's body is drawn again on every frame, so its text is read
        // here, while the context is still in hand.
        let fallback = chip.fallback_line.map(|key| language::text(cx, key));
        let status_line = chip
            .status_line
            .as_ref()
            .map(|status| status_text(status, cx));
        let provider_status: Vec<String> = chip
            .providers
            .iter()
            .map(|provider| status_text(&provider.status_line, cx))
            .collect();
        let providers = chip.providers;
        let body = move || {
            let mut items: Vec<AnyElement> = rows
                .iter()
                .map(|row| plan_row(row).into_any_element())
                .collect();
            // A mixed profile: each provider's most-used window under its
            // name and freshness.
            items.extend(
                providers
                    .iter()
                    .zip(&provider_status)
                    .map(|(provider, status)| {
                        v_flex()
                            .gap_1()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_xs()
                                            .text_color(ui::fg())
                                            .child(provider.title.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .text_xs()
                                            .text_color(ui::faint())
                                            .child(status.clone()),
                                    ),
                            )
                            .child(plan_row(&provider.row))
                            .into_any_element()
                    }),
            );
            if let Some(line) = fallback.clone() {
                items.push(
                    div()
                        .text_xs()
                        .text_color(ui::muted())
                        .child(line)
                        .into_any_element(),
                );
            }
            if let Some(line) = status_line.clone() {
                items.push(
                    div()
                        .text_xs()
                        .text_color(ui::muted())
                        .child(line)
                        .into_any_element(),
                );
            }
            items
        };
        let weak_open = weak.clone();
        let weak_see_all = weak.clone();
        let see_all_label = language::text(cx, "session.plan.see_all");
        let see_all: ChipHeaderAction = Box::new(
            move |_window: &mut Window, cx: &mut Context<PopoverState>| {
                // Header, right side: "See all →" opens Usage & stats and
                // closes the card (text only, no icon).
                let weak = weak_see_all.clone();
                ActionButton::new("plan-see-all")
                    .ghost()
                    .xsmall()
                    .label(see_all_label.clone())
                    .on_click(cx.listener(move |state, _, window, cx| {
                        state.dismiss(window, cx);
                        let _ = weak.update(cx, |_, cx| {
                            cx.emit(crate::features::session::SessionEvent::OpenScreen(
                                gentle_core::commands::Screen::Usage,
                            ))
                        });
                    }))
                    .into_any_element()
            },
        );
        Some(
            chip_popover(
                ChipPopoverOptions::new("plan-limits", IconName::Gauge, color, label)
                    .title(title)
                    .action(see_all),
                body,
            )
            .on_open_change(move |open, _, cx| {
                if *open {
                    let _ = weak_open.update(cx, |this, cx| this.subscription_seed(cx));
                }
            }),
        )
    }

    /// Ask for the subscription usage outside the render pass, at most once
    /// per [`PLAN_SEED_EVERY`] while the chip has nothing to show.
    fn ask_plan_usage(&self, cx: &mut Context<Self>) {
        // Asking a sleeping session starts its agent: this is the tab asking
        // on its own, so it waits for the session to be awake (`sleep.rs`).
        if !self.asks_on_its_own() {
            return;
        }
        let now = std::time::Instant::now();
        if self
            .plan_seed_asked
            .get()
            .is_some_and(|last| now.duration_since(last) < PLAN_SEED_EVERY)
        {
            return;
        }
        self.plan_seed_asked.set(Some(now));
        let weak = cx.entity().downgrade();
        cx.defer(move |cx| {
            let _ = weak.update(cx, |this, cx| this.subscription_seed(cx));
        });
    }

    /// A window the chip shows has reset (`reset_at`): ask for the usage
    /// again, outside the render pass, once per reset time. While another
    /// request is in flight the ask waits for a later frame; once it is sent,
    /// or the Shell cannot take it, that reset is settled.
    fn reask_plan_usage(&self, reset_at: i64, cx: &mut Context<Self>) {
        let settled = move |asked: Option<i64>| asked.is_some_and(|asked| asked >= reset_at);
        // Asking a sleeping session starts its agent (`sleep.rs`).
        if !self.asks_on_its_own() || settled(self.plan_reasked.get()) {
            return;
        }
        let weak = cx.entity().downgrade();
        cx.defer(move |cx| {
            let _ = weak.update(cx, |this, cx| {
                // It may have gone to sleep since the frame that asked.
                if this.asks_on_its_own()
                    && !settled(this.plan_reasked.get())
                    && this.subscription_reask(cx)
                {
                    this.plan_reasked.set(Some(reset_at));
                }
            });
        });
    }

    /// Keep the limit chips in step with time and the latest snapshot: drop
    /// the legacy notices that are over ([`prune_rate_limits`]) and keep one
    /// timer for the next reset ([`next_reset_at`]), so an idle tab redraws
    /// (and asks again) when a window resets. A newer reset time replaces the
    /// timer; with none ahead there is no timer.
    pub(in crate::features::session) fn sync_plan_limits(&mut self, cx: &mut Context<Self>) {
        let now = now_ms();
        let snapshot = self.subscription_snapshot(cx);
        if prune_rate_limits(&mut self.extension.rate_limits, &snapshot.providers, now) {
            cx.notify();
        }
        let next = next_reset_at(&snapshot.providers, &self.extension.rate_limits, now);
        if self.plan_reset_timer.as_ref().map(|(at, _)| *at) == next {
            return;
        }
        self.plan_reset_timer = next.map(|at| {
            // A little past the reset, so the frame it wakes sees it over.
            let wait = std::time::Duration::from_millis((at - now) as u64 + 250);
            let task = cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                let _ = this.update(cx, |this, cx| {
                    this.plan_reset_timer = None;
                    this.sync_plan_limits(cx);
                    cx.notify();
                });
            });
            (at, task)
        });
    }

    /// The legacy limit notices to show now ([`live_rate_limits`]): the
    /// activity line's limit chips and the composer read the same ones.
    pub(super) fn shown_rate_limits(&self, cx: &App) -> Vec<(&String, &RateLimit)> {
        if self.extension.rate_limits.is_empty() {
            return Vec::new();
        }
        let snapshot = self.subscription_snapshot(cx);
        live_rate_limits(&self.extension.rate_limits, &snapshot.providers, now_ms())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use pi_rpc::desktop_rpc::UsageWindow as RpcUsageWindow;
    use pi_rpc::desktop_rpc::{UsageLimit as RpcUsageLimit, UsageResetAt, UsageStatus};

    use gentle_core::usage::subscription::{LimitTone, limit_tone};

    use super::{
        PlanStatus, RpcProviderUsage, live_rate_limits, next_reset_at, plan_chip, prune_rate_limits,
    };
    use crate::features::session::view::live::RateLimit;

    const NOW: i64 = 1_762_400_000_000;

    fn window(label: &str, percent: f64, reset_at: UsageResetAt) -> RpcUsageWindow {
        window_with(label, percent, 18_000.0, reset_at)
    }

    fn window_with(
        label: &str,
        percent: f64,
        window_seconds: f64,
        reset_at: UsageResetAt,
    ) -> RpcUsageWindow {
        RpcUsageWindow {
            label: label.into(),
            used_percent: percent,
            window_seconds,
            reset_at,
            used: None,
            budget: None,
        }
    }

    fn limit(name: &str, windows: Vec<RpcUsageWindow>) -> RpcUsageLimit {
        RpcUsageLimit {
            name: name.into(),
            limit_reached: false,
            scope: None,
            windows,
        }
    }

    fn provider(
        id: &str,
        status: UsageStatus,
        plan: Option<&str>,
        fetched_at: Option<f64>,
        limits: Vec<RpcUsageLimit>,
    ) -> RpcProviderUsage {
        RpcProviderUsage {
            provider: id.into(),
            status,
            fetched_at,
            plan: plan.map(str::to_string),
            refresh: None,
            limits,
        }
    }

    fn notices(windows: &[(&str, u32)]) -> BTreeMap<String, RateLimit> {
        windows
            .iter()
            .map(|(window, percent)| {
                (
                    (*window).to_string(),
                    RateLimit {
                        percent: *percent,
                        text: format!("{percent}% used ({window})"),
                        received_at: NOW - 60_000,
                        reset_at: None,
                    },
                )
            })
            .collect()
    }

    /// A session spending only from `provider`.
    fn scope(provider: &str) -> Vec<String> {
        vec![provider.to_string()]
    }

    #[test]
    fn a_mixed_profile_lists_every_provider_most_pressing_first() {
        let providers = vec![
            provider(
                "anthropic",
                UsageStatus::Ok,
                Some("max"),
                Some(NOW as f64),
                vec![limit(
                    "claude",
                    vec![
                        window("5h", 24.0, UsageResetAt::Null),
                        window_with("week", 5.0, 604_800.0, UsageResetAt::Null),
                    ],
                )],
            ),
            // Reported, but the profile never routes there.
            provider(
                "nan",
                UsageStatus::Ok,
                None,
                None,
                vec![limit("glm", vec![window("4h", 97.0, UsageResetAt::Null)])],
            ),
            provider(
                "opencode-go",
                UsageStatus::Stale,
                None,
                None,
                vec![limit(
                    "go",
                    vec![
                        window("5h", 4.0, UsageResetAt::Null),
                        window_with("week", 11.0, 604_800.0, UsageResetAt::Null),
                        window_with("month", 31.0, 2_592_000.0, UsageResetAt::Null),
                    ],
                )],
            ),
        ];
        let mixed = ["claude-bridge".to_string(), "opencode-go".to_string()];
        let chip = plan_chip(&providers, false, false, &BTreeMap::new(), &mixed, 0, NOW)
            .expect("chip shown");
        assert_eq!(chip.percent, 31, "the trigger shows the most pressing");
        assert!(chip.rows.is_empty() && chip.plan.is_none());
        let entries: Vec<_> = chip
            .providers
            .iter()
            .map(|p| {
                (
                    p.title.as_str(),
                    p.row.label.as_str(),
                    p.row.percent,
                    p.status_line.clone(),
                )
            })
            .collect();
        assert_eq!(
            entries,
            [
                ("OpenCode Go", "month", 31, PlanStatus::Stale),
                (
                    "Anthropic · Claude · max",
                    "5-hour limit",
                    24,
                    PlanStatus::Updated("updated just now".into())
                ),
            ]
        );

        // The same profile while opencode-go has reported nothing: today's
        // single-provider chip, every Claude window.
        let chip = plan_chip(
            &providers[..2],
            false,
            false,
            &BTreeMap::new(),
            &mixed,
            0,
            NOW,
        )
        .expect("chip shown");
        assert!(chip.providers.is_empty());
        assert_eq!(chip.plan.as_deref(), Some("max"));
        assert_eq!(chip.rows.len(), 2);
        assert_eq!(chip.percent, 24);
    }

    #[test]
    fn the_current_model_provider_drives_the_chip() {
        // Claude windows, the model provider named `claude`.
        let providers = vec![provider(
            "claude",
            UsageStatus::Ok,
            Some("pro"),
            Some((NOW - 120_000) as f64),
            vec![limit(
                "prompts",
                vec![
                    window("5h", 42.0, UsageResetAt::Null),
                    window("week", 10.0, UsageResetAt::At(1_762_668_000_000.0)),
                ],
            )],
        )];
        let chip = plan_chip(
            &providers,
            false,
            false,
            &BTreeMap::new(),
            &scope("claude"),
            0,
            NOW,
        )
        .expect("chip shown");
        assert_eq!(chip.percent, 42, "the trigger shows the most-used window");
        assert_eq!(chip.plan.as_deref(), Some("pro"));
        assert_eq!(chip.rows.len(), 2, "most used first");
        assert_eq!(chip.rows[0].label, "5-hour limit");
        assert_eq!(chip.rows[0].reset, "");
        assert_eq!(chip.rows[1].label, "Weekly · all models");
        assert_eq!(chip.rows[1].percent, 10);
        assert_eq!(
            chip.rows[1].reset, "resets Sun 6:00 a.m.",
            "1_762_668_000_000 is Sunday 06:00 UTC"
        );
        assert_eq!(
            chip.status_line,
            Some(PlanStatus::Updated("updated 2m ago".into()))
        );
        assert_eq!(chip.fallback_line, None);
    }

    #[test]
    fn aliases_match_across_provider_names() {
        let providers = vec![provider(
            "codex",
            UsageStatus::Ok,
            None,
            None,
            vec![limit("codex", vec![window("5h", 12.0, UsageResetAt::Null)])],
        )];
        for model_provider in ["codex", "openai-codex"] {
            let chip = plan_chip(
                &providers,
                false,
                false,
                &BTreeMap::new(),
                &scope(model_provider),
                0,
                NOW,
            );
            assert!(chip.is_some(), "{model_provider} matches the codex account");
        }
        // `anthropic` matches a provider the wire names `claude`.
        let claude = vec![provider(
            "claude",
            UsageStatus::Ok,
            None,
            None,
            vec![limit(
                "prompts",
                vec![window("week", 5.0, UsageResetAt::Null)],
            )],
        )];
        assert!(
            plan_chip(
                &claude,
                false,
                false,
                &BTreeMap::new(),
                &scope("anthropic"),
                0,
                NOW
            )
            .is_some()
        );
        // A provider the model doesn't belong to never drives the chip.
        assert!(
            plan_chip(
                &providers,
                false,
                false,
                &BTreeMap::new(),
                &scope("nan"),
                0,
                NOW
            )
            .is_none()
        );
        assert!(plan_chip(&providers, false, false, &BTreeMap::new(), &[], 0, NOW).is_none());
        // An unknown model provider has no subscription windows to match.
        assert!(
            plan_chip(
                &providers,
                false,
                false,
                &BTreeMap::new(),
                &scope("deepseek"),
                0,
                NOW
            )
            .is_none()
        );
    }

    #[test]
    fn statuses_and_stale_data_are_shown_honestly() {
        let windows = vec![limit(
            "prompts",
            vec![window("5h", 42.0, UsageResetAt::Null)],
        )];
        let stale = provider("claude", UsageStatus::Stale, None, None, windows.clone());
        let chip = plan_chip(
            &[stale],
            false,
            false,
            &BTreeMap::new(),
            &scope("claude"),
            0,
            NOW,
        )
        .unwrap();
        assert_eq!(chip.status_line, Some(PlanStatus::Stale));
        assert_eq!(chip.rows.len(), 1, "last good windows still show");

        let pending = provider("claude", UsageStatus::Pending, None, None, windows.clone());
        let chip = plan_chip(
            &[pending],
            false,
            false,
            &BTreeMap::new(),
            &scope("claude"),
            0,
            NOW,
        )
        .unwrap();
        assert_eq!(chip.status_line, Some(PlanStatus::Updating));

        let failed = provider("claude", UsageStatus::Failed, None, None, windows.clone());
        let chip = plan_chip(
            &[failed],
            false,
            false,
            &BTreeMap::new(),
            &scope("claude"),
            0,
            NOW,
        )
        .unwrap();
        assert_eq!(chip.status_line, Some(PlanStatus::Failed));

        // No windows reported at all: no chip, the notices decide.
        let empty = provider("claude", UsageStatus::Ok, None, None, Vec::new());
        assert!(
            plan_chip(
                &[empty],
                false,
                false,
                &BTreeMap::new(),
                &scope("claude"),
                0,
                NOW
            )
            .is_none()
        );
    }

    #[test]
    fn rows_read_shortest_first_while_the_trigger_keeps_the_most_used() {
        // The weekly window is the one about to bite, the 5-hour one, not.
        let providers = vec![provider(
            "claude",
            UsageStatus::Ok,
            None,
            None,
            vec![limit(
                "prompts",
                vec![
                    window_with("week", 90.0, 604_800.0, UsageResetAt::Null),
                    window_with("5h", 42.0, 18_000.0, UsageResetAt::Null),
                ],
            )],
        )];
        let chip = plan_chip(
            &providers,
            false,
            false,
            &BTreeMap::new(),
            &scope("claude"),
            0,
            NOW,
        )
        .expect("chip shown");
        assert_eq!(
            chip.percent, 90,
            "the trigger still shows the most-used window"
        );
        assert_eq!(
            chip.rows[0].label, "5-hour limit",
            "the 5-hour row comes first"
        );
        assert_eq!(chip.rows[0].percent, 42);
        assert_eq!(chip.rows[1].label, "Weekly · all models");
        assert_eq!(chip.rows[1].percent, 90);
    }

    #[test]
    fn legacy_notices_keep_the_chip_with_one_honest_line() {
        let notices = notices(&[("seven_day", 57), ("five_hour", 33)]);
        // An older Shell: the popover says what it needs instead of rows.
        let chip = plan_chip(&[], true, false, &notices, &scope("claude"), 0, NOW).unwrap();
        assert_eq!(chip.percent, 57, "the highest notice drives the label");
        assert!(chip.rows.is_empty(), "notices never become popover rows");
        assert_eq!(chip.status_line, None);
        assert_eq!(chip.fallback_line, Some(super::LEGACY_KEY));

        // A Shell that offers the methods but has not reported windows yet.
        let chip = plan_chip(&[], false, false, &notices, &scope("claude"), 0, NOW).unwrap();
        assert_eq!(chip.fallback_line, Some(super::NO_DATA_KEY));

        // Nothing reports plan usage at all: hidden.
        assert!(
            plan_chip(
                &[],
                false,
                false,
                &BTreeMap::new(),
                &scope("claude"),
                0,
                NOW
            )
            .is_none()
        );
    }

    #[test]
    fn a_window_past_its_reset_reads_as_available() {
        // The 5-hour window hit 100% and has since reset; the week is at 30%.
        let claude = |reset_at: f64| {
            vec![provider(
                "claude",
                UsageStatus::Ok,
                None,
                Some(NOW as f64),
                vec![limit(
                    "prompts",
                    vec![
                        window("5h", 100.0, UsageResetAt::At(reset_at)),
                        window_with("week", 30.0, 604_800.0, UsageResetAt::Null),
                    ],
                )],
            )]
        };
        let show = |providers: &[RpcProviderUsage]| {
            plan_chip(
                providers,
                false,
                false,
                &BTreeMap::new(),
                &scope("claude"),
                0,
                NOW,
            )
            .expect("chip shown")
        };
        for reset_at in [NOW - 1, NOW] {
            let chip = show(&claude(reset_at as f64));
            assert_eq!(chip.percent, 30, "the live week drives the trigger");
            assert_eq!(limit_tone(chip.percent as f64), LimitTone::Calm);
            assert_eq!(chip.rows[0].label, "5-hour limit");
            assert_eq!(chip.rows[0].percent, 0, "the ended window is available");
            assert_eq!(chip.rows[0].reset, "");
            assert_eq!(chip.expired_reset, Some(reset_at), "it asks again once");
        }
        // Until its reset time the window still counts.
        let chip = show(&claude((NOW + 1) as f64));
        assert_eq!(chip.percent, 100);
        assert_eq!(limit_tone(chip.percent as f64), LimitTone::Danger);
        assert_eq!(chip.expired_reset, None);
    }

    #[test]
    fn legacy_notices_past_their_reset_are_gone() {
        let mut notices = notices(&[("five_hour", 97), ("seven_day", 57)]);
        notices.get_mut("five_hour").unwrap().reset_at = Some(NOW);
        let live: Vec<&str> = live_rate_limits(&notices, &[], NOW)
            .into_iter()
            .map(|(window, _)| window.as_str())
            .collect();
        assert_eq!(live, ["seven_day"]);
        let chip = plan_chip(&[], true, false, &notices, &scope("claude"), 0, NOW).unwrap();
        assert_eq!(chip.percent, 57, "the reset notice no longer drives it");

        // Before its reset it still shows.
        notices.get_mut("five_hour").unwrap().reset_at = Some(NOW + 1);
        assert_eq!(live_rate_limits(&notices, &[], NOW).len(), 2);

        // Every notice over: the chip hides.
        notices.get_mut("five_hour").unwrap().reset_at = Some(NOW - 1);
        notices.get_mut("seven_day").unwrap().reset_at = Some(NOW - 1);
        assert!(plan_chip(&[], true, false, &notices, &scope("claude"), 0, NOW).is_none());
    }

    #[test]
    fn a_newer_calm_claude_snapshot_clears_the_legacy_notice() {
        let notices = notices(&[("five_hour", 97), ("seven_day", 57)]);
        let claude = |fetched_at: Option<f64>, percent: f64| {
            vec![provider(
                "claude",
                UsageStatus::Ok,
                None,
                fetched_at,
                vec![limit(
                    "prompts",
                    vec![window("5h", percent, UsageResetAt::Null)],
                )],
            )]
        };
        let live = |providers: &[RpcProviderUsage]| -> Vec<String> {
            live_rate_limits(&notices, providers, NOW)
                .into_iter()
                .map(|(window, _)| window.clone())
                .collect()
        };
        // Fetched after the notices, 5h back under the threshold.
        assert_eq!(live(&claude(Some(NOW as f64), 12.0)), ["seven_day"]);
        // Still high, older than the notices, or with no fetched time: kept.
        assert_eq!(live(&claude(Some(NOW as f64), 96.0)).len(), 2);
        assert_eq!(live(&claude(Some((NOW - 120_000) as f64), 12.0)).len(), 2);
        assert_eq!(live(&claude(None, 12.0)).len(), 2);
    }

    #[test]
    fn a_cleared_legacy_notice_does_not_come_back() {
        let mut notices = notices(&[("five_hour", 97), ("seven_day", 57)]);
        notices.get_mut("seven_day").unwrap().reset_at = Some(NOW - 1);
        let claude = |fetched_at: i64, percent: f64| {
            vec![provider(
                "claude",
                UsageStatus::Ok,
                None,
                Some(fetched_at as f64),
                vec![limit(
                    "prompts",
                    vec![window("5h", percent, UsageResetAt::Null)],
                )],
            )]
        };
        // A newer calm snapshot clears the 5-hour notice; the week is over.
        assert!(prune_rate_limits(&mut notices, &claude(NOW, 20.0), NOW));
        assert!(notices.is_empty());
        // A later snapshot above the threshold but below the old 97% never
        // brings the old notice back.
        let later = claude(NOW + 60_000, 85.0);
        assert!(!prune_rate_limits(&mut notices, &later, NOW + 60_000));
        assert!(live_rate_limits(&notices, &later, NOW + 60_000).is_empty());
        assert!(
            plan_chip(&[], true, false, &notices, &scope("claude"), 0, NOW).is_none(),
            "no 97% from a cleared notice"
        );

        // A still-live notice stays, and nothing changes.
        let mut live = notices_with_reset(Some(NOW + 1));
        assert!(!prune_rate_limits(&mut live, &claude(NOW, 96.0), NOW));
        assert_eq!(live.len(), 1);
    }

    fn notices_with_reset(reset_at: Option<i64>) -> BTreeMap<String, RateLimit> {
        let mut notices = notices(&[("five_hour", 97)]);
        notices.get_mut("five_hour").unwrap().reset_at = reset_at;
        notices
    }

    #[test]
    fn the_next_reset_is_the_earliest_one_still_ahead() {
        let claude = |resets: [UsageResetAt; 2]| {
            let [short, week] = resets;
            vec![provider(
                "claude",
                UsageStatus::Ok,
                None,
                Some(NOW as f64),
                vec![limit(
                    "prompts",
                    vec![
                        window("5h", 40.0, short),
                        window_with("week", 30.0, 604_800.0, week),
                    ],
                )],
            )]
        };
        let none = BTreeMap::new();
        // The structured windows: the earliest future one, past ones skipped.
        let both = claude([
            UsageResetAt::At((NOW + 3_600_000) as f64),
            UsageResetAt::At((NOW + 86_400_000) as f64),
        ]);
        assert_eq!(next_reset_at(&both, &none, NOW), Some(NOW + 3_600_000));
        let past = claude([
            UsageResetAt::At((NOW - 1) as f64),
            UsageResetAt::At((NOW + 86_400_000) as f64),
        ]);
        assert_eq!(next_reset_at(&past, &none, NOW), Some(NOW + 86_400_000));
        let unknown = claude([UsageResetAt::Null, UsageResetAt::Null]);
        assert_eq!(next_reset_at(&unknown, &none, NOW), None);
        // A legacy notice's reset counts too, when it comes first.
        let soon = notices_with_reset(Some(NOW + 60_000));
        assert_eq!(next_reset_at(&both, &soon, NOW), Some(NOW + 60_000));
        assert_eq!(next_reset_at(&[], &soon, NOW), Some(NOW + 60_000));
        assert_eq!(
            next_reset_at(&[], &notices_with_reset(Some(NOW)), NOW),
            None,
            "a reset already here is not ahead"
        );
        assert_eq!(next_reset_at(&[], &notices_with_reset(None), NOW), None);
    }

    #[test]
    fn the_legacy_limit_chips_hide_the_chip() {
        // The activity line already shows "7d 57%" and "5h 33%": the chip
        // would duplicate the only number a legacy snapshot has, so it hides.
        let notices = notices(&[("seven_day", 57), ("five_hour", 33)]);
        assert!(plan_chip(&[], true, true, &notices, &scope("claude"), 0, NOW).is_none());

        // With structured windows the chip stands on its own data, whatever
        // the legacy chips show.
        let providers = vec![provider(
            "claude",
            UsageStatus::Ok,
            None,
            None,
            vec![limit(
                "prompts",
                vec![window("5h", 42.0, UsageResetAt::Null)],
            )],
        )];
        let chip = plan_chip(&providers, false, true, &notices, &scope("claude"), 0, NOW)
            .expect("structured windows keep the chip");
        assert_eq!(chip.percent, 42);
        assert_eq!(chip.fallback_line, None);
    }
}
