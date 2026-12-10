//! The Keep awake section: whether the app holds an OS sleep inhibitor
//! while local agents are working (`features::keep_awake`).

use gpui_kit::assets::IconName;
use gpui_kit::*;

use super::SettingsView;
use super::layout::{section, setting, switch};
use crate::{features::keep_awake, shared::language};

impl SettingsView {
    pub(super) fn keep_awake_section(&self, cx: &mut Context<Self>) -> Div {
        let on = keep_awake::enabled(cx);
        section(
            IconName::Coffee,
            language::text(cx, "settings.general.keep_awake.section"),
        )
        .child(setting(
            language::text(cx, "settings.general.keep_awake.toggle"),
            Some(language::text(cx, "settings.general.keep_awake.hint").into()),
            switch(
                "keep-awake-enabled",
                on,
                cx.listener(|_, on: &bool, _, cx| {
                    keep_awake::set_enabled(*on, cx);
                    cx.notify();
                }),
            ),
        ))
    }
}
