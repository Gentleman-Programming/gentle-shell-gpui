//! Dictation: how this machine turns speech into text, for the desktop
//! composer and the phone, in sections its pages compose
//! (`pages/dictation.rs`). The engine; the model catalog (size, word error
//! rate, languages, license; Download, Use, Delete, and one Cancel
//! downloads for all, as the server cancels them together); the device
//! (Automatic, each GPU the engine found, or the CPU with a thread cap);
//! how long the model stays loaded and how it stands now (Load now,
//! Unload); the text style (the spoken language is
//! `dictation_language.rs`'s); a Test that records from the microphone,
//! transcribes through the composer's own path and shows the text with how
//! long it took (the recording bubble's look is `dictation_bubble.rs`'s). Everything else here is this machine's
//! server's (`features::dictation`): the page shows what it last said and
//! asks it to change, and every answer redraws it. Except the composer's
//! engine (Gentle Shell's voice or this machine's GPU,
//! `dictation::engine`), the Shortcut's mode (how the voice toggle's keys
//! record, `dictation::shortcut`; the keys are the keymap's), and the
//! bubble's look, which the app keeps in its `settings.json`.

use gentle_core::dictation::{
    self as rules, BubbleStyle, ModelState, Phase, ShortcutMode, StateLabel, engine_actions,
    model_actions,
};
use gentle_core::voice::ComposerEngine;
use gpui_kit::assets::IconName;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use pi_rpc::remote::dictation::{
    CatalogEntry, Device, DeviceStatus, DictationSettings, DictationStatus, ENGINE_TARGET, Engine,
    EngineState, MAX_THREADS, Style, UnloadAfter,
};
use serde_json::json;

use super::SettingsView;
use super::dictation_bubble::BubbleColorPicker;
use super::layout::{Tone, actions, control, note, row_line, section_described, setting};
use crate::features::dictation::{self, Dictation, TakeShown, Taker, bubble, shortcut};
use crate::features::session::{self, ToggleVoice};
use crate::shared::button::ActionButton;
use crate::shared::{language, ui};

/// How many language codes a model's row names before "+N".
const LANGUAGES_SHOWN: usize = 4;

/// What the page keeps between frames.
pub(super) struct DictationUi {
    /// The Bubble page's custom wave color.
    pub(super) bubble_color: BubbleColorPicker,
    _subscriptions: Vec<Subscription>,
}

impl DictationUi {
    pub(super) fn new(window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        // A Test still recording when the view goes stops with it (a change
        // of page stops it too: `navigate_to`).
        let page = cx.entity_id();
        let subscriptions = vec![cx.on_release(move |_, cx| {
            dictation::cancel_take(page, cx);
        })];
        Self {
            bubble_color: BubbleColorPicker::new(window, cx),
            _subscriptions: subscriptions,
        }
    }
}

/// The settings and state the server last said, if it answered.
pub(super) fn status(cx: &App) -> Option<&DictationStatus> {
    dictation::get(cx)?.status()
}

pub(super) fn settings(cx: &App) -> DictationSettings {
    status(cx).map(|s| s.settings.clone()).unwrap_or_default()
}

/// The catalog key of each Keep loaded option's label, in its order.
fn unload_after_key(after: UnloadAfter) -> &'static str {
    match after {
        UnloadAfter::Never => "settings.dictation.keep.never",
        UnloadAfter::Min2 => "settings.dictation.keep.min2",
        UnloadAfter::Min5 => "settings.dictation.keep.min5",
        UnloadAfter::Min10 => "settings.dictation.keep.min10",
        UnloadAfter::Min15 => "settings.dictation.keep.min15",
        UnloadAfter::Hour1 => "settings.dictation.keep.hour1",
    }
}

/// How many threads this machine's CPU runs at once.
fn cores() -> u16 {
    std::thread::available_parallelism().map_or(1, |n| u16::try_from(n.get()).unwrap_or(u16::MAX))
}

impl SettingsView {
    /// What applies to the whole page: the server hasn't answered, the
    /// last request wasn't sent (the server isn't connected), or why the
    /// server refused it.
    pub(super) fn dictation_notes(&self, cx: &mut Context<Self>) -> Option<Div> {
        let error = dictation::get(cx).and_then(|d| d.error().map(str::to_string));
        let not_sent = dictation::get(cx).is_some_and(Dictation::not_sent);
        let waiting = status(cx).is_none();
        if !waiting && !not_sent && error.is_none() {
            return None;
        }
        Some(
            v_flex()
                .gap_2()
                .when(waiting, |notes| {
                    notes.child(
                        h_flex()
                            .w_full()
                            .gap_2()
                            .flex_wrap()
                            .child(div().flex_1().min_w(rems(200. / 16.)).child(note(
                                Tone::Info,
                                language::text(cx, "settings.dictation.waiting"),
                            )))
                            .child(
                                ActionButton::new("dictation-retry")
                                    .secondary()
                                    .small()
                                    .icon(Icon::new(IconName::RefreshCw))
                                    .label(language::text(cx, "settings.dictation.retry"))
                                    .on_click(|_, _, cx| dictation::refresh(cx)),
                            ),
                    )
                })
                .when(not_sent, |notes| {
                    notes.child(note(
                        Tone::Info,
                        language::text(cx, "settings.dictation.not_sent"),
                    ))
                })
                .children(error.map(|error| {
                    note(
                        Tone::Danger,
                        language::text(cx, "settings.dictation.error").replace("{}", &error),
                    )
                })),
        )
    }

    /// The engine: transcribe.cpp, the only one offered (Gentle Shell's voice
    /// runs on the CPU only and can't take the phone's audio, so it is not
    /// offered until Gentle Shell has an interface that accepts audio).
    pub(super) fn dictation_engine_section(&self, cx: &mut Context<Self>) -> Div {
        let connected = status(cx).is_some();
        let engine = settings(cx).engine;
        section_described(
            IconName::AudioLines,
            language::text(cx, "settings.dictation.engine.section"),
            language::text(cx, "settings.dictation.engine.description"),
        )
        .child(v_flex().gap_1().child(choice(
            "dictation-engine-transcribe",
            engine == Engine::TranscribeCpp,
            connected,
            language::text(cx, "settings.dictation.engine.transcribe_cpp"),
            Some(language::text(
                cx,
                "settings.dictation.engine.transcribe_cpp_hint",
            )),
            None,
            |_, _, cx| dictation::change(json!({"engine": "transcribe-cpp"}), cx),
        )))
    }

