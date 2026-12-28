//! Integrations' MCP servers, Maestro and panel providers pages (Maestro
//! with a way to the devices it tests on). Music and Tower are single
//! sections.

use crate::shared::button::ActionButton;
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::super::{
    SettingsView,
    layout::{Tone, note, row, section, status_row},
    navigation::SettingsPage,
    snapshot::Snapshot,
};
use crate::shared::language;

pub(super) fn mcp(snapshot: &Snapshot, cx: &mut Context<SettingsView>) -> Div {
    section(
        IconName::Bot,
        language::text(cx, "settings.integrations.mcp.section"),
    )
    .child(row(
        language::text(cx, "settings.integrations.mcp.configured"),
        if snapshot.mcp_servers.is_empty() {
            "—".into()
        } else {
            snapshot.mcp_servers.join(", ")
        },
    ))
    .child(div().pt_2().child(note(
        Tone::Info,
        language::text(cx, "settings.integrations.mcp.note"),
    )))
}

pub(super) fn maestro(view: &SettingsView, cx: &mut Context<SettingsView>) -> Div {
    v_flex().gap_3().child(view.maestro_section(cx)).child(
        h_flex().child(
            ActionButton::new("integrations-device-settings")
                .secondary()
                .small()
                .icon(Icon::new(IconName::Smartphone))
                .label(language::text(cx, "settings.integrations.devices"))
                .on_click(
                    cx.listener(|this, _, _, cx| {
                        this.navigate_to(SettingsPage::DevicesDevices, cx)
                    }),
                ),
        ),
    )
}

/// The panel providers `settings.json` names and where each is: read-only,
/// as they are read once at launch.
pub(super) fn panels(cx: &mut Context<SettingsView>) -> Div {
    let providers = crate::features::panel_providers::providers(cx);
    let rows: Vec<_> = providers
        .map(|providers| {
            providers
                .read(cx)
                .list()
                .iter()
                .map(|provider| {
                    use crate::features::panel_providers::State;
                    let tone = match provider.state() {
                        State::Running => Tone::Success,
                        State::Failed(_) => Tone::Danger,
                        State::Starting | State::Restarting => Tone::Info,
                    };
                    let mut value = format!(
                        "{} · {}",
                        language::text(cx, provider.state().label_key()),
                        provider.command_line()
                    );
                    if let State::Failed(Some(reason)) = provider.state() {
                        value = format!("{value}\n{reason}");
                    }
                    let row = format!("panel-provider-row-{}", provider.id());
                    let state = format!(
                        "panel-provider-row-{}:{}",
                        provider.id(),
                        provider.state().label_key()
                    );
                    div()
                        .debug_selector(move || row)
                        .child(div().debug_selector(move || state).child(status_row(
                            provider.id().to_string(),
                            tone,
                            value,
                        )))
                        .into_any_element()
                })
                .collect()
        })
        .unwrap_or_default();
    let empty = rows.is_empty();
    section(
        IconName::Puzzle,
        language::text(cx, "settings.integrations.panels.section"),
    )
    .children(rows)
    .when(empty, |d| {
        d.child(row(
            language::text(cx, "settings.integrations.panels.configured"),
            language::text(cx, "settings.integrations.panels.none"),
        ))
    })
    .child(div().pt_2().child(note(
        Tone::Info,
        language::text(cx, "settings.integrations.panels.note"),
    )))
}

#[cfg(all(test, unix))]
mod tests {
    use gpui_kit::TestAppContext;

    use super::super::super::navigation::SettingsPage;
    use crate::features::panel_providers::tests::{settle, sh, start};

    /// S10: Integrations lists every provider, read-only, with its state.
    #[gpui_kit::test]
    fn panel_providers_are_listed_with_their_state(cx: &mut TestAppContext) {
        use crate::features::workspace::{isolate_test_homes, settings_capture_window};
        if isolate_test_homes(
            "features::settings::pages::integrations::tests::panel_providers_are_listed_with_their_state",
        ) {
            return;
        }
        let line =
            r#"{"type":"panel","schema":"gentle-shell.panel/v1","title":"Rune","sections":[]}"#;
        let providers = start(
            cx,
            vec![
                sh(
                    "rune",
                    &format!("echo '{line}'; exec /bin/cat >/dev/null"),
                    "/".as_ref(),
                ),
                sh("idle", "exec /bin/cat >/dev/null", "/".as_ref()),
            ],
        );
        settle(&providers, cx, "rune running", |p| {
            p.list()[0].accepts_actions()
        });
        let (settings, mut cx) = settings_capture_window(cx);
        cx.update(|_, cx| {
            settings.update(cx, |this, cx| {
                this.page = SettingsPage::IntegrationsPanels;
                cx.notify();
            })
        });
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        for (selector, shown) in [
            (
                "panel-provider-row-rune:panel_providers.state.running",
                true,
            ),
            (
                "panel-provider-row-idle:panel_providers.state.starting",
                true,
            ),
            (
                "panel-provider-row-idle:panel_providers.state.running",
                false,
            ),
        ] {
            assert_eq!(cx.debug_bounds(selector).is_some(), shown, "{selector}");
        }
        let rune = cx.debug_bounds("panel-provider-row-rune").unwrap();
        let idle = cx.debug_bounds("panel-provider-row-idle").unwrap();
        assert!(rune.top() < idle.top(), "in config order");
        providers.update(&mut cx, |p, _| p.quit());
    }
}
