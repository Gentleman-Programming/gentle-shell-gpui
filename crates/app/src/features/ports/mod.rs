//! The local ports dock: listening TCP ports and their owning processes on
//! this machine. Load on first use or Reload, hiding system services by
//! default. Windows only for now: elsewhere it says so.

use std::collections::{HashMap, HashSet};

use gentle_core::ports::{self, Process};
use gpui_kit::assets::IconName;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::ButtonVariant;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::platform::ports::{self as system_ports, Outcome, Snapshot, Stop, Target};
use crate::shared::button::ActionButton;
use crate::shared::ui::ScrollArea as _;
use crate::shared::{language, ui};

pub enum PortsEvent {
    Close,
}

impl EventEmitter<PortsEvent> for PortsView {}

enum State {
    Unsupported,
    Loading,
    Loaded(Snapshot),
    Failed(String),
}

#[derive(Default)]
struct Attempt {
    force: Option<Target>,
    no_window: bool,
    ports_changed: bool,
    error: Option<String>,
}

pub struct PortsView {
    state: State,
    show_system: bool,
    busy: HashSet<u32>,
    attempts: HashMap<u32, Attempt>,
    changed: bool,
    _load: Task<()>,
}

impl PortsView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let mut view = Self {
            state: State::Unsupported,
            show_system: false,
            busy: HashSet::new(),
            attempts: HashMap::new(),
            changed: false,
            _load: Task::ready(()),
        };
        view.reload(cx);
        view
    }

    /// Read the listening ports again, off the main thread.
    fn reload(&mut self, cx: &mut Context<Self>) {
        if !system_ports::SUPPORTED {
            self.state = State::Unsupported;
            return;
        }
        // Keep the rows on screen while they are read again.
        if !matches!(self.state, State::Loaded(_)) {
            self.state = State::Loading;
        }
        // Replacing the task drops (cancels) any read still in flight.
        self._load = cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { system_ports::snapshot() })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.state = match result {
                    Ok(snapshot) => {
                        // A retained Force target pins the process object, so its PID cannot be reused.
                        this.attempts
                            .retain(|pid, _| ports::still_listening(*pid, &snapshot.rows));
                        State::Loaded(snapshot)
                    }
                    Err(error) => State::Failed(error_text(&error, cx)),
                };
                cx.notify();
            });
        });
        cx.notify();
    }

    fn confirm(&mut self, process: Process, window: &mut Window, cx: &mut Context<Self>) {
        let pid = process.pid;
        if !ports::can_stop(&process, std::process::id()) || !self.busy.insert(pid) {
            return;
        }
        self.changed = false;
        let force = self
            .attempts
            .get(&pid)
            .and_then(|attempt| attempt.force.clone());
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    if let Some(mut target) = force {
                        target.process.ports = process.ports;
                        Ok(system_ports::current(&target)?.then_some((target, Stop::Force)))
                    } else {
                        Ok(system_ports::prepare(process)?.map(|target| (target, Stop::Graceful)))
                    }
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy.remove(&pid);
                match result {
                    Ok(Some((target, mode))) => Self::open_confirmation(target, mode, window, cx),
                    Ok(None) => this.target_changed(pid, cx),
                    Err(error) => this.record_error(pid, error, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn open_confirmation(target: Target, mode: Stop, window: &mut Window, cx: &mut Context<Self>) {
        let process = &target.process;
        let name = process_name(process, cx);
        let heading = stop_title(mode, cx).replacen("{}", &name, 1);
        let detail = language::text(cx, "ports.stop.confirmation")
            .replacen("{}", &process.pid.to_string(), 1)
            .replacen(
                "{}",
                &port_labels(process).collect::<Vec<_>>().join(", "),
                1,
            );
        let description = format!("{name}\n{detail}");
        let ok = stop_label(mode, cx);
        let cancel = language::text(cx, "ports.stop.cancel");
        let this = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (this, target) = (this.clone(), target.clone());
            alert
                .title(heading.clone())
                .description(description.clone())
                .ok_text(ok.clone())
                .ok_variant(ButtonVariant::Danger)
                .cancel_text(cancel.clone())
                .show_cancel(true)
                .on_ok(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.stop(target.clone(), mode, cx));
                    true
                })
        });
    }

    fn stop(&mut self, target: Target, mode: Stop, cx: &mut Context<Self>) {
        let pid = target.process.pid;
        if !self.busy.insert(pid) {
            return;
        }
        self.changed = false;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let confirmed = target.clone();
            let result = cx
                .background_executor()
                .spawn(async move { system_ports::stop(&confirmed, mode) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.busy.remove(&pid);
                match result {
                    Ok(Outcome::Changed) => {
                        this.target_changed(pid, cx);
                        return;
                    }
                    Ok(Outcome::Stopped) => {
                        this.attempts.remove(&pid);
                    }
                    Ok(
                        outcome @ (Outcome::Pending(_)
                        | Outcome::NoGracefulStop
                        | Outcome::PortsChanged),
                    ) => {
                        let no_window = matches!(outcome, Outcome::NoGracefulStop);
                        let ports_changed = matches!(outcome, Outcome::PortsChanged);
                        if ports_changed {
                            this.state = State::Loading;
                        }
                        let error = match outcome {
                            Outcome::Pending(error) => error,
                            _ => None,
                        };
                        this.attempts.insert(
                            pid,
                            Attempt {
                                force: Some(target),
                                no_window,
                                ports_changed,
                                error: error.map(|error| error_text(&error, cx)),
                            },
                        );
                    }
                    Err(error) => this.record_error(pid, error, cx),
                }
                this.reload(cx);
            });
        })
        .detach();
    }

    fn target_changed(&mut self, pid: u32, cx: &mut Context<Self>) {
        self.attempts.remove(&pid);
        self.changed = true;
        self.reload(cx);
    }

    fn record_error(&mut self, pid: u32, error: std::io::Error, cx: &App) {
        self.attempts.entry(pid).or_default().error = Some(error_text(&error, cx));
    }

    fn render_card(
        &self,
        process: &Process,
        memory: Option<u64>,
        uptime: Option<u64>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pid = process.pid;
        let name = process_name(process, cx);
        let mut details = language::text(cx, "ports.pid").replacen("{}", &pid.to_string(), 1);
        for detail in [
            memory.map(ports::format_process_memory),
            uptime.map(ports::format_process_uptime),
        ]
        .into_iter()
        .flatten()
        {
            details.push_str(" · ");
            details.push_str(&detail);
        }
        let addresses = process
            .addresses
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        let tip = format!("{name}\n{details}\n{addresses}");
        let attempt = self.attempts.get(&pid);
        let force = attempt.is_some_and(|attempt| attempt.force.is_some());
        let mode = if force { Stop::Force } else { Stop::Graceful };
        let busy = self.busy.contains(&pid);
        let target = process.clone();
        ui::card()
            .id(("ports-card", pid))
            .min_w_0()
            .gap_1()
            .p_2()
            .tooltip(move |window, cx| ui::tooltip(tip.clone()).build(window, cx))
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .gap_2()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .child(
                                div()
                                    .truncate()
                                    .text_sm()
                                    .text_color(ui::fg())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(name),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_xs()
                                    .text_color(ui::faint())
                                    .child(details),
                            ),
                    )
                    .when(pid == std::process::id(), |header| {
                        header.child(
                            ui::chip(language::text(cx, "ports.this_app"), ui::muted()).flex_none(),
                        )
                    })
                    .when(ports::can_stop(process, std::process::id()), |header| {
                        let label = stop_label(mode, cx);
                        header.child(
                            ActionButton::new(("ports-stop", pid))
                                .flex_none()
                                .danger()
                                .xsmall()
                                .label(label.clone())
                                .when(!force, |button| button.icon(Icon::new(IconName::Power)))
                                .tooltip(label)
                                .loading(busy)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.confirm(target.clone(), window, cx)
                                })),
                        )
                    }),
            )
            .child(
                h_flex()
                    .min_w_0()
                    .flex_wrap()
                    .gap_1()
                    .children(port_labels(process).map(|label| ui::chip(label, ui::muted()))),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(ui::faint())
                    .child(addresses),
            )
            .when(force, |card| {
                card.child(div().text_xs().text_color(ui::muted()).child(
                    if attempt.is_some_and(|attempt| attempt.ports_changed) {
                        language::text(cx, "ports.force.ports_changed")
                    } else if attempt.is_some_and(|attempt| attempt.no_window) {
                        language::text(cx, "ports.stop.no_window")
                    } else {
                        language::text(cx, "ports.stop.still_running")
                    },
                ))
            })
            .when_some(
                attempt.and_then(|attempt| attempt.error.as_deref()),
                |card, error| {
                    card.child(
                        div().text_xs().text_color(ui::danger()).child(
                            language::text(cx, "ports.stop.failed").replacen("{}", error, 1),
                        ),
                    )
                },
            )
            .into_any_element()
    }

    fn render_body(&self, cards: &[Process], cx: &mut Context<Self>) -> AnyElement {
        let note = |text: String| {
            div()
                .py_6()
                .text_sm()
                .text_color(ui::muted())
                .child(text)
                .into_any_element()
        };
        match &self.state {
            State::Unsupported => note(language::text(cx, "ports.unsupported")),
            State::Loading => note(language::text(cx, "ports.loading")),
            State::Failed(error) => {
                note(language::text(cx, "ports.failed").replacen("{}", error, 1))
            }
            State::Loaded(_) if cards.is_empty() => note(language::text(cx, "ports.empty")),
            State::Loaded(snapshot) => v_flex()
                .min_w_0()
                .gap_2()
                .children(cards.iter().map(|process| {
                    let memory = snapshot.memory_by_pid.get(&process.pid).copied();
                    let uptime = snapshot.uptime_seconds(process.pid);
                    self.render_card(process, memory, uptime, cx)
                }))
                .into_any_element(),
        }
    }

    fn status(&self, cards: &[Process], cx: &App) -> String {
        let State::Loaded(snapshot) = &self.state else {
            return String::new();
        };
        let shown: usize = cards.iter().map(|process| process.ports.len()).sum();
        let hidden = snapshot.rows.len() - shown;
        let processes = language::text(
            cx,
            if cards.len() == 1 {
                "ports.status.process.one"
            } else {
                "ports.status.process.other"
            },
        )
        .replacen("{}", &cards.len().to_string(), 1);
        let ports = language::text(
            cx,
            if shown == 1 {
                "ports.status.one"
            } else {
                "ports.status.other"
            },
        )
        .replacen("{}", &shown.to_string(), 1);
        let count = format!("{processes} · {ports}");
        if hidden == 0 {
            count
        } else {
            format!(
                "{count} · {}",
                language::text(cx, "ports.status.hidden").replacen("{}", &hidden.to_string(), 1)
            )
        }
    }
}