    /// The catalog: each model, how it stands and what it offers.
    pub(super) fn dictation_model_section(&self, cx: &mut Context<Self>) -> Div {
        let Some(state) = dictation::get(cx) else {
            return model_section(cx).child(empty_catalog(cx));
        };
        let catalog: Vec<CatalogEntry> = state.catalog().to_vec();
        let status = state.status().cloned();
        let requested: Vec<bool> = catalog.iter().map(|m| state.requested(&m.id)).collect();
        let can_cancel = rules::cancel_downloads(
            status.as_ref().is_some_and(|s| s.download.is_some()),
            state.any_requested(),
            status.is_some(),
        );
        let section = model_section(cx);
        if catalog.is_empty() {
            return section.child(empty_catalog(cx));
        }
        let rows = catalog
            .iter()
            .zip(requested)
            .enumerate()
            .map(|(ix, (model, requested))| model_row(ix, model, status.as_ref(), requested, cx))
            .collect::<Vec<_>>();
        section
            .children(rows)
            .when(can_cancel, |section| {
                section.child(
                    actions().child(
                        ActionButton::new("dictation-cancel-downloads")
                            .debug_selector(|| "dictation-cancel-downloads".into())
                            .secondary()
                            .small()
                            .icon(Icon::new(IconName::X))
                            .label(language::text(
                                cx,
                                "settings.dictation.model.cancel_downloads",
                            ))
                            .on_click(|_, _, cx| dictation::cancel(cx)),
                    ),
                )
            })
            .child(
                div()
                    .pt_2()
                    .text_xs()
                    .text_color(ui::faint())
                    .child(language::text(cx, "settings.dictation.model.wer_hint")),
            )
    }

