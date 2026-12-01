//! Read-only discovery screen. Opening it does not create or attach an agent.
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Icon, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{AgentStatus, ExternalDiscovery, ProcessState, Session, Snapshot, State};
use crate::shared::ui;

const MAX_ROWS: usize = 200;

pub struct Close;

pub struct ExternalSessionsView {
    source: Option<String>,
    _subscription: Subscription,
}

impl EventEmitter<Close> for ExternalSessionsView {}

impl ExternalSessionsView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            source: None,
            _subscription: cx.observe_global::<ExternalDiscovery>(|_, cx| cx.notify()),
        }
    }
}

fn row_status(row: &Session, state: &State) -> (&'static str, Hsla) {
    if matches!(state, State::Unavailable(_)) {
        ("Last seen", ui::muted())
    } else if row.process_state == ProcessState::Suspended {
        ("Suspended", ui::warning())
    } else if row.status == AgentStatus::Working {
        ("Working", ui::accent())
    } else {
        ("Idle", ui::muted())
    }
}

fn session_row(row: &Session, state: &State) -> impl IntoElement {
    let (label, color) = row_status(row, state);
    h_flex()
        .gap_3()
        .px_3()
        .py_2()
        .rounded_md()
        .bg(ui::well())
        .child(Icon::new(IconName::Bot).small().text_color(ui::muted()))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(
                    div()
                        .truncate()
                        .text_sm()
                        .text_color(ui::fg())
                        .child(row.model.clone().unwrap_or_else(|| "External agent".into())),
                )
                .child(
                    div()
                        .truncate()
                        .text_xs()
                        .text_color(ui::muted())
                        .child(row.cwd.clone()),
                )
                .child(
                    div()
                        .truncate()
                        .text_xs()
                        .text_color(ui::faint())
                        .child(format!("PID {} · {}", row.pid, row.instance_id)),
                ),
        )
        .child(ui::chip(label, color).flex_shrink_0())
}

fn source_section(id: &str, snapshot: &Snapshot, remaining: &mut usize) -> Div {
    let (label, color) = match &snapshot.state {
        State::Loading => ("Connecting", ui::muted()),
        State::Ready => ("Ready", ui::accent()),
        State::Unavailable(_) => ("Unavailable", ui::warning()),
    };
    let count = snapshot.sessions.len().min(*remaining);
    *remaining -= count;
    v_flex()
        .gap_2()
        .p_3()
        .rounded_lg()
        .border_1()
        .border_color(ui::border())
        .child(
            h_flex()
                .gap_2()
                .child(
                    Icon::new(if id == "local" {
                        IconName::SquareTerminal
                    } else {
                        IconName::Globe
                    })
                    .small()
                    .text_color(ui::muted()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(snapshot.label.clone()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(ui::muted())
                        .child(format!("{} sessions", snapshot.sessions.len())),
                )
                .child(ui::chip(label, color)),
        )
        .when_some(
            match &snapshot.state {
                State::Unavailable(error) => Some(error.clone()),
                _ => None,
            },
            |d, error| d.child(div().text_xs().text_color(ui::warning()).child(error)),
        )
        .when(snapshot.sessions.is_empty(), |d| {
            d.child(
                div()
                    .py_2()
                    .text_xs()
                    .text_color(ui::muted())
                    .child(match &snapshot.state {
                        State::Loading => "Looking for sessions…",
                        State::Ready => "No running sessions found.",
                        State::Unavailable(_) => "No last-known sessions.",
                    }),
            )
        })
        .children(
            snapshot
                .sessions
                .iter()
                .take(count)
                .map(|row| session_row(row, &snapshot.state)),
        )
        .when(count < snapshot.sessions.len(), |d| {
            d.child(
                div()
                    .text_xs()
                    .text_color(ui::muted())
                    .child("More sessions — select a machine to narrow the list."),
            )
        })
}

impl Render for ExternalSessionsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let catalog = cx.try_global::<ExternalDiscovery>();
        let ids = catalog
            .map(|c| c.sources.keys().cloned().collect::<Vec<_>>())
            .unwrap_or_default();
        let mut remaining = MAX_ROWS;
        let sections: Vec<_> = catalog
            .into_iter()
            .flat_map(|c| c.sources.iter())
            .filter(|(id, _)| {
                self.source
                    .as_ref()
                    .is_none_or(|selected| selected == *id)
            })
            .map(|(id, snapshot)| source_section(id, snapshot, &mut remaining))
            .collect();
        let error = catalog.and_then(|c| c.configuration_error.clone());
        let mut filters = vec![None];
        filters.extend(ids.into_iter().map(Some));
        let filters: Vec<_> = filters
            .into_iter()
            .enumerate()
            .map(|(ix, id)| {
                let active = self.source == id;
                let label = id.clone().unwrap_or_else(|| "All machines".into());
                Button::new(("external-source", ix))
                    .small()
                    .ghost()
                    .label(label)
                    .selected(active)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.source = id.clone();
                        cx.notify();
                    }))
            })
            .collect();
        let (backdrop, panel) = ui::workspace_screen(Some(760.));
        backdrop.occlude().child(ui::pop_in(
            "external-sessions-screen",
            panel
                .w_full()
                .max_w(rems(760. / 16.))
                .child(
                    ui::screen_header()
                        .child(Icon::new(IconName::Globe).small().text_color(ui::muted()))
                        .child(
                            div()
                                .flex_1()
                                .text_base()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("External sessions"),
                        )
                        .child(
                            Button::new("external-sessions-close")
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::X))
                                .on_click(cx.listener(|_, _, _, cx| cx.emit(Close))),
                        ),
                )
                .child(
                    div()
                        .id("external-filters")
                        .child(h_flex().flex_wrap().gap_1().px_4().py_3().children(filters)),
                )
                .child(
                    div()
                        .id("external-sessions-body")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .px_4()
                        .pb_4()
                        .child(
                            v_flex()
                                .gap_3()
                                .when_some(error, |d, error| {
                                    d.child(div().text_sm().text_color(ui::warning()).child(error))
                                })
                                .when(sections.is_empty(), |d| {
                                    d.child(div().py_4().text_sm().text_color(ui::muted()).child(
                                        "No discovery sources configured. Set GENTLE_BRIDGE_DISCOVERY_BIN and GENTLE_BRIDGE_CLI before launching the desktop.",
                                    ))
                                })
                                .children(sections),
                        ),
                )
                .child(
                    div()
                        .px_4()
                        .py_3()
                        .border_t_1()
                        .border_color(ui::border())
                        .text_xs()
                        .text_color(ui::muted())
                        .child("Read-only discovery · refreshes automatically · closing this view does not stop agents."),
                ),
        ))
    }
}
