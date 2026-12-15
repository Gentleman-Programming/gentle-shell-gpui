//! The stats screen (`SettingsView.swift`), in the card in place of the round:
//! Settings, Collections, History and Analysis, a file each.
//!
//! What the tabs show of the whole history is worked out here, when the
//! screen opens and when its tab changes, never while drawing: a hover
//! redraws from these numbers. A round only ends with the screen closed, so
//! opening it is also what follows every round.

mod analysis;
mod collections;
mod history;
mod settings;

use std::collections::BTreeMap;

use gentle_core::typer::{Achievement, Lang, Message, record};
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::parts::{key_hint, label, pt};
use super::{TyperView, day_of, now};
use crate::shared::{language, ui};

/// The tab's side padding, in points.
const PADDING: f32 = 28.;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Tab {
    Settings,
    Collections,
    History,
    Analysis,
}

const TABS: [(Tab, IconName, &str, &str); 4] = [
    (
        Tab::Settings,
        IconName::Keyboard,
        "typer.stats.tab.settings",
        "typer-tab-settings",
    ),
    (
        Tab::Collections,
        IconName::BookOpen,
        "typer.stats.tab.collections",
        "typer-tab-collections",
    ),
    (
        Tab::History,
        IconName::ChartColumn,
        "typer.stats.tab.history",
        "typer-tab-history",
    ),
    (
        Tab::Analysis,
        IconName::Lightbulb,
        "typer.stats.tab.analysis",
        "typer-tab-analysis",
    ),
];

pub(super) struct Stats {
    pub(super) tab: Tab,
    /// History: the bar clicked, as an index into the last 20 rounds; None is the latest one.
    pub(super) bar: Option<usize>,
    /// History: the calendar day under the mouse and the clicked one, as indexes from the calendar's first day.
    pub(super) hovered: Option<usize>,
    pub(super) pinned: Option<usize>,
    /// Analysis: the keycaps show time instead of misses.
    pub(super) speed: bool,
    /// Analysis: the tip in front.
    pub(super) tip: usize,

    // Worked out by `refresh_stats`.
    today: i64,
    streak: usize,
    best_streak: usize,
    per_day: BTreeMap<i64, usize>,
    /// The rounds of each calendar day for the week count it was last drawn with.
    pub(super) calendar: (usize, Vec<usize>),
    achievements: Vec<(Achievement, Option<i64>)>,
    recent: Vec<f64>,
    /// The best WPM in Spanish and in English.
    records: [Option<f64>; 2],
    mean_accuracy: f64,
    pub(super) tips: Vec<Message>,
}

impl TyperView {
    pub(super) fn open_stats(&mut self, cx: &mut Context<Self>) {
        self.session.close_picker();
        self.stats = Some(Stats {
            tab: Tab::Settings,
            bar: None,
            hovered: None,
            pinned: None,
            speed: false,
            tip: 0,
            today: 0,
            streak: 0,
            best_streak: 0,
            per_day: BTreeMap::new(),
            calendar: (0, Vec::new()),
            achievements: Vec::new(),
            recent: Vec::new(),
            records: [None; 2],
            mean_accuracy: 0.,
            tips: Vec::new(),
        });
        self.refresh_stats();
        self.changed(cx);
    }

    pub(super) fn close_stats(&mut self, cx: &mut Context<Self>) {
        self.stats = None;
        self.changed(cx);
    }