    /// The device: Automatic, each GPU the engine found, or the CPU (with
    /// its thread cap under it while chosen).
    pub(super) fn dictation_device_section(&self, cx: &mut Context<Self>) -> Div {
        let status = status(cx).cloned();
        let connected = status.is_some();
        let device = status
            .as_ref()
            .map(|s| s.settings.device.clone())
            .unwrap_or_default();
        let gpus: Vec<DeviceStatus> = status
            .as_ref()
            .map(|s| {
                s.devices
                    .iter()
                    .filter(|d| d.device_type != "cpu")
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let asked = dictation::get(cx).is_some_and(Dictation::devices_asked);
        let mut list = v_flex().gap_1().child(choice(
            "dictation-device-auto",
            device == Device::Auto,
            connected,
            language::text(cx, "settings.dictation.device.auto"),
            Some(language::text(cx, "settings.dictation.device.auto_hint")),
            None,
            |_, _, cx| dictation::change(json!({"device": {"kind": "auto"}}), cx),
        ));
        for (ix, gpu) in gpus.iter().enumerate() {
            let id = gpu.id.clone();
            let kind = match gpu.device_type.as_str() {
                "igpu" => language::text(cx, "settings.dictation.device.integrated"),
                "accel" => language::text(cx, "settings.dictation.device.accelerator"),
                _ => language::text(cx, "settings.dictation.device.discrete"),
            };
            let mut detail = vec![kind, gpu.name.clone()];
            if gpu.memory_total > 0 {
                detail.push(rules::model_size(gpu.memory_total));
            }
            let title = if gpu.description.is_empty() {
                gpu.name.clone()
            } else {
                gpu.description.clone()
            };
            list = list.child(choice(
                ("dictation-device-gpu", ix),
                device == Device::Gpu(gpu.id.clone()),
                connected,
                title,
                Some(detail.join(" · ")),
                None,
                move |_, _, cx| dictation::change(json!({"device": {"kind": "gpu", "id": id}}), cx),
            ));
        }
        // A GPU chosen earlier that the engine doesn't list now.
        if let Device::Gpu(id) = &device
            && !gpus.iter().any(|gpu| &gpu.id == id)
        {
            list = list.child(choice(
                "dictation-device-missing",
                true,
                connected,
                id.clone(),
                Some(language::text(cx, "settings.dictation.device.missing")),
                None,
                |_, _, _| {},
            ));
        }
        // The CPU's thread cap while the CPU is chosen (`None` inside: the
        // engine's default).
        let cpu_threads = match &device {
            Device::Cpu(threads) => Some(*threads),
            _ => None,
        };
        list = list.child(choice(
            "dictation-device-cpu",
            cpu_threads.is_some(),
            connected,
            language::text(cx, "settings.dictation.device.cpu"),
            Some(language::text(cx, "settings.dictation.device.cpu_hint")),
            None,
            |_, _, cx| dictation::change(json!({"device": {"kind": "cpu"}}), cx),
        ));
        section_described(
            IconName::Cpu,
            language::text(cx, "settings.dictation.device.section"),
            language::text(cx, "settings.dictation.device.description"),
        )
        .child(list)
        .when(gpus.is_empty(), |section| {
            section.child(
                div()
                    .pt_2()
                    .text_xs()
                    .text_color(ui::muted())
                    .child(language::text(cx, "settings.dictation.device.none_found")),
            )
        })
        .children(cpu_threads.map(|threads| threads_row(threads, connected, cx)))
        .child(
            actions().child(
                ActionButton::new("dictation-find-devices")
                    .debug_selector(|| "dictation-find-devices".into())
                    .secondary()
                    .small()
                    .icon(Icon::new(IconName::RefreshCw))
                    .label(language::text(cx, "settings.dictation.device.find"))
                    .tooltip(language::text(cx, "settings.dictation.device.find_hint"))
                    .disabled(!connected)
                    .loading(asked)
                    .on_click(|_, _, cx| dictation::find_devices(cx)),
            ),
        )
    }

    /// How long the model stays loaded, how it stands now, Load now and
    /// Unload.
    pub(super) fn dictation_keep_section(&self, cx: &mut Context<Self>) -> Div {
        let status = status(cx).cloned();
        let connected = status.is_some();
        let settings = status
            .as_ref()
            .map(|s| s.settings.clone())
            .unwrap_or_default();
        let phase = status.as_ref().map(|s| dictation::phase(&s.state));
        let model_ready = status.as_ref().is_some_and(|s| {
            s.settings
                .model
                .as_ref()
                .is_some_and(|model| s.installed.contains(model))
        });
        let available = settings.engine == Engine::TranscribeCpp;
        let can = engine_actions(phase, available, model_ready, connected);
        let labels: Vec<String> = UnloadAfter::ALL
            .iter()
            .map(|after| language::text(cx, unload_after_key(*after)))
            .collect();
        let fallback = status
            .as_ref()
            .and_then(|s| s.loaded.as_ref()?.fallback.clone());
        section_described(
            IconName::Gauge,
            language::text(cx, "settings.dictation.keep.section"),
            language::text(cx, "settings.dictation.keep.description"),
        )
        .child(control(
            language::text(cx, "settings.dictation.keep.unload_after"),
            !connected,
            ui::segmented(
                "dictation-unload-after",
                &labels,
                connected.then(|| {
                    UnloadAfter::ALL
                        .iter()
                        .position(|after| *after == settings.unload_after)
                        .unwrap_or_default()
                }),
                |index: &usize, _, cx| {
                    let after = UnloadAfter::ALL[*index];
                    dictation::change(json!({"unloadAfter": after.as_str()}), cx);
                },
            ),
        ))
        .children(status.as_ref().map(|status| state_row(status, cx)))
        .children(fallback.map(|reason| {
            note(
                Tone::Warning,
                language::text(cx, "settings.dictation.state.fallback_reason")
                    .replace("{}", &reason),
            )
        }))
        .when(connected && !model_ready && available, |section| {
            section.child(
                div()
                    .pt_2()
                    .text_xs()
                    .text_color(ui::muted())
                    .child(language::text(cx, "settings.dictation.keep.no_model")),
            )
        })
        .child(
            actions()
                .child(
                    ActionButton::new("dictation-unload")
                        .debug_selector(|| "dictation-unload".into())
                        .secondary()
                        .small()
                        .label(language::text(cx, "settings.dictation.keep.unload"))
                        .disabled(!can.unload)
                        .on_click(|_, _, cx| dictation::unload(cx)),
                )
                .child(
                    ActionButton::new("dictation-load")
                        .debug_selector(|| "dictation-load".into())
                        .primary()
                        .small()
                        .label(language::text(cx, "settings.dictation.keep.load"))
                        .loading(phase == Some(Phase::Loading))
                        .disabled(!can.load)
                        .on_click(|_, _, cx| dictation::preload(cx)),
                ),
        )
    }

    /// The text style: verbatim, or clean where the model supports it.
    pub(super) fn dictation_style_section(&self, cx: &mut Context<Self>) -> Div {
        let connected = status(cx).is_some();
        let style = settings(cx).style;
        let labels = [
            language::text(cx, "settings.dictation.style.verbatim"),
            language::text(cx, "settings.dictation.style.clean"),
        ];
        section_described(
            IconName::Speech,
            language::text(cx, "settings.dictation.style.section"),
            language::text(cx, "settings.dictation.style.description"),
        )
        .child(
            setting(
                language::text(cx, "settings.dictation.style.title"),
                Some(language::text(cx, "settings.dictation.style.hint").into()),
                ui::segmented(
                    "dictation-style",
                    &labels,
                    connected.then_some(usize::from(style == Style::Clean)),
                    |index: &usize, _, cx| {
                        let style = if *index == 1 {
                            Style::Clean
                        } else {
                            Style::Verbatim
                        };
                        dictation::change(json!({"style": style.as_str()}), cx);
                    },
                ),
            )
            .when(!connected, |row| row.opacity(0.6)),
        )
    }
}

impl SettingsView {
    /// What turns the composer's voice into text: Gentle Shell's voice (the
    /// default) or this machine's GPU, through its server and the model
    /// chosen on Models. The app's own choice, saved at once.
    pub(super) fn dictation_composer_engine_section(&self, cx: &mut Context<Self>) -> Div {
        let chosen = dictation::engine::current(cx);
        section_described(
            IconName::Mic,
            language::text(cx, "settings.dictation.composer_engine.section"),
            language::text(cx, "settings.dictation.composer_engine.description"),
        )
        .child(
            v_flex()
                .gap_1()
                .child(
                    choice(
                        "dictation-composer-engine-shell",
                        chosen == ComposerEngine::Shell,
                        true,
                        language::text(cx, "settings.dictation.composer_engine.shell"),
                        Some(language::text(
                            cx,
                            "settings.dictation.composer_engine.shell_hint",
                        )),
                        None,
                        |_, _, cx| dictation::engine::set(ComposerEngine::Shell, cx),
                    )
                    .debug_selector(|| "dictation-composer-engine-shell".into()),
                )
                .child(
                    choice(
                        "dictation-composer-engine-gpu",
                        chosen == ComposerEngine::HostGpu,
                        true,
                        language::text(cx, "settings.dictation.composer_engine.gpu"),
                        Some(language::text(
                            cx,
                            "settings.dictation.composer_engine.gpu_hint",
                        )),
                        None,
                        |_, _, cx| dictation::engine::set(ComposerEngine::HostGpu, cx),
                    )
                    .debug_selector(|| "dictation-composer-engine-gpu".into()),
                ),
        )
    }

    /// How the voice toggle's keys record: the keys `ToggleVoice` is bound
    /// to now (the keymap's, changed in Configuration › Keyboard like any
    /// other shortcut) and the mode, Toggle or Hold.
    pub(super) fn dictation_shortcut_section(&self, cx: &mut Context<Self>) -> Div {
        let chosen = shortcut::current(cx);
        let bound = ui::action_keys(&ToggleVoice, Some(session::CONTEXT), cx);
        let keys = match bound {
            Some(keys) => {
                let shown = keys.clone();
                div()
                    .debug_selector(move || format!("dictation-shortcut-keys:{shown}"))
                    .child(ui::kbd(keys))
            }
            None => div()
                .debug_selector(|| "dictation-shortcut-unbound".into())
                .text_xs()
                .text_color(ui::muted())
                .child(language::text(cx, "settings.dictation.shortcut.unbound")),
        };
        let labels = [
            language::text(cx, "settings.dictation.shortcut.toggle"),
            language::text(cx, "settings.dictation.shortcut.hold"),
        ];
        let mode_hint = match chosen {
            ShortcutMode::Toggle => "settings.dictation.shortcut.mode_hint_toggle",
            ShortcutMode::Hold => "settings.dictation.shortcut.mode_hint_hold",
        };
        section_described(
            IconName::Keyboard,
            language::text(cx, "settings.dictation.shortcut.section"),
            language::text(cx, "settings.dictation.shortcut.description"),
        )
        .child(setting(
            language::text(cx, "settings.dictation.shortcut.keys"),
            Some(language::text(cx, "settings.dictation.shortcut.keys_hint").into()),
            keys,
        ))
        .child(setting(
            language::text(cx, "settings.dictation.shortcut.mode"),
            Some(language::text(cx, mode_hint).into()),
            ui::segmented(
                "dictation-shortcut-mode",
                &labels,
                ShortcutMode::ALL.iter().position(|mode| *mode == chosen),
                |index: &usize, _, cx| set_key_mode(ShortcutMode::ALL[*index], cx),
            )
            .debug_selector(|| "dictation-shortcut-mode".into()),
        ))
    }

    /// The Test: record from the microphone, transcribe through the same
    /// path as the composer's, and show the text with how long the model
    /// took for how much audio.
    pub(super) fn dictation_test_section(&self, cx: &mut Context<Self>) -> Div {
        let page = cx.entity_id();
        let connected = status(cx).is_some();
        let state = dictation::get(cx);
        let shown = state.and_then(|d| d.take_of(page));
        let elsewhere = state.is_some_and(|d| d.busy_elsewhere(page));
        let problem = state
            .and_then(|d| d.take_problem(page))
            .map(|problem| dictation::problem_text(problem, cx));
        let tested = state.and_then(|d| d.tested().cloned());
        let control = match shown {
            Some(shown) => {
                // The chosen look, with its buttons always: the Test has no
                // shortcut to stop it.
                let style = BubbleStyle {
                    show_buttons: true,
                    ..dictation::look::current(cx)
                };
                let wave = match &shown {
                    TakeShown::Recording { levels, .. } => {
                        bubble::wave(&levels.levels(), cx.reduce_motion(), &style)
                            .into_any_element()
                    }
                    TakeShown::Transcribing => div().into_any_element(),
                };
                h_flex().child(bubble::bubble(
                    "dictation-test",
                    (&shown).into(),
                    wave,
                    false,
                    None,
                    &style,
                    |_, _, cx| dictation::stop(cx),
                    Some(Box::new(move |_, _, cx| {
                        dictation::cancel_take(page, cx);
                    })),
                    cx,
                ))
            }
            None => actions().child(
                ActionButton::new("dictation-test-start")
                    .debug_selector(|| "dictation-test-start".into())
                    .primary()
                    .small()
                    .icon(Icon::new(IconName::Mic))
                    .label(language::text(cx, "settings.dictation.test.start"))
                    .disabled(!connected || elsewhere)
                    .on_click(move |_, _, cx| dictation::press(page, Taker::Test, cx)),
            ),
        };
        let result = tested.map(|tested| {
            let text = if tested.text.trim().is_empty() {
                language::text(cx, "settings.dictation.test.empty")
            } else {
                tested.text.trim().to_string()
            };
            let latency = language::text(cx, "settings.dictation.test.latency")
                .replace("{ms}", &tested.ms.to_string())
                .replace("{audio}", &rules::seconds(tested.audio_ms));
            v_flex()
                .gap_1p5()
                .pt_2()
                .child(
                    div()
                        .debug_selector(|| "dictation-test-text".into())
                        .px_3()
                        .py_2()
                        .rounded_lg()
                        .bg(ui::well())
                        .text_sm()
                        .text_color(ui::fg())
                        .child(text),
                )
                .child(div().text_xs().text_color(ui::muted()).child(latency))
        });
        section_described(
            IconName::Mic,
            language::text(cx, "settings.dictation.test.section"),
            language::text(cx, "settings.dictation.test.description"),
        )
        .child(control)
        .when(elsewhere, |section| {
            section.child(note(
                Tone::Info,
                language::text(cx, "settings.dictation.test.elsewhere"),
            ))
        })
        .children(problem.map(|problem| note(Tone::Danger, problem)))
        .children(result)
    }
}

/// Record from the voice toggle's keys in `mode` from now on, saved.
fn set_key_mode(mode: ShortcutMode, cx: &mut App) {
    if mode != shortcut::current(cx) {
        shortcut::set(mode, cx);
    }
}

/// One choice of a list (engine, device): its title and what it means,
/// marked while chosen; dimmed and inert while it can't be chosen.
pub(super) fn choice(
    id: impl Into<ElementId>,
    selected: bool,
    enabled: bool,
    title: String,
    detail: Option<String>,
    trailing: Option<Div>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    ui::option_row(id, selected)
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(div().min_w_0().truncate().child(title))
                .children(detail.map(|detail| {
                    div()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .text_color(ui::muted())
                        .child(detail)
                })),
        )
        .children(trailing.map(|trailing| div().flex_none().child(trailing)))
        .when(!enabled, |row| row.opacity(0.6).cursor_default())
        .when(enabled && !selected, |row| row.on_click(on_click))
}

fn model_section(cx: &App) -> Div {
    section_described(
        IconName::HardDriveDownload,
        language::text(cx, "settings.dictation.model.section"),
        language::text(cx, "settings.dictation.model.description"),
    )
}

fn empty_catalog(cx: &App) -> Div {
    div()
        .text_xs()
        .text_color(ui::muted())
        .child(language::text(cx, "settings.dictation.model.empty"))
}

/// A catalog model: its name, whether it is the active one and downloaded,
/// its size, word error rate, languages and license, what it offers, and
/// its download's progress while it comes.
fn model_row(
    ix: usize,
    model: &CatalogEntry,
    status: Option<&DictationStatus>,
    requested: bool,
    cx: &App,
) -> Div {
    let connected = status.is_some();
    let installed = status.is_some_and(|s| s.installed.contains(&model.id));
    let active = status.is_some_and(|s| s.settings.model.as_deref() == Some(model.id.as_str()));
    let in_use = active
        && status.is_some_and(|s| matches!(s.state, EngineState::Loaded | EngineState::Loading));
    let download = status.and_then(|s| s.download.as_ref());
    let downloading = download.filter(|d| d.target == model.id);
    let waiting = requested && !installed && downloading.is_none();
    let can = model_actions(ModelState {
        installed,
        active,
        in_use,
        downloading: downloading.is_some(),
        waiting,
        connected,
    });
    let meta = [
        rules::model_size(model.bytes),
        language::text(cx, "settings.dictation.model.wer")
            .replace("{}", &rules::wer_percent(model.wer_centi)),
        rules::languages(&model.languages, LANGUAGES_SHOWN),
        model.license.clone(),
    ]
    .into_iter()
    .filter(|part| !part.is_empty())
    .collect::<Vec<_>>()
    .join(" · ");
    let id = model.id.clone();
    let mut buttons = h_flex().flex_none().gap_1().items_center();
    if can.download {
        let id = id.clone();
        buttons = buttons.child(
            ActionButton::new(("dictation-model-download", ix))
                .debug_selector(move || format!("dictation-model-download-{ix}"))
                .secondary()
                .small()
                .icon(Icon::new(IconName::Download))
                .label(language::text(cx, "settings.dictation.model.download"))
                .on_click(move |_, _, cx| dictation::download(&id, cx)),
        );
    }
    if can.show_delete {
        let delete_id = id.clone();
        buttons = buttons.child(
            ActionButton::new(("dictation-model-delete", ix))
                .debug_selector(move || format!("dictation-model-delete-{ix}"))
                .ghost()
                .xsmall()
                .icon(Icon::new(IconName::Trash))
                .tooltip(language::text(
                    cx,
                    if in_use {
                        "settings.dictation.model.delete_in_use"
                    } else {
                        "settings.dictation.model.delete"
                    },
                ))
                .disabled(!can.delete)
                .on_click(move |_, _, cx| dictation::delete(&delete_id, cx)),
        );
    }
    if can.choose {
        buttons = buttons.child(
            ActionButton::new(("dictation-model-use", ix))
                .debug_selector(move || format!("dictation-model-use-{ix}"))
                .secondary()
                .small()
                .label(language::text(cx, "settings.dictation.model.use"))
                .on_click(move |_, _, cx| dictation::change(json!({"model": id}), cx)),
        );
    }
    let progress = if let Some(download) = downloading {
        Some(progress(
            language::text(cx, "settings.dictation.model.downloading").replace(
                "{}",
                &rules::download_progress(download.done, download.total),
            ),
            rules::download_fraction(download.done, download.total),
        ))
    } else if waiting {
        Some(match download.filter(|d| d.target == ENGINE_TARGET) {
            Some(engine) => progress(
                language::text(cx, "settings.dictation.model.engine_first")
                    .replace("{}", &rules::download_progress(engine.done, engine.total)),
                rules::download_fraction(engine.done, engine.total),
            ),
            None => progress(language::text(cx, "settings.dictation.model.waiting"), None),
        })
    } else {
        None
    };
    v_flex()
        .w_full()
        .py_3()
        .gap_2()
        .border_t_1()
        .border_color(row_line())
        .child(
            h_flex()
                .w_full()
                .gap_x_4()
                .gap_y_2()
                .flex_wrap()
                .items_center()
                .justify_between()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w(rems(180. / 16.))
                        .gap_0p5()
                        .child(
                            h_flex()
                                .min_w_0()
                                .gap_2()
                                .flex_wrap()
                                .child(
                                    div()
                                        .min_w_0()
                                        .text_sm()
                                        .text_color(ui::fg())
                                        .child(model.label.clone()),
                                )
                                .when(active, |title| {
                                    title.child(ui::chip(
                                        language::text(cx, "settings.dictation.model.active"),
                                        ui::accent(),
                                    ))
                                })
                                .when(installed, |title| {
                                    title.child(ui::chip(
                                        language::text(cx, "settings.dictation.model.installed"),
                                        ui::success(),
                                    ))
                                }),
                        )
                        .child(div().text_xs().text_color(ui::muted()).child(meta)),
                )
                .child(buttons),
        )
        .children(progress)
}

