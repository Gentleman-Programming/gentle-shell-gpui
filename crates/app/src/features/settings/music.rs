//! Music: gentle-stream, found or installed here. Install (uv, Python 3.13
//! and the player in the app's own folder), the sampled instruments, and
//! Remove. The work itself is `setup::music`; playing is the title bar's ♪.
//! On Linux (WSL included) it also checks for PortAudio, the system library
//! the player needs to make sound, which the app can't install (sudo).

use crate::shared::button::ActionButton;
use gentle_core::backend::Backend;
use gpui_kit::assets::IconName;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Icon, Sizable as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::layout::{Tone, actions, note, row, section_described};
use super::{SettingsEvent, SettingsView};
use crate::features::backend;
use crate::features::setup::Words;
use crate::features::setup::music::{self, MusicStatus};
use crate::shared::{language, ui};

/// Install output lines kept on screen.
const LOG_KEEP: usize = 8;

#[derive(Default)]
pub(super) struct Music {
    status: Option<MusicStatus>,
    /// PortAudio where the player runs; `None` when not checked (macOS,
    /// Windows itself, or a Linux whose linker cache can't be read).
    portaudio: Option<PortAudio>,
    job: Option<String>,
    log: Vec<String>,
    /// The last job's own result ([`job_note`]). PortAudio's warning is not
    /// here: the chip and its row show it live, so "Check again" clears it.
    note: Option<(String, bool)>,
    task: Option<Task<()>>,
}

type Work = fn(&(dyn Fn(String) + Send + Sync), &Words) -> Result<(), String>;

/// Whether PortAudio (`libportaudio.so.2`) is in `place`'s linker cache.
/// gentle-stream installs without it, but `sounddevice` can't load it and
/// the player never sounds.
#[derive(Clone, Debug, PartialEq)]
struct PortAudio {
    place: Backend,
    found: bool,
}

/// Blocking: PortAudio where the player runs, when that is Linux (this
/// computer, or the backend agents run in).
fn portaudio() -> Option<PortAudio> {
    if !music::supported() {
        return None;
    }
    let place = backend::saved();
    let probe = gentle_core::music::PORTAUDIO_PROBE;
    let (succeeded, listing) = if place == Backend::Local {
        if !cfg!(target_os = "linux") {
            return None;
        }
        let mut command = pi_rpc::command("sh");
        command
            .args(["-c", probe])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        pi_rpc::output_within(&mut command, std::time::Duration::from_secs(10))?
    } else {
        backend::run(&place, "sh", &["-c", probe])?
    };
    let found = gentle_core::music::portaudio_listed(succeeded, &listing)?;
    Some(PortAudio { place, found })
}

/// Blocking: the player's status and PortAudio's.
fn look() -> (MusicStatus, Option<PortAudio>) {
    (music::status(), portaudio())
}

/// The note a finished job leaves: what the job itself did, never the
/// playback readiness (a removal or a sample download succeeded even when
/// PortAudio is missing; the chip and the PortAudio row say that).
fn job_note(label: &str, result: Result<(), String>, done: &str) -> (String, bool) {
    match result {
        Ok(()) => (format!("{label}: {done}"), true),
        Err(error) => (error, false),
    }
}

/// "PortAudio is missing in WSL · Ubuntu: on Debian or Ubuntu, run sudo apt
/// install libportaudio2".
fn portaudio_missing(place: &Backend, cx: &App) -> String {
    if *place == Backend::Local {
        return language::text(cx, "settings.integrations.music.portaudio_missing_here");
    }
    let name = place.label_text(&|key| language::text(cx, key));
    language::text(cx, "settings.integrations.music.portaudio_missing").replace("{}", &name)
}

impl SettingsView {
    pub(super) fn refresh_music(&mut self, cx: &mut Context<Self>) {
        self.music.task = Some(cx.spawn(async move |this, cx| {
            let (status, portaudio) = cx.background_executor().spawn(async { look() }).await;
            let _ = this.update(cx, |this, cx| {
                this.music.status = Some(status);
                this.music.portaudio = portaudio;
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
                    // Download progress lines replace each other.
                    if line.trim_start().ends_with(" MB")
                        && this.music.log.last().is_some_and(|l| l.ends_with(" MB"))
                    {
                        this.music.log.pop();
                    }
                    this.music.log.push(line);
                    let extra = this.music.log.len().saturating_sub(LOG_KEEP);
                    this.music.log.drain(..extra);
                    cx.notify();
                });
                if alive.is_err() {
                    return;
                }
            }
            let result = done.await;
            let (status, portaudio) = cx.background_executor().spawn(async { look() }).await;
            let _ = this.update(cx, |this, cx| {
                this.music.job = None;
                this.music.status = Some(status);
                this.music.portaudio = portaudio;
                let done = language::text(cx, "settings.integrations.music.done");
                this.music.note = Some(job_note(&label, result, &done));
                // The title bar's ♪ appears or goes.
                cx.emit(SettingsEvent::MusicChanged);
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn music_section(&self, cx: &mut Context<Self>) -> Div {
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
        let portaudio = self.music.portaudio.as_ref().map(|p| {
            if p.found {
                language::text(cx, "settings.integrations.music.portaudio_found")
            } else {
                portaudio_missing(&p.place, cx)
            }
        });
        let silent = self.music.portaudio.as_ref().is_some_and(|p| !p.found);
        let (state, color) = if status.usable() && silent {
            (
                language::text(cx, "settings.integrations.music.no_audio"),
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
            .when_some(portaudio, |d, value| {
                d.child(row(
                    language::text(cx, "settings.integrations.music.portaudio"),
                    value,
                ))
            })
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
                    .when(!status.usable(), |d| {
                        d.child(
                            ActionButton::new("music-install")
                                .small()
                                .primary()
                                .icon(Icon::new(IconName::ArrowDown))
                                .label(language::text(cx, "settings.integrations.music.install"))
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

#[cfg(test)]
mod tests {
    use super::job_note;

    #[test]
    fn a_finished_job_reports_its_own_result() {
        assert_eq!(
            job_note("Install", Ok(()), "Done"),
            ("Install: Done".to_string(), true)
        );
    }

    #[test]
    fn a_failed_job_reports_its_error() {
        assert_eq!(
            job_note("Remove", Err("no access".to_string()), "Done"),
            ("no access".to_string(), false)
        );
    }
}