    pub(super) fn show_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        let Some(stats) = &mut self.stats else {
            return;
        };
        stats.tab = tab;
        if tab == Tab::Collections {
            // Like the picker: the folder is read again each time its list opens.
            self.import_note = None;
            self.store
                .reload_collections(&mut self.session, &Self::name(cx));
        }
        self.refresh_stats();
        self.changed(cx);
    }

    /// Walks the history and the key stats once for everything the tabs show.
    pub(super) fn refresh_stats(&mut self) {
        let Some(stats) = &mut self.stats else {
            return;
        };
        let session = &self.session;
        let rounds = session.rounds();
        let seconds = now() as i64;
        stats.today = day_of(seconds);
        stats.streak = session.streak(&day_of, seconds);
        stats.best_streak = session.best_streak(&day_of);
        stats.per_day = session.rounds_per_day(&day_of);
        stats.calendar = (0, Vec::new());
        stats.achievements = session.achievements(&day_of);
        stats.recent = session.recent_wpms();
        stats.records = [Lang::Es, Lang::En].map(|lang| record(rounds, lang));
        stats.mean_accuracy =
            rounds.iter().map(|round| round.accuracy).sum::<f64>() / rounds.len().max(1) as f64;
        stats.tips = session.stats().tips().into_iter().take(4).collect();
        stats.tip = stats.tip.min(stats.tips.len().saturating_sub(1));
        // Another day or another history: what was picked on the old one is gone.
        stats.bar = stats.bar.filter(|bar| *bar < stats.recent.len());
        stats.hovered = None;
        stats.pinned = None;
    }

    pub(super) fn render_stats(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let tab = self.stats.as_ref().map_or(Tab::Settings, |stats| stats.tab);
        let text = |key| language::text(cx, key);
        let title = TABS
            .iter()
            .find(|(option, ..)| *option == tab)
            .map_or(String::new(), |(_, _, title, _)| text(title));
        let buttons = TABS.map(|(option, icon, title, id)| {
            let selected = option == tab;
            div()
                .id(id)
                .debug_selector(move || id.into())
                .flex()
                .flex_col()
                .items_center()
                .flex_1()
                .min_w_0()
                .max_w(pt(84.))
                .gap(pt(4.))
                .py(pt(6.))
                .rounded(pt(8.))
                .cursor_pointer()
                .text_size(pt(11.))
                .map(|button| {
                    if selected {
                        button
                            .bg(ui::accent().opacity(0.18))
                            .text_color(ui::accent())
                            .font_weight(FontWeight::BOLD)
                    } else {
                        button
                            .text_color(ui::muted())
                            .hover(|style| style.bg(ui::accent().opacity(0.15)))
                    }
                })
                .child(h_flex().h(pt(22.)).child(Icon::new(icon).size(pt(18.))))
                .child(div().max_w_full().truncate().child(text(title)))
                .on_click(cx.listener(move |this, _, _, cx| this.show_tab(option, cx)))
        });
        let back = text("typer.hint.back");
        let body = match tab {
            Tab::Settings => self.render_settings(cx).into_any_element(),
            Tab::Collections => self.render_collections(cx).into_any_element(),
            Tab::History => self.render_history(window, cx).into_any_element(),
            Tab::Analysis => self.render_analysis(window, cx).into_any_element(),
        };
        div()
            .debug_selector(|| "typer-stats".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            // The reference's line spacing: at GPUI's own, taller, the Analysis tab would not fit its card.
            .line_height(relative(1.3))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .gap(pt(10.))
                    .px(pt(12.))
                    .pb(pt(8.))
                    .border_b_1()
                    .border_color(ui::border())
                    .child(
                        // The tab's name in the middle; the way back keeps its place at the end.
                        h_flex()
                            .relative()
                            .justify_center()
                            .h(pt(24.))
                            .child(label(&title))
                            .child(
                                key_hint("Esc", back)
                                    .id("typer-stats-back")
                                    .debug_selector(|| "typer-stats-back".into())
                                    .absolute()
                                    .right(pt(4.))
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, _, cx| this.close_stats(cx))),
                            ),
                    )
                    .child(h_flex().justify_center().gap(pt(6.)).children(buttons)),
            )
            .child(
                div()
                    .id(("typer-stats-body", tab as usize))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(pt(PADDING))
                    .pb(pt(24.))
                    .child(body),
            )
    }
}

/// A section's heading: mono, uppercase, letter-spaced, muted.
fn section(text: &str) -> Div {
    label(text)
        .pt(pt(22.))
        .pb(pt(10.))
        .text_size(ui::code_rems(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(ui::muted())
}

/// Text that does something on a click.
fn link(id: &'static str, title: String) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .flex_none()
        .cursor_pointer()
        .text_size(pt(12.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(ui::accent())
        .hover(|style| style.text_color(ui::danger()))
        .child(title)
}

/// "87%".
fn percent(share: f64) -> String {
    format!("{}%", (share * 100.).round() as i64)
}