/// A download's line: a small spinner, what it is and how far, and a bar
/// once its size is known.
pub(super) fn progress(text: String, fraction: Option<f32>) -> Div {
    v_flex()
        .w_full()
        .gap_1p5()
        .child(
            h_flex()
                .gap_2()
                .text_xs()
                .text_color(ui::muted())
                .child(Spinner::new().xsmall().color(ui::accent()))
                .child(div().flex_1().min_w_0().truncate().child(text)),
        )
        .when_some(fraction, |line, fraction| {
            line.child(
                div()
                    .h(px(4.))
                    .w_full()
                    .rounded_full()
                    .bg(ui::well())
                    .child(
                        div()
                            .h_full()
                            .w(relative(fraction))
                            .rounded_full()
                            .bg(ui::accent()),
                    ),
            )
        })
}

/// How the engine stands: unloaded, loading, loaded and where, or why it
/// failed.
fn state_row(status: &DictationStatus, cx: &App) -> Div {
    let loaded = status.loaded.as_ref();
    let label = rules::state_label(
        dictation::phase(&status.state),
        loaded.is_some_and(|l| l.fallback.is_some()),
    );
    let device = loaded
        .map(|l| {
            if l.device.is_empty() {
                l.backend.clone()
            } else {
                l.device.clone()
            }
        })
        .unwrap_or_default();
    let (icon, color, text): (Option<IconName>, Hsla, String) = match label {
        StateLabel::Unloaded => (
            Some(IconName::CirclePower),
            ui::muted(),
            language::text(cx, "settings.dictation.state.unloaded"),
        ),
        StateLabel::Loading => (
            None,
            ui::accent(),
            language::text(cx, "settings.dictation.state.loading"),
        ),
        StateLabel::Loaded => (
            Some(IconName::CircleCheck),
            ui::success(),
            language::text(cx, "settings.dictation.state.loaded").replace("{}", &device),
        ),
        StateLabel::LoadedFallback => (
            Some(IconName::TriangleAlert),
            ui::warning(),
            language::text(cx, "settings.dictation.state.loaded_fallback").replace("{}", &device),
        ),
        StateLabel::Failed => {
            let reason = match &status.state {
                EngineState::Failed(reason) => reason.clone(),
                _ => String::new(),
            };
            (
                Some(IconName::CircleAlert),
                ui::danger(),
                language::text(cx, "settings.dictation.state.failed").replace("{}", &reason),
            )
        }
    };
    setting(
        language::text(cx, "settings.dictation.keep.state"),
        None,
        h_flex()
            .gap_2()
            .items_center()
            .max_w(rems(360. / 16.))
            .child(match icon {
                Some(icon) => div()
                    .flex_none()
                    .child(Icon::new(icon).xsmall().text_color(color)),
                None => div()
                    .flex_none()
                    .child(Spinner::new().xsmall().color(color)),
            })
            .child(div().min_w_0().text_xs().text_color(ui::fg()).child(text)),
    )
}

