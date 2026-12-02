//! Page composition for Configuration.
//!
//! Navigation selects a category; each page owns its content composition.
//! Interactive state, subscriptions and persistence continue to be handled by
//! the existing feature modules until their ownership can be migrated safely.

mod about;
mod agents;
mod appearance;
mod devices;
mod extensions;
mod general;
mod hotkeys;
mod integrations;
mod keyboard;
mod models;
mod notifications;
mod remote_access;
mod updates;

use super::{SettingsView, navigation::SettingsPage, snapshot::Snapshot};
use crate::shared::ui;
use gpui_kit::*;

impl SettingsView {
    /// The Keyboard page needs no configuration snapshot, so `/hotkeys`
    /// shows it while the rest of Configuration is still being read.
    pub(super) fn render_keyboard(&self, cx: &mut Context<Self>) -> AnyElement {
        ui::appear("settings-content", keyboard::render(self, cx).p_4()).into_any_element()
    }

    /// Remote access needs no configuration snapshot either.
    pub(super) fn render_remote_access(&self, cx: &mut Context<Self>) -> AnyElement {
        ui::appear("settings-content", remote_access::render(self, cx).p_4()).into_any_element()
    }

    pub(super) fn render_page(
        &self,
        page: SettingsPage,
        snapshot: &Snapshot,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // Exhaustive dispatch keeps the category and its page in sync.
        // Only the selected page renders, so existing async actions remain
        // scoped to the selected configuration section.
        let sections: Div = match page {
            SettingsPage::General => general::render(self, snapshot, cx),
            SettingsPage::Appearance => appearance::render(self, snapshot, cx),
            SettingsPage::Keyboard => keyboard::render(self, cx),
            SettingsPage::Agents => agents::render(self, snapshot, cx),
            SettingsPage::Models => models::render(self, snapshot, cx),
            SettingsPage::Devices => devices::render(self, cx),
            SettingsPage::Integrations => integrations::render(self, snapshot, cx),
            SettingsPage::RemoteAccess => remote_access::render(self, cx),
            SettingsPage::Notifications => notifications::render(self, cx),
            SettingsPage::Updates => updates::render(self, snapshot, cx),
            SettingsPage::Extensions => extensions::render(self, snapshot, cx),
            SettingsPage::About => about::render(),
        };
        ui::appear("settings-content", sections.p_4()).into_any_element()
    }
}
