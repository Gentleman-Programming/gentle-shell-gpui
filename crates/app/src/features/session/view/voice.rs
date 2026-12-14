//! The composer's mic toggle and the install confirmation it opens on first
//! use. On the Shell's engine only on a Shell that offers the voice domain
//! and whose first status arrived; older ones show nothing here. On this
//! machine's GPU engine always, and the card says no model is downloaded
//! there and leads to Configuration › Dictation. The states are the
//! machine's: idle mic, recording stop, transcribing spinner, installing
//! progress.

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::features::session::{CONTEXT, SessionView, ToggleVoice};
use crate::shared::button::ActionButton;
use crate::shared::{language, ui};
use gentle_core::voice::{ComposerEngine, VoicePhase};

/// The human's answer to the install confirmation: approve (`true`) or
/// decline.
type Answer = Rc<dyn Fn(bool, &mut Window, &mut App)>;

impl SessionView {
    /// The mic button beside send: idle mic, recording stop, transcribing
    /// spinner, installing progress. Nothing without the voice domain.
    pub(super) fn render_voice_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let voice = self.desktop.voice();
        if !voice.available() {
            return None;
        }
        let machine = voice.machine();
        let transcribing = machine.phase() == VoicePhase::Transcribing;
        let (icon, color, tip, active) = if machine.installing() {
            let installing = language::text(cx, "session.voice.installing");
            let tip = match machine.download().filter(|d| d.total_bytes > 0) {
                Some(d) => format!(
                    "{installing} ({}%)",
                    (d.done_bytes * 100 / d.total_bytes).min(100)
                ),
                None => installing,
            };
            (IconName::Download, ui::faint(), tip, false)
        } else {
            match machine.phase() {
                VoicePhase::Transcribing => (
                    IconName::LoaderCircle,
                    ui::faint(),
                    language::text(cx, "session.voice.transcribing"),
                    false,
                ),
                VoicePhase::Starting | VoicePhase::Recording => (
                    IconName::CircleStop,
                    ui::danger(),
                    format!(
                        "{} · {}",
                        language::text(cx, "session.voice.listening"),
                        language::text(cx, "session.voice.stop_tooltip")
                    ),
                    true,
                ),
                VoicePhase::Idle => {
                    let label = language::text(cx, "session.voice.tooltip");
                    let tip = match ui::action_keys(&ToggleVoice, Some(CONTEXT), cx) {
                        Some(keys) => format!("{label} ({keys})"),
                        None => label,
                    };
                    (IconName::Mic, ui::muted(), tip, true)
                }
            }
        };
        let weak = cx.entity().downgrade();
        let button = ActionButton::new("voice")
            .ghost()
            .small()
            .text_color(color)
            .icon(Icon::new(icon))
            .tooltip(tip.clone())
            .disabled(!active)
            .debug_selector(|| "voice-button".into())
            .on_click(move |_, _, cx| {
                let _ = weak.update(cx, |this, cx| this.toggle_voice(cx));
            })
            .into_any_element();
        // While the mic is opening or open the button breathes, so listening
        // is visible even before the first partial (the live-indicator pulse
        // every other live surface uses). Transcribing spins with the repo's
        // live spinner token: a static loader glyph read as "frozen".
        Some(if transcribing {
            div()
                .id("voice-transcribing")
                .debug_selector(|| "voice-button".into())
                .child(ui::spinner(gpui_kit::component::Size::Small, color))
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .into_any_element()
        } else if matches!(
            machine.phase(),
            VoicePhase::Starting | VoicePhase::Recording
        ) {
            ui::pulse(
                div()
                    .debug_selector(|| "voice-recording-pulse".into())
                    .child(button),
            )
            .into_any_element()
        } else {
            button
        })
    }

    /// The app's own confirmation before the model download: it names the
    /// size and that everything stays local, before anything is sent.
    pub(super) fn render_voice_confirm(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.desktop.voice().confirming() {
            return None;
        }
        let weak = cx.entity().downgrade();
        let host = self.desktop.voice().engine() == ComposerEngine::HostGpu;
        Some(voice_confirm_card(
            host,
            Rc::new(move |approved, _, cx| {
                let _ = weak.update(cx, |this, cx| {
                    if approved {
                        this.confirm_voice_install(cx);
                    } else {
                        this.dismiss_voice_install(cx);
                    }
                });
            }),
            cx,
        ))
    }
}

/// The confirmation card: approving queues `voice_install`, declining sends
/// nothing. The download's progress shows in the mic button afterwards. On
/// the GPU engine (`host`) it says this machine has no model and approving
/// opens Configuration › Dictation instead.
fn voice_confirm_card(host: bool, on_answer: Answer, cx: &App) -> AnyElement {
    let (title, message, confirm, icon) = if host {
        (
            "session.voice.host_install_title",
            "session.voice.host_install_message",
            "session.voice.host_install_confirm",
            IconName::Settings,
        )
    } else {
        (
            "session.voice.install_title",
            "session.voice.install_message",
            "session.voice.install_confirm",
            IconName::Download,
        )
    };
    let approve = on_answer.clone();
    let decline = on_answer;
    let card = v_flex()
        .w_full()
        .gap_3()
        .p_4()
        .rounded_2xl()
        .border_1()
        .border_color(ui::accent().opacity(0.45))
        .bg(ui::surface())
        .shadow_lg()
        .child(
            h_flex()
                .gap_2p5()
                .child(
                    div()
                        .size(rems(28. / 16.))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_lg()
                        .bg(ui::accent().opacity(0.12))
                        .child(Icon::new(icon).small().text_color(ui::accent())),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(rems(14. / 16.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(ui::fg())
                        .child(language::text(cx, title)),
                ),
        )
        .child(
            div()
                .text_size(rems(13. / 16.))
                .text_color(ui::muted())
                .whitespace_normal()
                .when(host, |message| {
                    message.debug_selector(|| "voice-install-host".into())
                })
                .child(language::text(cx, message)),
        )
        .child(
            h_flex()
                .gap_2()
                .child(
                    ActionButton::new("voice-install-confirm")
                        .primary()
                        .small()
                        .icon(Icon::new(if host {
                            IconName::Settings
                        } else {
                            IconName::Check
                        }))
                        .label(language::text(cx, confirm))
                        .debug_selector(|| "voice-install-confirm".into())
                        .on_click(move |_, window, cx| approve(true, window, cx)),
                )
                .child(
                    ActionButton::new("voice-install-cancel")
                        .small()
                        .label(language::text(cx, "session.voice.install_cancel"))
                        .debug_selector(|| "voice-install-cancel".into())
                        .on_click(move |_, window, cx| decline(false, window, cx)),
                ),
        );
    ui::pop_in(ElementId::Name("voice-confirm-card".into()), card).into_any_element()
}
