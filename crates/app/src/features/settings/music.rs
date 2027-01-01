//! Music: which player the title bar's ♪ drives: the built-in one (nothing
//! to set up but its player tools), gentle-stream or an external one. gentle-stream is found or installed here: Install (uv,
//! Python 3.13 and the player in the app's own folder), the sampled
//! instruments, and Remove; that work is `setup::music`. An external player
//! needs its address, and may have a command that starts it. Playing is the
//! title bar's ♪.

use crate::shared::button::ActionButton;
use gentle_core::external_player::{DEFAULT_URL, Settings, Source, connect_url};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Icon, Sizable as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::layout::{Tone, actions, field, note, row, section_described, setting, stacked};
use super::music_tools::{Tools, push_line};
use super::{SettingsEvent, SettingsView};
use crate::features::music as player;
use crate::features::setup::Words;
use crate::features::setup::music::{self, MusicStatus};
use crate::shared::{language, ui};

pub(super) struct Music {
    pub(super) tools: Tools,
    status: Option<MusicStatus>,
    job: Option<String>,
    log: Vec<String>,
    note: Option<(String, bool)>,
    task: Option<Task<()>>,
    /// The external player's address, optional token and start command.
    url: Entity<InputState>,
    token: Entity<InputState>,
    start_command: Entity<InputState>,
    /// What those fields were last filled with: only what differs from it
    /// is the user's, and saved.
    shown: Settings,
    /// The catalog key of why the address was refused.
    refused: Option<&'static str>,
    _inputs: [Subscription; 3],
}

impl Music {
    pub(super) fn new(window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        let saved = player::settings(cx);
        let shown = saved.clone();
        let url = cx.new(|cx| {
            let mut state = InputState::new(window, cx).placeholder(DEFAULT_URL);
            state.set_value(saved.url, window, cx);
            state
        });
        let token = cx.new(|cx| {
            let mut state = InputState::new(window, cx).masked(true);
            state.set_value(saved.token, window, cx);
            state
        });
        let start_command = cx.new(|cx| {
            let mut state = InputState::new(window, cx);
            state.set_value(saved.start_command, window, cx);
            state
        });
        let inputs = [&url, &token, &start_command].map(|input| {
            cx.subscribe_in(input, window, |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    this.save_external_player(window, cx);
                }
            })
        });
        Self {
            tools: Tools::default(),
            status: None,
            job: None,
            log: Vec::new(),
            note: None,
            task: None,
            url,
            token,
            start_command,
            shown,
            refused: None,
            _inputs: inputs,
        }
    }
}

type Work = fn(&(dyn Fn(String) + Send + Sync), &Words) -> Result<(), String>;

