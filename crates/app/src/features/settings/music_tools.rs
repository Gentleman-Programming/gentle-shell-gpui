//! Music's player tools block, drawn with the external player: mpv and
//! yt-dlp on this computer, with what each one offers. The work is
//! `setup::player_tools`.

use crate::shared::button::ActionButton;
use gentle_core::player_tools::{Button, PlayerTool};
use gpui_kit::assets::IconName;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::SettingsView;
use super::layout::{Tone, actions, note, stacked};
use crate::features::setup::player_tools::{self, ToolStatus};
use crate::features::setup::{Fix, Status, Words};
use crate::shared::{language, ui};

/// Install output lines kept on screen.
const LOG_KEEP: usize = 8;

#[derive(Default)]
pub(super) struct Tools {
    /// `None` until the first look finishes.
    found: Option<Vec<ToolStatus>>,
    job: Option<String>,
    log: Vec<String>,
    note: Option<(String, bool)>,
    look: Option<Task<()>>,
    work: Option<Task<()>>,
}

/// Add an install's output line, keeping the tail. Download progress lines
/// replace each other.
pub(super) fn push_line(log: &mut Vec<String>, line: String) {
    if line.trim_start().ends_with(" MB") && log.last().is_some_and(|l| l.ends_with(" MB")) {
        log.pop();
    }
    log.push(line);
    let extra = log.len().saturating_sub(LOG_KEEP);
    log.drain(..extra);
}

#[derive(Clone, Copy)]
enum Job {
    Install(PlayerTool),
    /// Delete the app's yt-dlp.
    Remove,
}

impl SettingsView {
    pub(super) fn refresh_player_tools(&mut self, cx: &mut Context<Self>) {
        let words = Words::read(cx);
        self.music.tools.look = Some(cx.spawn(async move |this, cx| {
            let found = cx
                .background_executor()
                .spawn(async move { player_tools::status(&words) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.music.tools.found = Some(found);
                cx.notify();
            });
        }));
    }

