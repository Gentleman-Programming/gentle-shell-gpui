//! Dictation: how this machine turns speech into text, for the desktop
//! composer and the phone. The engine; the model catalog (size, word error
//! rate, languages, license; Download, Use, Delete, and one Cancel
//! downloads for all, as the server cancels them together); the device
//! (Automatic, each GPU the engine found, or the CPU with a thread cap);
//! how long the model stays loaded and how it stands now (Load now,
//! Unload); the spoken language; the text style; and a Test that records
//! from the microphone, transcribes through the composer's own path and
//! shows the text with how long it took. Everything here is this machine's
//! server's (`features::dictation`): the page shows what it last said and
//! asks it to change, and every answer redraws it.

use gentle_core::dictation::{
    self as rules, ModelState, Phase, StateLabel, engine_actions, model_actions,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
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
use super::layout::{
    Tone, actions, control, field, note, row_line, section_described, setting, stacked,
};
use crate::features::dictation::{self, Dictation, TakeShown, Taker, bubble};
use crate::shared::button::ActionButton;
use crate::shared::{language, ui};

/// How many language codes a model's row names before "+N".
const LANGUAGES_SHOWN: usize = 4;

/// The language field and what the page keeps between frames.
pub(super) struct DictationUi {
    /// The fixed language's code, as typed.
    language: Entity<InputState>,
    /// Fixed was chosen, though no code was sent yet.
    language_fixed: bool,
    /// The code typed was refused (kept as typed, nothing sent).
    language_refused: bool,
    /// The language the server last said: a new one fills the field.
    seen_language: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl DictationUi {
    pub(super) fn new(window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        let language = cx.new(|cx| {
            InputState::new(window, cx).placeholder(language::text(
                cx,
                "settings.dictation.language.placeholder",
            ))
        });
        let subscriptions = vec![
            cx.subscribe(&language, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    this.apply_dictation_language(cx);
                }
            }),
            cx.observe_global_in::<Dictation>(window, |this, window, cx| {
                this.show_dictation_language(window, cx);
            }),
            // A Test still recording when the view goes stops with it (a
            // change of page stops it too: `navigate_to`).
            {
                let page = cx.entity_id();
                cx.on_release(move |_, cx| {
                    dictation::cancel_take(page, cx);
                })
            },
        ];
        Self {
            language,
            language_fixed: false,
            language_refused: false,
            seen_language: None,
            _subscriptions: subscriptions,
        }
    }
}

/// The settings and state the server last said, if it answered.
fn status(cx: &App) -> Option<&DictationStatus> {
    dictation::get(cx)?.status()
}

