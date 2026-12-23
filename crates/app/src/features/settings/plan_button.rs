//! The composer's usage button for Configuration → Appearance: which limit
//! it shows and whether it names it. The choice lives in
//! `session::plan_button`.

use gentle_core::usage::subscription::PlanChipWindow;
use gpui_kit::*;

use super::SettingsView;
use super::layout::{setting, switch};
use crate::features::session::plan_button;
use crate::shared::{language, ui};

/// What each choice is called, as the catalog key of its label.
fn label_key(window: PlanChipWindow) -> &'static str {
    match window {
        PlanChipWindow::MostUsed => "settings.appearance.composer.limit_most_used",
        PlanChipWindow::FiveHour => "settings.appearance.composer.limit_five_hour",
        PlanChipWindow::Weekly => "settings.appearance.composer.limit_weekly",
    }
}

impl SettingsView {
    /// Which limit the usage button shows.
    pub(super) fn plan_button_limit_row(&self, cx: &mut Context<Self>) -> Div {
        let current = plan_button::window(cx);
        let selected = PlanChipWindow::ALL.iter().position(|w| *w == current);
        let labels: Vec<String> = PlanChipWindow::ALL
            .iter()
            .map(|window| language::text(cx, label_key(*window)))
            .collect();
        let title = language::text(cx, "settings.appearance.composer.limit");
        setting(
            title.clone(),
            Some(language::text(cx, "settings.appearance.composer.limit_hint").into()),
            ui::segmented(
                "plan-button-limit",
                title,
                &labels,
                selected,
                cx.listener(|_, index: &usize, _, cx| {
                    plan_button::set_window(PlanChipWindow::ALL[*index], cx);
                    cx.notify();
                }),
            ),
        )
    }

    /// Whether the button names the limit beside its percent.
    pub(super) fn plan_button_name_row(&self, cx: &mut Context<Self>) -> Div {
        setting(
            language::text(cx, "settings.appearance.composer.limit_name"),
            Some(language::text(cx, "settings.appearance.composer.limit_name_hint").into()),
            switch(
                "plan-button-limit-name",
                plan_button::show_name(cx),
                cx.listener(|_, on: &bool, _, cx| {
                    plan_button::set_show_name(*on, cx);
                    cx.notify();
                }),
            ),
        )
    }
}