/// CPU threads: fewer and more a step at a time, back to the engine's
/// default, and the count now (Auto while the engine picks).
fn threads_row(threads: Option<u16>, connected: bool, cx: &App) -> Div {
    let cores = cores();
    let fewer = rules::step_threads(threads, false, cores, MAX_THREADS).filter(|_| connected);
    let more = rules::step_threads(threads, true, cores, MAX_THREADS).filter(|_| connected);
    let set = |threads: Option<u16>, cx: &mut App| {
        let device = match threads {
            Some(threads) => json!({"kind": "cpu", "threads": threads}),
            None => json!({"kind": "cpu"}),
        };
        dictation::change(json!({ "device": device }), cx);
    };
    let shown = match threads {
        Some(threads) => threads.to_string(),
        None => language::text(cx, "settings.dictation.device.threads_auto"),
    };
    setting(
        language::text(cx, "settings.dictation.device.threads"),
        Some(language::text(cx, "settings.dictation.device.threads_hint").into()),
        h_flex()
            .gap_2()
            .when(threads.is_some() && connected, |row| {
                row.child(
                    ActionButton::new("dictation-threads-reset")
                        .small()
                        .secondary()
                        .label(language::text(
                            cx,
                            "settings.dictation.device.threads_reset",
                        ))
                        .on_click(move |_, _, cx| set(None, cx)),
                )
            })
            .child(
                h_flex()
                    .gap_1()
                    .p_0p5()
                    .rounded_lg()
                    .bg(ui::well())
                    .border_1()
                    .border_color(ui::border())
                    .child(
                        ActionButton::new("dictation-threads-fewer")
                            .xsmall()
                            .ghost()
                            .icon(Icon::new(IconName::Minus))
                            .tooltip(language::text(
                                cx,
                                "settings.dictation.device.threads_fewer",
                            ))
                            .disabled(fewer.is_none())
                            .on_click(move |_, _, cx| set(fewer, cx)),
                    )
                    .child(
                        div()
                            .w(rems(48. / 16.))
                            .text_center()
                            .text_size(ui::code_rems(13.))
                            .font_family(ui::mono())
                            .text_color(ui::fg())
                            .child(shown),
                    )
                    .child(
                        ActionButton::new("dictation-threads-more")
                            .debug_selector(|| "dictation-threads-more".into())
                            .xsmall()
                            .ghost()
                            .icon(Icon::new(IconName::Plus))
                            .tooltip(language::text(cx, "settings.dictation.device.threads_more"))
                            .disabled(more.is_none())
                            .on_click(move |_, _, cx| set(more, cx)),
                    ),
            ),
    )
}

#[cfg(all(test, unix))]
mod tests {
    use gpui_kit::{TestAppContext, px, size};

    use crate::shared::ui;
    use pi_rpc::remote::dictation::{
        CatalogEntry, Device, DeviceStatus, DictationSettings, DictationStatus, DownloadStatus,
        EngineState, LoadedStatus,
    };
    use pi_rpc::remote::relay as wire;

    use super::super::navigation::SettingsPage;

    fn model(id: &str, label: &str) -> CatalogEntry {
        CatalogEntry {
            id: id.into(),
            label: label.into(),
            bytes: 487_000_000,
            wer_centi: 519,
            languages: ["en", "es", "fr", "de", "it", "pt", "nl"]
                .map(String::from)
                .to_vec(),
            license: "cc-by-4.0".into(),
        }
    }

    /// What the server says in these tests: whisper base active,
    /// downloaded and loaded on the CPU with a fallback, a download under
    /// way, a GPU found, Automatic.
    fn a_status() -> DictationStatus {
        DictationStatus {
            settings: DictationSettings {
                model: Some("whisper-base".into()),
                device: Device::Cpu(Some(4)),
                language: None,
                ..DictationSettings::default()
            },
            state: EngineState::Loaded,
            installed: vec!["whisper-base".into()],
            download: Some(DownloadStatus {
                target: "parakeet".into(),
                done: 120_000_000,
                total: 487_000_000,
            }),
            loaded: Some(LoadedStatus {
                backend: "CPU".into(),
                device: "AMD Ryzen 7 7700X 8-Core Processor".into(),
                fallback: Some("the Vulkan backend could not allocate the model".into()),
            }),
            devices: vec![DeviceStatus {
                id: "8f1c".into(),
                name: "Vulkan0".into(),
                description: "NVIDIA GeForce RTX 5060 Laptop GPU".into(),
                kind: "vulkan".into(),
                device_type: "gpu".into(),
                memory_total: 8 << 30,
            }],
        }
    }