fn settings(cx: &App) -> DictationSettings {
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
    /// The server said another language: show it in the field.
    fn show_dictation_language(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let said = status(cx).and_then(|status| status.settings.language.clone());
        if said.is_none() || said == self.dictation.seen_language {
            return;
        }
        self.dictation.seen_language = said.clone();
        self.dictation.language_refused = false;
        self.dictation.language.update(cx, |state, cx| {
            state.set_value(said.unwrap_or_default(), window, cx)
        });
        cx.notify();
    }

    /// Send the code typed as the fixed language, checked by the same rule
    /// the server applies; a code it would refuse is refused here, under
    /// the field, and nothing is sent.
    fn apply_dictation_language(&mut self, cx: &mut Context<Self>) {
        if !self.dictation.language_fixed && settings(cx).language.is_none() {
            return;
        }
        let code = self.dictation.language.read(cx).value().trim().to_string();
        if code.is_empty() {
            return;
        }
        let change = json!({ "language": code });
        let valid = DictationSettings::merged(&settings(cx), &change).is_ok();
        self.dictation.language_refused = !valid;
        if valid && settings(cx).language.as_deref() != Some(code.as_str()) {
            dictation::change(change, cx);
        }
        cx.notify();
    }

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

    /// The engine: transcribe.cpp, or Gentle Shell's voice once it exists.
    pub(super) fn dictation_engine_section(&self, cx: &mut Context<Self>) -> Div {
        let connected = status(cx).is_some();
        let engine = settings(cx).engine;
        let soon = ui::chip(
            language::text(cx, "settings.dictation.engine.soon"),
            ui::muted(),
        );
        section_described(
            IconName::AudioLines,
            language::text(cx, "settings.dictation.engine.section"),
            language::text(cx, "settings.dictation.engine.description"),
        )
        .child(
            v_flex()
                .gap_1()
                .child(choice(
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
                ))
                .child(choice(
                    "dictation-engine-voice",
                    engine == Engine::GentleVoice,
                    false,
                    language::text(cx, "settings.dictation.engine.gentle_voice"),
                    Some(language::text(
                        cx,
                        "settings.dictation.engine.gentle_voice_hint",
                    )),
                    Some(soon),
                    |_, _, _| {},
                )),
        )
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

    /// The spoken language: Automatic, or a fixed code typed in.
    pub(super) fn dictation_language_section(&self, cx: &mut Context<Self>) -> Div {
        let connected = status(cx).is_some();
        let fixed = settings(cx).language.is_some() || self.dictation.language_fixed;
        let labels = [
            language::text(cx, "settings.dictation.language.auto"),
            language::text(cx, "settings.dictation.language.fixed"),
        ];
        let pick = cx.listener(|this, index: &usize, _, cx| {
            if *index == 0 {
                this.dictation.language_fixed = false;
                this.dictation.language_refused = false;
                if settings(cx).language.is_some() {
                    dictation::change(json!({"language": null}), cx);
                }
            } else {
                this.dictation.language_fixed = true;
                this.apply_dictation_language(cx);
            }
            cx.notify();
        });
        let refused = self.dictation.language_refused;
        section_described(
            IconName::Languages,
            language::text(cx, "settings.dictation.language.section"),
            language::text(cx, "settings.dictation.language.mode_hint"),
        )
        .child(control(
            language::text(cx, "settings.dictation.language.mode"),
            !connected,
            ui::segmented(
                "dictation-language",
                &labels,
                connected.then_some(usize::from(fixed)),
                pick,
            ),
        ))
        .when(fixed, |section| {
            section.child(stacked(
                language::text(cx, "settings.dictation.language.code"),
                Some(language::text(cx, "settings.dictation.language.code_hint").into()),
                v_flex()
                    .gap_1()
                    .child(field(
                        Input::new(&self.dictation.language)
                            .appearance(false)
                            .small(),
                        refused,
                    ))
                    .when(refused, |field| {
                        field.child(
                            div()
                                .text_xs()
                                .text_color(ui::danger())
                                .child(language::text(cx, "settings.dictation.language.invalid")),
                        )
                    }),
            ))
        })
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
                let wave = match &shown {
                    TakeShown::Recording { levels, .. } => {
                        bubble::wave(levels, cx.reduce_motion()).into_any_element()
                    }
                    TakeShown::Transcribing => div().into_any_element(),
                };
                h_flex().child(bubble::bubble(
                    "dictation-test",
                    &shown,
                    wave,
                    false,
                    |_, _, cx| dictation::stop(cx),
                    move |_, _, cx| {
                        dictation::cancel_take(page, cx);
                    },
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
                .child(
                    div().text_xs().text_color(ui::muted()).child(
                        language::text(cx, "settings.dictation.test.latency")
                            .replace("{ms}", &tested.ms.to_string())
                            .replace("{audio}", &rules::seconds(tested.audio_ms)),
                    ),
                )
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

/// One choice of a list (engine, device): its title and what it means,
/// marked while chosen; dimmed and inert while it can't be chosen.
fn choice(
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
fn progress(text: String, fraction: Option<f32>) -> Div {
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

    /// Load now, Unload, each model's action, the threads stepper and the
    /// recording Test stay inside the window, narrow or wide, at 80, 100
    /// and 150 % interface size, with a long model name, a download under
    /// way and a CPU fallback on screen.
    #[gpui::test]
    fn the_page_keeps_its_actions_inside_narrow_and_wide_windows(cx: &mut TestAppContext) {
        use crate::features::workspace::{isolated_with_shell, settings_capture_window};
        if isolated_with_shell(
            "features::settings::dictation::tests::the_page_keeps_its_actions_inside_narrow_and_wide_windows",
            false,
        ) {
            return;
        }
        let (settings, mut cx) = settings_capture_window(cx);
        let status = DictationStatus {
            settings: DictationSettings {
                model: Some("whisper-base".into()),
                device: Device::Cpu(Some(4)),
                language: Some("es".into()),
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
        };
        let catalog = [
            model("whisper-base", "Whisper base (Q5_K_M)"),
            model(
                "parakeet",
                "Parakeet TDT 0.6B v3, twenty-five European languages (Q4_K_M)",
            ),
            model("whisper-small", "Whisper small (Q5_K_M)"),
        ];
        cx.update(|window, cx| {
            assert!(crate::features::dictation::heard(
                &wire::dictation_status(&status),
                cx
            ));
            assert!(crate::features::dictation::heard(
                &wire::dictation_catalog(&catalog),
                cx
            ));
            settings.update(cx, |this, cx| this.navigate_to(SettingsPage::Dictation, cx));
            let _ = window.draw(cx);
        });
        let essential = [
            "dictation-load",
            "dictation-unload",
            "dictation-find-devices",
            "dictation-model-delete-0",
            "dictation-cancel-downloads",
            "dictation-model-download-2",
            "dictation-threads-more",
            "dictation-test-start",
        ];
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
                    let bounds = cx
                        .debug_bounds(selector)
                        .unwrap_or_else(|| panic!("{selector} missing at {width} @ {scale}"));
                    assert!(
                        bounds.size.width > px(0.) && bounds.size.height > px(0.),
                        "{selector} collapsed at {width} @ {scale}: {bounds:?}"
                    );
                    assert!(
                        bounds.left() >= px(0.) && bounds.right() <= px(width),
                        "{selector} leaves the window at {width} @ {scale}: {bounds:?}"
                    );
                }
            }
        }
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
            settings.update(cx, |this, cx| this.navigate_to(SettingsPage::Dictation, cx));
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
