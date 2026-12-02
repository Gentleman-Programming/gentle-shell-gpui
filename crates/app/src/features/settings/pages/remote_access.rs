//! Remote access: this machine as a host, pairing a device and the devices
//! paired with it, and the machines this computer reaches.

use gpui_kit::component::v_flex;
use gpui_kit::*;

use super::super::SettingsView;

pub(super) fn render(view: &SettingsView, cx: &mut Context<SettingsView>) -> Div {
    v_flex()
        .gap_3()
        .child(view.remote_host_section(cx))
        .child(view.remote_pairing_section(cx))
        .child(view.remote_devices_section(cx))
        .child(view.remote_machines_section(cx))
}
