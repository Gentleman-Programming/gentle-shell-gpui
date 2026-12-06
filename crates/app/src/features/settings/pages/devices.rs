//! Devices' own page: device permissions and runtime prerequisites, with a
//! way to Maestro, which lives in Integrations. The browser is a page of
//! its own.

use crate::shared::button::ActionButton;
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, h_flex, v_flex};
use gpui_kit::*;

use super::super::{SettingsView, navigation::SettingsPage};
use crate::shared::language;

pub(super) fn devices(view: &SettingsView, cx: &mut Context<SettingsView>) -> Div {
    v_flex().gap_3().child(view.devices_section(cx)).child(
        h_flex().child(
            ActionButton::new("devices-maestro-settings")
                .secondary()
                .small()
                .icon(Icon::new(IconName::ArrowUpRight))
                .label(language::text(cx, "settings.devices.configure_maestro"))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.navigate_to(SettingsPage::IntegrationsMaestro, cx)
                })),
        ),
    )
}