fn process_name(process: &Process, cx: &App) -> String {
    process
        .name
        .clone()
        .unwrap_or_else(|| language::text(cx, "ports.unknown_process"))
}

fn port_labels(process: &Process) -> impl Iterator<Item = String> + '_ {
    process.ports.iter().map(|port| format!(":{port}"))
}

fn stop_label(mode: Stop, cx: &App) -> String {
    match mode {
        Stop::Graceful => language::text(cx, "ports.stop.label"),
        Stop::Force => language::text(cx, "ports.force.label"),
    }
}

fn stop_title(mode: Stop, cx: &App) -> String {
    match mode {
        Stop::Graceful => language::text(cx, "ports.stop.title"),
        Stop::Force => language::text(cx, "ports.force.title"),
    }
}

impl Render for PortsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let busy = matches!(self.state, State::Loading);
        let supported = !matches!(self.state, State::Unsupported);
        let subtitle = language::text(cx, "ports.subtitle");
        let cards = match &self.state {
            State::Loaded(snapshot) => {
                let mut cards = ports::processes(&snapshot.rows);
                cards.retain(|process| self.show_system || !process.system);
                ports::sort_processes_by_start(&mut cards, &snapshot.ancestry);
                cards
            }
            _ => Vec::new(),
        };
        let status = self.status(&cards, cx);
        let body = self.render_body(&cards, cx);
        v_flex()
            .size_full()
            .min_w_0()
            .min_h_0()
            .child(
                ui::screen_header()
                    .flex_none()
                    .px_3()
                    .gap_2()
                    .child(Icon::new(IconName::Network).small().text_color(ui::muted()))
                    .child(
                        div()
                            .id("ports-title")
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(ui::fg())
                            .tooltip(move |window, cx| {
                                ui::tooltip(subtitle.clone()).build(window, cx)
                            })
                            .child(language::text(cx, "ports.title")),
                    )
                    .child(
                        div().flex_none().child(
                            ActionButton::new("ports-close")
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::X))
                                .tooltip(language::text(cx, "ports.close"))
                                .on_click(cx.listener(|_, _, _, cx| cx.emit(PortsEvent::Close))),
                        ),
                    ),
            )
            .child(
                div()
                    .id("ports-body")
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .scroll_y()
                    .p_2()
                    .child(body),
            )
            .when(supported, |dock| {
                dock.child(
                    v_flex()
                        .flex_none()
                        .min_w_0()
                        .px_3()
                        .py_2()
                        .gap_2()
                        .border_t_1()
                        .border_color(ui::border())
                        .when(self.changed, |footer| {
                            footer.child(
                                div()
                                    .text_xs()
                                    .text_color(ui::muted())
                                    .child(language::text(cx, "ports.stop.changed")),
                            )
                        })
                        .when(!status.is_empty(), |footer| {
                            footer.child(div().text_xs().text_color(ui::faint()).child(status))
                        })
                        .child(
                            h_flex()
                                .min_w_0()
                                .flex_wrap()
                                .gap_2()
                                .child(
                                    Checkbox::new("ports-show-system")
                                        .small()
                                        .checked(self.show_system)
                                        .label(language::text(cx, "ports.show_system"))
                                        .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                            this.show_system = *checked;
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    ActionButton::new("ports-reload")
                                        .primary()
                                        .small()
                                        .icon(Icon::new(IconName::RefreshCw))
                                        .label(language::text(cx, "ports.reload"))
                                        .loading(busy)
                                        .on_click(cx.listener(|this, _, _, cx| this.reload(cx))),
                                ),
                        ),
                )
            })
    }
}

/// What a failed read or stop says: the app's own errors come from the
/// catalogs, native OS errors as the system words them.
fn error_text(error: &std::io::Error, cx: &App) -> String {
    if error
        .get_ref()
        .is_some_and(|e| e.is::<system_ports::TableKeptChanging>())
    {
        language::text(cx, "ports.table_changing")
    } else {
        error.to_string()
    }
}