    /// The catalog: whisper base, Parakeet and whisper small.
    fn a_catalog() -> Vec<CatalogEntry> {
        vec![
            model("whisper-base", "Whisper base (Q5_K_M)"),
            model(
                "parakeet",
                "Parakeet TDT 0.6B v3, twenty-five European languages (Q4_K_M)",
            ),
            model("whisper-small", "Whisper small (Q5_K_M)"),
        ]
    }

    /// The server said `status` (and the catalog), as this machine's.
    fn say(status: &DictationStatus, cx: &mut gpui_kit::App) {
        assert!(crate::features::dictation::heard(
            &wire::dictation_status(status),
            cx
        ));
        assert!(crate::features::dictation::heard(
            &wire::dictation_catalog(&a_catalog()),
            cx
        ));
    }

    /// What each Dictation page must keep on screen: its essential actions.
    const PAGES: [(SettingsPage, &[&str]); 5] = [
        (
            SettingsPage::DictationModels,
            &[
                "dictation-model-delete-0",
                "dictation-cancel-downloads",
                "dictation-model-download-2",
            ],
        ),
        (
            SettingsPage::DictationPerformance,
            &[
                "dictation-load",
                "dictation-unload",
                "dictation-find-devices",
                "dictation-threads-more",
            ],
        ),
        (
            SettingsPage::DictationLanguage,
            &["dictation-language-select"],
        ),
        (
            SettingsPage::DictationInput,
            &[
                "dictation-composer-engine-gpu",
                "dictation-shortcut-mode",
                "dictation-test-start",
            ],
        ),
        (
            SettingsPage::DictationBubble,
            &[
                "dictation-bubble-preview",
                "dictation-bubble-wave-4",
                "dictation-bubble-color",
                "dictation-bubble-size",
                "dictation-bubble-shape",
                "dictation-bubble-time",
                "dictation-bubble-buttons",
            ],
        ),
    ];

    /// S14: each Dictation page keeps its actions inside the window, narrow
    /// or wide, at 80, 100 and 150 % interface size, with a long model
    /// name, a download under way and a CPU fallback on screen.
    #[gpui::test]
    fn every_page_keeps_its_actions_inside_narrow_and_wide_windows(cx: &mut TestAppContext) {
        use crate::features::workspace::{isolated_with_shell, settings_capture_window};
        if isolated_with_shell(
            "features::settings::dictation::tests::every_page_keeps_its_actions_inside_narrow_and_wide_windows",
            false,
        ) {
            return;
        }
        let (settings, mut cx) = settings_capture_window(cx);
        cx.update(|_, cx| say(&a_status(), cx));
        for (page, essential) in PAGES {
            cx.update(|window, cx| {
                settings.update(cx, |this, cx| this.navigate_to(page, cx));
                let _ = window.draw(cx);
            });
            for (width, height) in [(720., 480.), (1280., 820.)] {
                for scale in [0.8, 1., 1.5] {
                    cx.update(|_, cx| {
                        gpui_kit::component::Theme::global_mut(cx).font_size = px(16. * scale)
                    });
                    cx.simulate_resize(size(px(width), px(height)));
                    cx.update(|window, cx| {
                        let _ = window.draw(cx);
                    });
                    for selector in essential {
                        let bounds = cx.debug_bounds(selector).unwrap_or_else(|| {
                            panic!("{page:?}: {selector} missing at {width} @ {scale}")
                        });
                        assert!(
                            bounds.size.width > px(0.) && bounds.size.height > px(0.),
                            "{page:?}: {selector} collapsed at {width} @ {scale}: {bounds:?}"
                        );
                        assert!(
                            bounds.left() >= px(0.) && bounds.right() <= px(width),
                            "{page:?}: {selector} leaves the window at {width} @ {scale}: {bounds:?}"
                        );
                    }
                }
            }
        }
    }

    /// S14: on any Dictation page the rail unfolds Dictation into its five
    /// pages; elsewhere it folds them away.
    #[gpui::test]
    fn the_rail_lists_dictation_s_pages_under_it(cx: &mut TestAppContext) {
        use crate::features::workspace::{isolated_with_shell, settings_capture_window};
        if isolated_with_shell(
            "features::settings::dictation::tests::the_rail_lists_dictation_s_pages_under_it",
            false,
        ) {
            return;
        }
        let (settings, mut cx) = settings_capture_window(cx);
        cx.simulate_resize(size(px(1280.), px(1400.)));
        let rows = |cx: &mut gpui_kit::VisualTestContext| {
            PAGES
                .iter()
                .map(|(page, _)| cx.debug_bounds(page.id()))
                .collect::<Vec<_>>()
        };
        cx.update(|window, cx| {
            settings.update(cx, |this, cx| {
                this.navigate_to(SettingsPage::DictationLanguage, cx)
            });
            let _ = window.draw(cx);
        });
        assert!(cx.debug_bounds("settings-nav-dictation").is_some());
        let shown = rows(&mut cx);
        assert!(shown.iter().all(Option::is_some), "{shown:?}");
        let tops: Vec<_> = shown.iter().map(|b| b.unwrap().top()).collect();
        assert!(tops.is_sorted(), "in the rail's order: {tops:?}");
        cx.update(|window, cx| {
            settings.update(cx, |this, cx| {
                this.navigate_to(SettingsPage::GeneralShell, cx)
            });
            let _ = window.draw(cx);
        });
        assert!(cx.debug_bounds("settings-nav-dictation").is_some());
        assert!(rows(&mut cx).iter().all(Option::is_none), "folded");
    }

    /// S14: each page shows its own sections and none of the others'.
    #[gpui::test]
    fn each_dictation_page_shows_only_its_own_sections(cx: &mut TestAppContext) {
        use crate::features::workspace::{isolated_with_shell, settings_capture_window};
        if isolated_with_shell(
            "features::settings::dictation::tests::each_dictation_page_shows_only_its_own_sections",
            false,
        ) {
            return;
        }
        let (settings, mut cx) = settings_capture_window(cx);
        cx.simulate_resize(size(px(1280.), px(2400.)));
        cx.update(|_, cx| say(&a_status(), cx));
        for (page, own) in PAGES {
            cx.update(|window, cx| {
                settings.update(cx, |this, cx| this.navigate_to(page, cx));
                let _ = window.draw(cx);
            });
            for (other, selectors) in PAGES {
                for selector in selectors {
                    assert_eq!(
                        cx.debug_bounds(selector).is_some(),
                        other == page,
                        "{selector} on {page:?} (own: {own:?})"
                    );
                }
            }
        }
    }

    /// The next message the fake server got, if one comes soon.
    fn next(received: &std::sync::mpsc::Receiver<serde_json::Value>) -> Option<serde_json::Value> {
        received
            .recv_timeout(std::time::Duration::from_secs(5))
            .ok()
    }