impl SettingsView {
    pub(super) fn refresh_music(&mut self, cx: &mut Context<Self>) {
        self.refresh_player_tools(cx);
        self.music.task = Some(cx.spawn(async move |this, cx| {
            let status = cx
                .background_executor()
                .spawn(async { music::status() })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.music.status = Some(status);
                cx.notify();
            });
        }));
    }

    fn run_music(&mut self, label: String, work: Work, cx: &mut Context<Self>) {
        if self.music.job.is_some() {
            return;
        }
        self.music.job = Some(label.clone());
        self.music.log.clear();
        self.music.note = None;
        let (tx, rx) = async_channel::unbounded::<String>();
        let words = Words::read(cx);
        self.music.task = Some(cx.spawn(async move |this, cx| {
            let done = cx.background_executor().spawn(async move {
                let log = move |line: String| {
                    let _ = tx.send_blocking(line);
                };
                work(&log, &words)
            });
            while let Ok(line) = rx.recv().await {
                let alive = this.update(cx, |this, cx| {
                    push_line(&mut this.music.log, line);
                    cx.notify();
                });
                if alive.is_err() {
                    return;
                }
            }
            let result = done.await;
            let status = cx
                .background_executor()
                .spawn(async { music::status() })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.music.job = None;
                this.music.status = Some(status);
                this.music.note = Some(match result {
                    Ok(()) => (
                        format!(
                            "{label}: {}",
                            language::text(cx, "settings.integrations.music.done")
                        ),
                        true,
                    ),
                    Err(error) => (error, false),
                });
                // The title bar's ♪ appears or goes.
                cx.emit(SettingsEvent::MusicChanged);
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn choose_music_source(&mut self, source: Source, cx: &mut Context<Self>) {
        let saved = player::settings(cx);
        if saved.source != source {
            player::set_settings(Settings { source, ..saved }, cx);
        }
        cx.notify();
    }

    /// Keep what the user changed of the external player's address, token and
    /// start command, when the address can be used: ♪ connects to it at once.
    /// The other fields then show what is saved, which another window may
    /// have written since they were filled.
    fn save_external_player(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let value = |input: &Entity<InputState>| input.read(cx).value().trim().to_string();
        let mut url = value(&self.music.url);
        let token = value(&self.music.token);
        let start_command = value(&self.music.start_command);
        if url.is_empty() {
            url = DEFAULT_URL.to_string();
            self.music
                .url
                .update(cx, |state, cx| state.set_value(url.clone(), window, cx));
        }
        let saved = player::settings(cx);
        let typed = Settings {
            url,
            token,
            start_command,
            ..saved.clone()
        };
        let settings = saved.with_edits(&self.music.shown, &typed);
        match connect_url(&settings.url, &settings.token) {
            Ok(_) => {
                self.music.refused = None;
                for (input, text) in [
                    (&self.music.url, &settings.url),
                    (&self.music.token, &settings.token),
                    (&self.music.start_command, &settings.start_command),
                ] {
                    if input.read(cx).value().trim() != text {
                        let text = text.clone();
                        input.update(cx, |state, cx| state.set_value(text, window, cx));
                    }
                }
                self.music.shown = settings.clone();
                if settings != saved {
                    player::set_settings(settings, cx);
                }
            }
            Err(error) => self.music.refused = Some(player::address_problem(error)),
        }
        cx.notify();
    }

    pub(super) fn music_section(&self, cx: &mut Context<Self>) -> Div {
        let source = player::settings(cx).source;
        const SOURCES: [Source; 3] = [Source::BuiltIn, Source::GentleStream, Source::External];
        let sources = [
            language::text(cx, "settings.integrations.music.source.built_in"),
            language::text(cx, "settings.integrations.music.source.gentle_stream"),
            language::text(cx, "settings.integrations.music.source.external"),
        ];
        let choice = section_described(
            IconName::Music,
            language::text(cx, "settings.integrations.music.source.section"),
            language::text(cx, "settings.integrations.music.source.description"),
        )
        .child(setting(
            language::text(cx, "settings.integrations.music.source.title"),
            None,
            ui::segmented(
                "music-source",
                language::text(cx, "settings.integrations.music.source.title"),
                &sources,
                SOURCES.iter().position(|offered| *offered == source),
                cx.listener(|this, index: &usize, _, cx| {
                    if let Some(source) = SOURCES.get(*index) {
                        this.choose_music_source(*source, cx)
                    }
                }),
            ),
        ));
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(choice)
            .child(match source {
                Source::GentleStream => self.gentle_stream_section(cx),
                Source::BuiltIn => self.built_in_section(cx),
                Source::External => self.external_player_section(cx),
            })
    }

    fn built_in_section(&self, cx: &mut Context<Self>) -> Div {
        section_described(
            IconName::Music,
            language::text(cx, "settings.integrations.music.built_in.section"),
            language::text(cx, "settings.integrations.music.built_in.description"),
        )
        .child(self.player_tools_block(cx))
    }

    fn external_player_section(&self, cx: &mut Context<Self>) -> Div {
        section_described(
            IconName::Radio,
            language::text(cx, "settings.integrations.music.external.section"),
            language::text(cx, "settings.integrations.music.external.description"),
        )
        .child(stacked(
            language::text(cx, "settings.integrations.music.external.address"),
            Some(language::text(cx, "settings.integrations.music.external.address_hint").into()),
            field(
                Input::new(&self.music.url).appearance(false).small(),
                self.music.refused.is_some(),
            ),
        ))
        .child(stacked(
            language::text(cx, "settings.integrations.music.external.token"),
            Some(language::text(cx, "settings.integrations.music.external.token_hint").into()),
            field(
                Input::new(&self.music.token).appearance(false).small(),
                false,
            ),
        ))
        .child(stacked(
            language::text(cx, "settings.integrations.music.external.start_command"),
            Some(
                language::text(
                    cx,
                    "settings.integrations.music.external.start_command_hint",
                )
                .into(),
            ),
            field(
                Input::new(&self.music.start_command)
                    .appearance(false)
                    .small(),
                false,
            ),
        ))
        .when_some(self.music.refused, |d, key| {
            d.child(note(Tone::Danger, language::text(cx, key)))
        })
        .child(
            actions().child(
                ActionButton::new("music-external-save")
                    .small()
                    .primary()
                    .icon(Icon::new(IconName::Check))
                    .label(language::text(
                        cx,
                        "settings.integrations.music.external.save",
                    ))
                    .on_click(
                        cx.listener(|this, _, window, cx| this.save_external_player(window, cx)),
                    ),
            ),
        )
        .child(self.player_tools_block(cx))
    }

    fn gentle_stream_section(&self, cx: &mut Context<Self>) -> Div {
        let section = section_described(
            IconName::Music,
            language::text(cx, "settings.integrations.music.section"),
            language::text(cx, "settings.integrations.music.description"),
        );
        if !music::supported() {
            return section.child(note(
                Tone::Info,
                language::text(cx, "settings.integrations.music.unsupported"),
            ));
        }
        let Some(status) = &self.music.status else {
            return section.child(
                h_flex()
                    .gap_2()
                    .text_xs()
                    .text_color(ui::muted())
                    .child(Spinner::new().xsmall().color(ui::accent_icon()))
                    .child(language::text(cx, "settings.integrations.music.looking")),
            );
        };
        let busy = self.music.job.is_some();
        let (state, color) = if status.usable() && status.outdated {
            (
                language::text(cx, "settings.integrations.music.outdated"),
                ui::warning(),
            )
        } else if status.usable() {
            (
                language::text(cx, "settings.integrations.music.ready"),
                ui::success(),
            )
        } else if status.player.is_some() {
            (
                language::text(cx, "settings.integrations.music.too_old"),
                ui::warning(),
            )
        } else {
            (
                language::text(cx, "settings.integrations.music.not_installed"),
                ui::faint(),
            )
        };
        let action = |id: &'static str, icon: IconName, label: String| {
            ActionButton::new(id)
                .small()
                .secondary()
                .icon(Icon::new(icon))
                .label(label)
                .disabled(busy)
        };
        section
            .child(h_flex().pb_2().child(ui::chip(state, color)))
            .child(row(
                language::text(cx, "settings.integrations.music.player"),
                status
                    .player
                    .as_ref()
                    .map(|path| path.display().to_string())
                    .unwrap_or_else(|| {
                        language::text(cx, "settings.integrations.music.player_missing")
                    }),
            ))
            .child(row(
                language::text(cx, "settings.integrations.music.instruments"),
                if status.samples {
                    language::text(cx, "settings.integrations.music.sampled")
                } else {
                    language::text(cx, "settings.integrations.music.synthesized")
                },
            ))
            .child(
                actions()
                    .mt_3()
                    .when(status.usable() && !status.samples, |d| {
                        d.child(
                            action(
                                "music-samples",
                                IconName::ArrowDown,
                                language::text(cx, "settings.integrations.music.samples"),
                            )
                            .tooltip(language::text(
                                cx,
                                "settings.integrations.music.samples_tooltip",
                            ))
                            .on_click(cx.listener(|this, _, _, cx| {
                                let label =
                                    language::text(cx, "settings.integrations.music.job_samples");
                                this.run_music(label, music::install_samples, cx)
                            })),
                        )
                    })
                    .when(status.app_owned, |d| {
                        d.child(
                            action(
                                "music-remove",
                                IconName::Trash,
                                language::text(cx, "settings.integrations.music.remove"),
                            )
                            .tooltip(language::text(
                                cx,
                                "settings.integrations.music.remove_tooltip",
                            ))
                            .on_click(cx.listener(|this, _, _, cx| {
                                let label =
                                    language::text(cx, "settings.integrations.music.job_remove");
                                this.run_music(label, music::remove, cx)
                            })),
                        )
                    })
                    .child(
                        action(
                            "music-docs",
                            IconName::ArrowUpRight,
                            language::text(cx, "settings.integrations.music.docs"),
                        )
                        .on_click(|_, _, cx| {
                            cx.open_url("https://github.com/Gentleman-Programming/gentle-stream")
                        }),
                    )
                    .child(
                        action(
                            "music-refresh",
                            IconName::RefreshCw,
                            language::text(cx, "settings.integrations.music.check_again"),
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.refresh_music(cx))),
                    )
                    .when(!status.usable() || status.outdated, |d| {
                        d.child(
                            ActionButton::new("music-install")
                                .small()
                                .primary()
                                .icon(Icon::new(IconName::ArrowDown))
                                .label(language::text(
                                    cx,
                                    if status.outdated {
                                        "settings.integrations.music.update"
                                    } else {
                                        "settings.integrations.music.install"
                                    },
                                ))
                                .disabled(busy)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let label = language::text(
                                        cx,
                                        "settings.integrations.music.job_install",
                                    );
                                    this.run_music(label, music::install, cx)
                                })),
                        )
                    }),
            )
            .when_some(self.music.job.clone(), |d, job| {
                d.child(
                    h_flex()
                        .pt_2()
                        .gap_2()
                        .text_xs()
                        .text_color(ui::muted())
                        .child(Spinner::new().xsmall().color(ui::accent_icon()))
                        .child(format!("{job}…")),
                )
            })
            .when(!self.music.log.is_empty(), |d| {
                d.child(
                    ui::well_box().mt_2().px_3().py_2().gap_0p5().children(
                        self.music
                            .log
                            .iter()
                            .map(|line| div().text_color(ui::muted()).child(line.clone())),
                    ),
                )
            })
            .when_some(self.music.note.clone(), |d, (text, ok)| {
                d.child(
                    div()
                        .pt_2()
                        .child(note(if ok { Tone::Success } else { Tone::Danger }, text)),
                )
            })
    }
}