    fn run_player_tool(&mut self, label: String, job: Job, cx: &mut Context<Self>) {
        let tools = &mut self.music.tools;
        if tools.job.is_some() {
            return;
        }
        tools.job = Some(label.clone());
        tools.log.clear();
        tools.note = None;
        let (tx, rx) = async_channel::unbounded::<String>();
        let words = Words::read(cx);
        self.music.tools.work = Some(cx.spawn(async move |this, cx| {
            let done = cx.background_executor().spawn(async move {
                let log = move |line: String| {
                    let _ = tx.send_blocking(line);
                };
                let result = match job {
                    Job::Install(tool) => player_tools::install(tool, &log, &words),
                    Job::Remove => player_tools::remove_ytdlp(&log, &words),
                };
                (result, player_tools::status(&words))
            });
            while let Ok(line) = rx.recv().await {
                let alive = this.update(cx, |this, cx| {
                    push_line(&mut this.music.tools.log, line);
                    cx.notify();
                });
                if alive.is_err() {
                    return;
                }
            }
            let (result, found) = done.await;
            let _ = this.update(cx, |this, cx| {
                let done = language::text(cx, "settings.integrations.music.done");
                let tools = &mut this.music.tools;
                tools.job = None;
                // A look started before the job would put old facts back.
                tools.look = None;
                tools.found = Some(found);
                tools.note = Some(match result {
                    Ok(()) => (format!("{label}: {done}"), true),
                    Err(error) => (error, false),
                });
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn player_tools_block(&self, cx: &mut Context<Self>) -> Div {
        let tools = &self.music.tools;
        let mut body = v_flex().w_full().gap_3();
        match &tools.found {
            None => {
                body = body.child(
                    h_flex()
                        .gap_2()
                        .text_xs()
                        .text_color(ui::muted())
                        .child(Spinner::new().xsmall().color(ui::accent_icon()))
                        .child(language::text(
                            cx,
                            "settings.integrations.music.tools.looking",
                        )),
                );
            }
            Some(found) => {
                for (index, tool) in found.iter().enumerate() {
                    body = body.child(self.player_tool_row(index, tool, cx));
                }
            }
        }
        let body = body
            .child(
                actions().child(
                    ActionButton::new("music-tools-refresh")
                        .small()
                        .secondary()
                        .icon(Icon::new(IconName::RefreshCw))
                        .label(language::text(
                            cx,
                            "settings.integrations.music.check_again",
                        ))
                        .disabled(tools.job.is_some())
                        .on_click(cx.listener(|this, _, _, cx| this.refresh_player_tools(cx))),
                ),
            )
            .when_some(tools.job.clone(), |d, job| {
                d.child(
                    h_flex()
                        .gap_2()
                        .text_xs()
                        .text_color(ui::muted())
                        .child(Spinner::new().xsmall().color(ui::accent_icon()))
                        .child(format!("{job}…")),
                )
            })
            .when(!tools.log.is_empty(), |d| {
                d.child(
                    ui::well_box().px_3().py_2().gap_0p5().children(
                        tools
                            .log
                            .iter()
                            .map(|line| div().text_color(ui::muted()).child(line.clone())),
                    ),
                )
            })
            .when_some(tools.note.clone(), |d, (text, ok)| {
                d.child(note(if ok { Tone::Success } else { Tone::Danger }, text))
            });
        stacked(
            language::text(cx, "settings.integrations.music.tools.title"),
            Some(language::text(cx, "settings.integrations.music.tools.hint").into()),
            body,
        )
    }

    fn player_tool_row(&self, index: usize, found: &ToolStatus, cx: &mut Context<Self>) -> Div {
        let tool = found.tool;
        let program = tool.program();
        let busy = self.music.tools.job.is_some();
        let (chip, color, text) = match &found.status {
            Status::Ok(text) => ("onboarding.chip.ready", ui::success(), text),
            Status::Missing(text) => ("onboarding.chip.missing", ui::faint(), text),
            Status::Outdated(text) => ("onboarding.chip.outdated", ui::warning(), text),
            Status::Failed(text) => ("onboarding.chip.failed", ui::danger(), text),
        };
        let command = match &found.fix {
            Fix::Terminal(command) => Some(command.clone()),
            _ => None,
        };
        let url = match found.fix {
            Fix::Page(url) => url,
            _ => "",
        };
        let mut row = h_flex().w_full().flex_wrap().gap_2().items_center().child(
            v_flex()
                .flex_1()
                .min_w(rems(180. / 16.))
                .gap_0p5()
                .child(
                    h_flex()
                        .gap_2()
                        .child(div().text_sm().text_color(ui::fg()).child(program))
                        .child(ui::chip(language::text(cx, chip), color)),
                )
                .child(
                    div()
                        .text_size(ui::code_rems(12.))
                        .font_family(ui::mono())
                        .text_color(ui::muted())
                        .child(text.clone()),
                ),
        );
        for button in found.buttons() {
            let (id, icon, key) = match button {
                Button::Install => (
                    "music-tool-install",
                    IconName::ArrowDown,
                    "settings.integrations.music.tools.install",
                ),
                Button::Update => (
                    "music-tool-update",
                    IconName::RefreshCw,
                    "settings.integrations.music.tools.update",
                ),
                Button::Remove => (
                    "music-tool-remove",
                    IconName::Trash,
                    "settings.integrations.music.remove",
                ),
                Button::CopyCommand => (
                    "music-tool-copy",
                    IconName::Copy,
                    "onboarding.action.copy_command",
                ),
                Button::OpenPage => (
                    "music-tool-page",
                    IconName::ArrowUpRight,
                    "onboarding.action.open_page",
                ),
            };
            let element = ActionButton::new((id, index))
                .small()
                .secondary()
                .icon(Icon::new(icon))
                .label(language::text(cx, key));
            // The job it starts, and the key that names it.
            let work = match button {
                Button::Install => Some((
                    Job::Install(tool),
                    "settings.integrations.music.job_install",
                )),
                Button::Update => Some((
                    Job::Install(tool),
                    "settings.integrations.music.tools.job_update",
                )),
                Button::Remove => Some((Job::Remove, "settings.integrations.music.job_remove")),
                Button::CopyCommand | Button::OpenPage => None,
            };
            let element = match (work, command.clone()) {
                (Some((job, key)), _) => {
                    element
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let label = format!("{} {program}", language::text(cx, key));
                            this.run_player_tool(label, job, cx)
                        }))
                }
                (None, Some(command)) => element.on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(command.clone()));
                }),
                (None, None) => element
                    .tooltip(url)
                    .on_click(move |_, _, cx| cx.open_url(url)),
            };
            row = row.child(element);
        }
        v_flex()
            .w_full()
            .gap_1p5()
            .child(row)
            .when_some(command, |d, command| {
                d.child(ui::well_box().px_3().py_2().child(command))
            })
    }
}