    /// Nothing more reached the fake server.
    fn quiet(received: &std::sync::mpsc::Receiver<serde_json::Value>) -> bool {
        received
            .recv_timeout(std::time::Duration::from_millis(300))
            .is_err()
    }

    /// The settings change a message carries.
    fn change_in(message: Option<serde_json::Value>) -> serde_json::Value {
        let message = message.expect("a message to the server");
        assert_eq!(message["type"], "dictation", "{message}");
        message["settings"].clone()
    }

    /// S13: picking a language from the list saves it through the server
    /// (Automatic as null); picking the one already saved sends nothing.
    #[gpui::test]
    fn the_language_list_saves_a_choice(cx: &mut TestAppContext) {
        use crate::features::dictation;
        use crate::features::workspace::{isolated_with_shell, settings_capture_window};
        use serde_json::json;
        if isolated_with_shell(
            "features::settings::dictation::tests::the_language_list_saves_a_choice",
            false,
        ) {
            return;
        }
        let (settings, mut cx) = settings_capture_window(cx);
        let received = cx.update(|_, cx| dictation::fake_server(cx));
        while received
            .recv_timeout(std::time::Duration::from_millis(300))
            .is_ok()
        {}
        cx.update(|window, cx| {
            say(&a_status(), cx);
            settings.update(cx, |this, cx| {
                this.navigate_to(SettingsPage::DictationLanguage, cx)
            });
            let _ = window.draw(cx);
        });
        while received
            .recv_timeout(std::time::Duration::from_millis(300))
            .is_ok()
        {}
        assert!(cx.debug_bounds("dictation-language-select").is_some());
        cx.update(|_, cx| super::super::dictation_language::pick_language(Some("es".into()), cx));
        assert_eq!(change_in(next(&received)), json!({"language": "es"}));

        let mut spanish = a_status();
        spanish.settings.language = Some("es".into());
        cx.update(|_, cx| say(&spanish, cx));
        cx.update(|_, cx| super::super::dictation_language::pick_language(Some("es".into()), cx));
        assert!(quiet(&received), "the language saved already");
        cx.update(|_, cx| super::super::dictation_language::pick_language(None, cx));
        assert_eq!(change_in(next(&received)), json!({"language": null}));
    }

