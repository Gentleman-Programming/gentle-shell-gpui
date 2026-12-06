//! The selected profile: its scope card, the notes the screen must show and
//! the route table.

use crate::shared::button::ActionButton;
use gentle_core::profiles::{
    ORCHESTRATOR, OrchestratorMode, PinRead, format_selection, is_review_role, pin_notes,
    unmatched_notes,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::Input;
use gpui_kit::component::{Icon, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::features::profiles::{ALL_ROW, ProfilesView};
use crate::shared::language;
use crate::shared::ui;

use super::{EFFORT_W, TIER_W, route_cells, route_columns, route_name_column};

impl ProfilesView {
    fn render_row(&self, key: &str, cx: &mut Context<Self>) -> AnyElement {
        let (label, hint) = match key {
            ORCHESTRATOR => (
                language::text(cx, "profiles.row.orchestrator"),
                Some("settings.json".to_string()),
            ),
            ALL_ROW => (
                language::text(cx, "profiles.row.every_agent"),
                Some(language::text(cx, "profiles.row.sets_all")),
            ),
            k if is_review_role(k) => (
                k.to_string(),
                Some(language::text(cx, "profiles.row.review_role")),
            ),
            k => (k.to_string(), None),
        };
        let custom = self.custom_target.as_deref() == Some(key);
        let row = v_flex()
            // An id, so the row lights up as the pointer enters it.
            .id(SharedString::from(format!("route-row-{key}")))
            .rounded_lg()
            .hover(|s| s.bg(ui::surface_hover()))
            .when(custom, |d| d.bg(ui::raised()))
            .child(
                route_columns()
                    .px_2()
                    .py_1p5()
                    .child(
                        // The hint sits under the name so the column stays
                        // narrow enough for the name itself.
                        route_name_column()
                            .child(
                                div()
                                    .truncate()
                                    .font_family(ui::mono())
                                    .text_size(ui::code_rems(12.))
                                    .text_color(if key == ALL_ROW {
                                        ui::muted()
                                    } else {
                                        ui::fg()
                                    })
                                    .child(label),
                            )
                            .when_some(hint, |d, hint| {
                                d.child(
                                    div()
                                        .truncate()
                                        .text_xs()
                                        .text_color(ui::muted())
                                        .child(hint),
                                )
                            }),
                    )
                    .child(
                        route_cells()
                            .child(self.render_model_cell(key, cx))
                            .child(self.render_effort_cell(key, cx))
                            .child(self.render_tier_cell(key, cx)),
                    ),
            )
            .when(custom, |d| {
                d.child(
                    h_flex()
                        .px_2()
                        .pb_2()
                        .gap_2()
                        .child(
                            ui::field()
                                .flex_1()
                                .min_w_0()
                                .child(Input::new(&self.custom_input).appearance(false).small()),
                        )
                        .child(
                            ActionButton::new("custom-apply")
                                .small()
                                .outline()
                                .icon(Icon::new(IconName::Check))
                                .label(language::text(cx, "profiles.row.set"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.submit_custom(window, cx)
                                })),
                        )
                        .child(
                            ActionButton::new("custom-cancel")
                                .small()
                                .label(language::text(cx, "profiles.cancel"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.custom_target = None;
                                    cx.notify();
                                })),
                        ),
                )
            });
        ui::appear(SharedString::from(format!("route-{key}")), row).into_any_element()
    }

    /// One choice of a workflow setting: outlined when chosen, in `warning`
    /// when the chosen one is not saved yet.
    fn workflow_option(
        &self,
        cx: &App,
        id: String,
        label: &'static str,
        tooltip: &'static str,
        on: bool,
        edited: bool,
    ) -> ActionButton {
        ActionButton::new(SharedString::from(id))
            .xsmall()
            .when(on, |b| b.outline().selected(true))
            .when(!on, |b| b.ghost())
            .when(on && edited, |b| b.text_color(ui::warning()))
            .label(language::text(cx, label))
            .tooltip(language::text(cx, tooltip))
            .disabled(self.busy)
    }

    /// The shown profile's orchestrator mode (gentle-pi's per-profile
    /// `workflow`), edited in the draft like a route.
    fn render_mode(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let edited = self.draft_mode != self.stored_mode;
        let option = |mode: OrchestratorMode, label: &'static str, tooltip: &'static str| {
            self.workflow_option(
                cx,
                format!("mode-{}", mode.as_str()),
                label,
                tooltip,
                self.draft_mode == mode,
                edited,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.draft_mode = mode;
                cx.notify();
            }))
        };
        let organic = option(
            OrchestratorMode::Organic,
            "profiles.mode.organic",
            "profiles.mode.organic_tip",
        );
        let delegation = option(
            OrchestratorMode::FullDelegation,
            "profiles.mode.full_delegation",
            "profiles.mode.full_delegation_tip",
        );
        h_flex()
            .gap_2()
            .text_xs()
            .text_color(ui::muted())
            .child(language::text(cx, "profiles.mode.label"))
            .child(organic)
            .child(delegation)
    }

    /// The shown profile's Controlled Engineering option (stored beside the
    /// mode in its `workflow` entry), edited in the draft like the mode.
    fn render_controlled(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let edited = self.draft_controlled != self.stored_controlled;
        let option = |enabled: bool, label: &'static str, tooltip: &'static str| {
            self.workflow_option(
                cx,
                format!("controlled-{label}"),
                label,
                tooltip,
                self.draft_controlled == enabled,
                edited,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.draft_controlled = enabled;
                cx.notify();
            }))
        };
        let off = option(
            false,
            "profiles.controlled.off",
            "profiles.controlled.off_tip",
        );
        let on = option(true, "profiles.controlled.on", "profiles.controlled.on_tip");
        h_flex()
            .gap_2()
            .text_xs()
            .text_color(ui::muted())
            .child(language::text(cx, "profiles.controlled.label"))
            .child(off)
            .child(on)
    }

    fn render_scope(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let name = self.selected.clone().unwrap_or_default();
        let mut parts: Vec<(String, Hsla)> = Vec::new();
        if self.in_session.as_deref() == Some(name.as_str()) {
            parts.push((
                language::text(cx, "profiles.scope.used_in_session"),
                ui::success(),
            ));
        }
        if self.file.active.as_deref() == Some(name.as_str()) {
            parts.push((
                language::text(cx, "profiles.scope.default_new_sessions"),
                ui::accent(),
            ));
        }
        if self.pin_winner().as_deref() == Some(name.as_str()) {
            parts.push((
                language::text(cx, "profiles.scope.used_in_repo"),
                ui::warning(),
            ));
        }
        let default_line = match &self.file.active {
            Some(active) => format!(
                "{} {active}",
                language::text(cx, "profiles.scope.global_default_prefix")
            ),
            None => language::text(cx, "profiles.scope.no_global_default"),
        };
        let pin_line = match &self.pin {
            None => language::text(cx, "profiles.scope.no_pin"),
            Some(status) => {
                let layer = |read: &PinRead| match read {
                    PinRead::Missing => language::text(cx, "profiles.scope.layer_none"),
                    PinRead::Invalid => language::text(cx, "profiles.scope.layer_invalid"),
                    PinRead::Valid(p) => p.clone(),
                };
                format!(
                    "{}{}{}{}",
                    language::text(cx, "profiles.scope.pin_prefix"),
                    layer(&status.local),
                    language::text(cx, "profiles.scope.pin_mid"),
                    layer(&status.repo)
                )
            }
        };
        ui::card()
            .p_3()
            .gap_1()
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(ui::fg())
                            .child(name),
                    )
                    .when(parts.is_empty(), |d| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(ui::muted())
                                .child(language::text(cx, "profiles.scope.no_parts")),
                        )
                    })
                    .children(parts.into_iter().map(|(part, color)| ui::chip(part, color))),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_x_3()
                    .gap_y_0p5()
                    .text_xs()
                    .text_color(ui::muted())
                    .child(default_line)
                    .child(pin_line),
            )
            .child(self.render_mode(cx))
            .child(self.render_controlled(cx))
    }

    pub(super) fn render_table(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let notes: Vec<String> = self
            .notices
            .iter()
            .cloned()
            .chain(pin_notes(self.pin.as_ref(), &self.file))
            .chain(unmatched_notes(&self.draft, &self.names))
            .collect();
        let orchestrator_now = self.pi_default.clone();
        v_flex()
            .gap_3()
            .child(self.render_scope(cx))
            .children(notes.into_iter().map(|note| {
                h_flex()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .rounded_lg()
                    .border_1()
                    .border_color(ui::warning().opacity(0.22))
                    .bg(ui::warning().opacity(0.08))
                    .text_xs()
                    .text_color(ui::warning())
                    .child(Icon::new(IconName::TriangleAlert).xsmall().flex_shrink_0())
                    .child(div().flex_1().min_w_0().child(note))
            }))
            .child(
                h_flex()
                    .px_1()
                    .gap_2()
                    .child(ui::section_label(language::text(
                        cx,
                        "profiles.table.routes",
                    )))
                    .child(div().flex_1())
                    .child(
                        ActionButton::new("all-fast")
                            .small()
                            .icon(Icon::new(IconName::Zap))
                            .label(language::text(cx, "profiles.table.all_fast"))
                            .tooltip(language::text(cx, "profiles.table.all_fast_tip"))
                            .disabled(self.busy)
                            .on_click(cx.listener(|this, _, _, cx| this.all_fast(cx))),
                    ),
            )
            .child(
                ui::card()
                    .p_1()
                    .gap_0p5()
                    .child(
                        route_columns()
                            .px_2()
                            .pt_1p5()
                            .pb_1()
                            .child(route_name_column().child(ui::section_label(language::text(
                                cx,
                                "profiles.table.route",
                            ))))
                            .child(
                                route_cells()
                                    .child(div().flex_1().min_w_0().px_1().child(
                                        ui::section_label(language::text(
                                            cx,
                                            "profiles.table.model",
                                        )),
                                    ))
                                    .child(
                                        div().w(rems(EFFORT_W / 16.)).flex_shrink_0().px_1().child(
                                            ui::section_label(language::text(
                                                cx,
                                                "profiles.table.effort",
                                            )),
                                        ),
                                    )
                                    .child(
                                        div().w(rems(TIER_W / 16.)).flex_shrink_0().px_1().child(
                                            ui::section_label(language::text(
                                                cx,
                                                "profiles.table.tier",
                                            )),
                                        ),
                                    ),
                            ),
                    )
                    .child(self.render_row(ORCHESTRATOR, cx))
                    .child(self.render_row(ALL_ROW, cx))
                    .when(!self.names.is_empty(), |d| {
                        d.child(div().mx_2().my_1().h(px(1.)).bg(ui::border()))
                            .child(
                                h_flex()
                                    .px_2()
                                    .pt_0p5()
                                    .gap_2()
                                    .child(ui::section_label(language::text(
                                        cx,
                                        "profiles.table.agents",
                                    )))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(ui::faint())
                                            .child(self.names.len().to_string()),
                                    ),
                            )
                    })
                    .children(self.names.iter().map(|key| self.render_row(key, cx))),
            )
            .child(
                div()
                    .px_1()
                    .text_xs()
                    .text_color(ui::faint())
                    .child(format!(
                        "{} {}{}",
                        language::text(cx, "profiles.table.pi_default_prefix"),
                        orchestrator_now.map_or_else(
                            || language::text(cx, "profiles.table.not_set"),
                            |e| { format_selection(Some(&e)) }
                        ),
                        language::text(cx, "profiles.table.notes_suffix")
                    )),
            )
    }
}
