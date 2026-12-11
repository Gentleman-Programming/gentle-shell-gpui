//! The usage screen: header with the tab toggle, scrolling body, refresh
//! footer, and the pieces the tabs share.

use crate::shared::button::ActionButton;
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::credentials::CardState;
use super::{StatsSource, StatsState, Tab, UsageEvent, UsageState, UsageView};
use crate::shared::ui::ScrollArea as _;
use crate::shared::{language, ui};

mod session;
mod stats;
pub(crate) mod subscription;

/// A colored note line with an optional leading icon.
fn status_line(color: Hsla, icon: Option<IconName>, text: impl Into<SharedString>) -> Div {
    h_flex()
        .gap_2()
        .min_w_0()
        .text_xs()
        .text_color(color)
        .when_some(icon, |d, icon| {
            d.child(Icon::new(icon).xsmall().flex_shrink_0())
        })
        .child(div().min_w_0().child(text.into()))
}

impl Render for UsageView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match self.tab {
            Tab::Usage => self.render_usage(cx),
            Tab::Stats => self.render_stats(cx),
            Tab::Session => self.render_session(cx),
        };
        let busy = match self.tab {
            Tab::Usage => {
                matches!(self.usage, UsageState::Loading)
                    || matches!(&self.usage, UsageState::Loaded { cards, .. } if cards.iter().any(|c| c.state == CardState::Loading))
            }
            Tab::Stats => matches!(self.stats, StatsState::Loading),
            Tab::Session => false,
        };
        let (subtitle, status) = match self.tab {
            Tab::Usage => (
                language::text(cx, "usage.subtitle.subscription"),
                match &self.usage {
                    UsageState::Loaded { cards, .. } => format!(
                        "{} {}",
                        cards.len(),
                        language::text(
                            cx,
                            if cards.len() == 1 {
                                "usage.status.providers.one"
                            } else {
                                "usage.status.providers.other"
                            }
                        )
                    ),
                    _ => String::new(),
                },
            ),
            Tab::Stats => (
                language::text(cx, "usage.subtitle.stats"),
                match &self.stats {
                    StatsState::Loaded {
                        source: StatsSource::Files { data, .. },
                        ..
                    } => format!(
                        "{} {}",
                        data.files,
                        language::text(
                            cx,
                            if data.files == 1 {
                                "usage.status.session_files.one"
                            } else {
                                "usage.status.session_files.other"
                            }
                        )
                    ),
                    StatsState::Loaded {
                        source: StatsSource::Shell { .. },
                        ..
                    } => language::text(cx, "usage.status.from_shell"),
                    _ => String::new(),
                },
            ),
            Tab::Session => (
                language::text(cx, "usage.subtitle.session"),
                if self.figures.is_some() {
                    language::text(cx, "usage.status.live")
                } else {
                    String::new()
                },
            ),
        };
        let tabs = [
            (IconName::Zap, language::text(cx, "usage.tab.subscription")),
            (IconName::ChartPie, language::text(cx, "usage.tab.stats")),
            (IconName::Activity, language::text(cx, "usage.tab.session")),
        ];
        const TABS: [Tab; 3] = [Tab::Usage, Tab::Stats, Tab::Session];
        // The Session tab is live: there is nothing to ask again, and with
        // no figures the footer would be an empty bar.
        let refreshes = self.tab != Tab::Session;
        let footer = refreshes || !status.is_empty();
        let (backdrop, panel) = ui::workspace_screen(Some(760.));
        backdrop.occlude().child(ui::pop_in(
            "usage-screen",
            panel
                .w_full()
                .max_w(rems(760. / 16.))
                .child(
                    ui::screen_header()
                        .child(Icon::new(IconName::Gauge).small().text_color(ui::muted()))
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_base()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(ui::fg())
                                .child(language::text(cx, "usage.title")),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .text_color(ui::muted())
                                .child(subtitle),
                        )
                        .child(
                            ui::segmented_icons(
                                "usage-tab",
                                &tabs,
                                TABS.iter().position(|tab| *tab == self.tab),
                                cx.listener(|this, index: &usize, _, cx| {
                                    this.set_tab(TABS[*index], cx)
                                }),
                            )
                            .flex_shrink_0(),
                        )
                        .child(
                            ActionButton::new("usage-close")
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::X))
                                .on_click(cx.listener(|_, _, _, cx| cx.emit(UsageEvent::Close))),
                        ),
                )
                .child(
                    div()
                        .id("usage-body")
                        .flex_1()
                        .min_h_0()
                        .scroll_y()
                        .p_4()
                        .child(body),
                )
                .when(footer, |d| {
                    d.child(
                        h_flex()
                            .px_4()
                            .py_3()
                            .gap_2()
                            .border_t_1()
                            .border_color(ui::border())
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_xs()
                                    .text_color(ui::faint())
                                    .child(status),
                            )
                            .when(refreshes, |d| {
                                d.child(
                                    ActionButton::new("usage-refresh")
                                        .primary()
                                        .small()
                                        .icon(Icon::new(IconName::RefreshCw))
                                        .label(language::text(cx, "usage.refresh"))
                                        .loading(busy)
                                        .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                                )
                            }),
                    )
                }),
        ))
    }
}