    /// T9b follow-up: with a model chosen, the Language page waits for
    /// the catalog with a neutral line, never "choose a model"; once the
    /// catalog comes the list opens. With no model chosen it says so.
    #[gpui::test]
    fn the_language_page_waits_for_the_catalog_without_asking_for_a_model(cx: &mut TestAppContext) {
        use crate::features::dictation;
        use crate::features::workspace::{isolated_with_shell, settings_capture_window};
        if isolated_with_shell(
            "features::settings::dictation::tests::the_language_page_waits_for_the_catalog_without_asking_for_a_model",
            false,
        ) {
            return;
        }
        let (settings, mut cx) = settings_capture_window(cx);
        cx.simulate_resize(size(px(1280.), px(1400.)));
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.update(|window, cx| {
                settings.update(cx, |this, cx| {
                    this.navigate_to(SettingsPage::DictationLanguage, cx)
                });
                let _ = window.draw(cx);
            });
        };
        // The status first, the catalog not yet.
        cx.update(|_, cx| {
            assert!(dictation::heard(&wire::dictation_status(&a_status()), cx));
        });
        draw(&mut cx);
        assert!(cx.debug_bounds("dictation-language-loading").is_some());
        cx.update(|_, cx| {
            assert!(dictation::heard(&wire::dictation_catalog(&a_catalog()), cx));
        });
        draw(&mut cx);
        assert!(cx.debug_bounds("dictation-language-loading").is_none());
        // No model chosen: nothing is loading (the hint asks for a model).
        let mut none = a_status();
        none.settings.model = None;
        cx.update(|_, cx| say(&none, cx));
        draw(&mut cx);
        assert!(cx.debug_bounds("dictation-language-loading").is_none());
    }

    /// S2 (T2, e): the composer's engine is Gentle Shell's voice until it is
    /// chosen, nothing written; choosing this machine's GPU on Input saves
    /// it in `settings.json`, the next start reads it back, and choosing the
    /// Shell again saves that.
    #[gpui::test]
    fn the_composer_engine_defaults_to_the_shell_and_persists(cx: &mut TestAppContext) {
        use crate::features::dictation::engine;
        use crate::features::workspace::{isolated_with_shell, settings_capture_window};
        use gentle_core::voice::{COMPOSER_ENGINE_SETTINGS_KEY, ComposerEngine};
        use serde_json::json;
        if isolated_with_shell(
            "features::settings::dictation::tests::the_composer_engine_defaults_to_the_shell_and_persists",
            false,
        ) {
            return;
        }
        let saved = || {
            let path = crate::shared::themes::store_path()?;
            crate::shared::themes::read_key(&path, COMPOSER_ENGINE_SETTINGS_KEY)
        };
        let (settings, mut cx) = settings_capture_window(cx);
        cx.simulate_resize(size(px(1280.), px(1400.)));
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.update(|window, cx| {
                settings.update(cx, |this, cx| {
                    this.navigate_to(SettingsPage::DictationInput, cx)
                });
                let _ = window.draw(cx);
            });
        };
        cx.update(|_, cx| {
            engine::init(cx);
            assert_eq!(engine::current(cx), ComposerEngine::Shell);
        });
        assert_eq!(saved(), None, "nothing written until chosen");
        draw(&mut cx);
        assert!(cx.debug_bounds("dictation-composer-engine-shell").is_some());
        let gpu = cx
            .debug_bounds("dictation-composer-engine-gpu")
            .expect("the GPU choice")
            .center();
        cx.simulate_click(gpu, gpui_kit::Modifiers::none());
        cx.update(|_, cx| assert_eq!(engine::current(cx), ComposerEngine::HostGpu));
        assert_eq!(saved(), Some(json!("host-gpu")));
        // The next start reads what was saved.
        cx.update(|_, cx| {
            engine::set_for_test(ComposerEngine::Shell, cx);
            engine::init(cx);
            assert_eq!(engine::current(cx), ComposerEngine::HostGpu);
        });
        draw(&mut cx);
        let shell = cx
            .debug_bounds("dictation-composer-engine-shell")
            .expect("the Shell choice")
            .center();
        cx.simulate_click(shell, gpui_kit::Modifiers::none());
        cx.update(|_, cx| assert_eq!(engine::current(cx), ComposerEngine::Shell));
        assert_eq!(saved(), Some(json!("shell")));
    }

    /// What the app's `settings.json` holds under `key`.
    fn saved_key(key: &str) -> Option<serde_json::Value> {
        let path = crate::shared::themes::store_path()?;
        crate::shared::themes::read_key(&path, key)
    }

    /// S4, S6: the Shortcut section shows the keys the voice toggle
    /// (`ToggleVoice`) is bound to in the keymap, whatever they are now, and
    /// records nothing of its own: no Record new keys, no Reset.
    #[gpui::test]
    fn the_shortcut_section_shows_the_voice_toggle_s_keys(cx: &mut TestAppContext) {
        use crate::features::session::{CONTEXT, ToggleVoice};
        use crate::features::workspace::{isolated_with_shell, settings_capture_window};
        if isolated_with_shell(
            "features::settings::dictation::tests::the_shortcut_section_shows_the_voice_toggle_s_keys",
            false,
        ) {
            return;
        }
        let (settings, mut cx) = settings_capture_window(cx);
        let shown = |keys: &'static str| -> &'static str {
            Box::leak(format!("dictation-shortcut-keys:{}", ui::keys_text(keys)).into_boxed_str())
        };
        cx.update(|window, cx| {
            settings.update(cx, |this, cx| {
                this.navigate_to(SettingsPage::DictationInput, cx)
            });
            let _ = window.draw(cx);
        });
        assert!(
            cx.debug_bounds(shown("ctrl-shift-space")).is_some(),
            "the keymap's default keys"
        );
        assert!(cx.debug_bounds("dictation-shortcut-record").is_none());
        assert!(cx.debug_bounds("dictation-shortcut-reset").is_none());
        cx.update(|window, cx| {
            cx.bind_keys([gpui_kit::KeyBinding::new(
                "alt-f9",
                ToggleVoice,
                Some(CONTEXT),
            )]);
            let _ = window.draw(cx);
        });
        assert!(
            cx.debug_bounds(shown("alt-f9")).is_some(),
            "the keys bound now"
        );
    }

    /// S4: the mode is Toggle until chosen; Hold is saved in the app's
    /// `settings.json` (`dictationKeyMode`) and a new start reads it back.
    /// A file an older app wrote with only `dictationShortcut` keeps its
    /// mode (its keys are ignored).
    #[gpui::test]
    fn the_key_mode_persists_and_reads_the_old_shortcut_s_mode(cx: &mut TestAppContext) {
        use crate::features::dictation::shortcut;
        use crate::features::workspace::{isolated_with_shell, settings_capture_window};
        use gentle_core::dictation::{KEY_MODE_SETTINGS_KEY, SHORTCUT_SETTINGS_KEY, ShortcutMode};
        use serde_json::json;
        if isolated_with_shell(
            "features::settings::dictation::tests::the_key_mode_persists_and_reads_the_old_shortcut_s_mode",
            false,
        ) {
            return;
        }
        let (settings, mut cx) = settings_capture_window(cx);
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.update(|window, cx| {
                settings.update(cx, |this, cx| {
                    this.navigate_to(SettingsPage::DictationInput, cx)
                });
                let _ = window.draw(cx);
            });
        };
        cx.update(|_, cx| {
            shortcut::init(cx);
            assert_eq!(shortcut::current(cx), ShortcutMode::Toggle, "the default");
        });
        draw(&mut cx);
        assert_eq!(saved_key(KEY_MODE_SETTINGS_KEY), None, "nothing written");
        assert!(cx.debug_bounds("dictation-shortcut-mode").is_some());
        // Hold, as its segment chooses it.
        cx.update(|_, cx| {
            super::set_key_mode(ShortcutMode::Hold, cx);
            assert_eq!(shortcut::current(cx), ShortcutMode::Hold);
        });
        assert_eq!(saved_key(KEY_MODE_SETTINGS_KEY), Some(json!("hold")));
        cx.update(|_, cx| {
            shortcut::set_for_test(ShortcutMode::Toggle, cx);
            shortcut::init(cx);
            assert_eq!(shortcut::current(cx), ShortcutMode::Hold, "read back");
        });

        // An older app's file: only the shortcut it recorded.
        let path = crate::shared::themes::store_path().expect("the settings file");
        crate::shared::themes::write_key(&path, KEY_MODE_SETTINGS_KEY, serde_json::Value::Null)
            .unwrap();
        crate::shared::themes::write_key(
            &path,
            SHORTCUT_SETTINGS_KEY,
            json!({"keys": "f9", "mode": "hold"}),
        )
        .unwrap();
        cx.update(|_, cx| {
            shortcut::set_for_test(ShortcutMode::Toggle, cx);
            shortcut::init(cx);
            assert_eq!(shortcut::current(cx), ShortcutMode::Hold, "the old mode");
        });
    }

    /// S15: the Test's bubble takes the look chosen (its wave style and
    /// size), but keeps Stop and Cancel: the page has no shortcut.
    #[gpui::test]
    fn the_test_bubble_takes_the_chosen_look_with_its_buttons(cx: &mut TestAppContext) {
        use crate::features::dictation::{self, Taker, look};
        use crate::features::workspace::{isolated_with_shell, settings_capture_window};
        use gentle_core::dictation::{BubbleSize, BubbleStyle, WaveStyle};
        if isolated_with_shell(
            "features::settings::dictation::tests::the_test_bubble_takes_the_chosen_look_with_its_buttons",
            false,
        ) {
            return;
        }
        let (settings, mut cx) = settings_capture_window(cx);
        let _server = cx.update(|_, cx| dictation::fake_server(cx));
        let page = settings.entity_id();
        cx.update(|window, cx| {
            look::set_for_test(
                BubbleStyle {
                    wave: WaveStyle::Ring,
                    size: BubbleSize::Large,
                    show_time: false,
                    show_buttons: false,
                    ..BubbleStyle::default()
                },
                cx,
            );
            say(&a_status(), cx);
            settings.update(cx, |this, cx| {
                this.navigate_to(SettingsPage::DictationInput, cx)
            });
            assert!(dictation::start_heard(
                page,
                Taker::Test,
                vec![0.2; 1_600],
                cx
            ));
            let _ = window.draw(cx);
        });
        assert!(cx.debug_bounds("voice-wave-ring").is_some());
        let wave = cx.debug_bounds("dictation-test-wave").unwrap();
        assert_eq!(wave.size, size(px(56.), px(28.)), "the large wave");
        assert!(cx.debug_bounds("dictation-test-clock").is_none());
        assert!(cx.debug_bounds("dictation-test-stop").is_some());
        assert!(cx.debug_bounds("dictation-test-cancel").is_some());
    }

    /// A2: a Test still recording when the page changes ends with it, so the
    /// microphone never keeps recording out of sight.
    #[gpui::test]
    fn leaving_the_page_ends_a_test_take(cx: &mut TestAppContext) {
        use crate::features::dictation::{self, Taker};
        use crate::features::workspace::{isolated_with_shell, settings_capture_window};
        if isolated_with_shell(
            "features::settings::dictation::tests::leaving_the_page_ends_a_test_take",
            false,
        ) {
            return;
        }
        let (settings, mut cx) = settings_capture_window(cx);
        let _server = cx.update(|_, cx| dictation::fake_server(cx));
        let page = settings.entity_id();
        cx.update(|window, cx| {
            settings.update(cx, |this, cx| {
                this.navigate_to(SettingsPage::DictationInput, cx)
            });
            assert!(dictation::start_heard(
                page,
                Taker::Test,
                vec![0.2; 1_600],
                cx
            ));
            let _ = window.draw(cx);
        });
        cx.update(|_, cx| assert!(dictation::get(cx).unwrap().take_of(page).is_some()));
        cx.update(|window, cx| {
            settings.update(cx, |this, cx| {
                this.navigate_to(SettingsPage::GeneralShell, cx)
            });
            let _ = window.draw(cx);
        });
        cx.update(|_, cx| {
            assert!(
                dictation::get(cx).unwrap().take_of(page).is_none(),
                "no Test recording once the page is left"
            )
        });
    }
}
