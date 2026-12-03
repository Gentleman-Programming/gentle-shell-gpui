//! Screen chrome (`Render`) plus the badge and notice shared by the views.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{Mode, ProvidersEvent, ProvidersView};
use crate::shared::ui;

/// Rounded initial badge for a provider.
pub(super) fn badge(name: &str, signed_in: bool) -> Div {
    let initial = name
        .chars()
        .find(|c| c.is_alphanumeric())
        .unwrap_or('?')
        .to_uppercase()
        .to_string();
    let color = if signed_in {
        ui::success()
    } else {
        ui::petal()
    };
    div()
        .flex_shrink_0()
        .size(rems(30. / 16.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_lg()
        .bg(color.opacity(0.12))
        .border_1()
        .border_color(color.opacity(0.25))
        .text_sm()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(color)
        .child(initial)
}

/// Inline status message with a leading icon.
pub(super) fn notice(icon: IconName, color: Hsla, text: String) -> Div {
    h_flex()
        .items_start()
        .gap_2()
        .px_3()
        .py_2()
        .rounded_lg()
        .bg(color.opacity(0.08))
        .border_1()
        .border_color(color.opacity(0.22))
        .child(Icon::new(icon).small().text_color(color).mt_0p5())
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_sm()
                .text_color(color)
                .child(text),
        )
}

impl Render for ProvidersView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let listing = self.flow.is_none()
            && self.pending_logout.is_none()
            && !(self.error.is_some() && self.helper.is_none());
        let body: AnyElement = if let Some(target) = &self.external {
            v_flex().gap_3()
                .child(notice(IconName::KeyRound, ui::accent(), format!("Providers on {}. Sign in or out on the original host with /login or /logout; credentials remain there.", target.label())))
                .child(h_flex().gap_2()
                    .child(Button::new("external-provider-terminal").small().ghost().label("Open remote terminal").on_click(cx.listener(|_, _, _, cx| cx.emit(ProvidersEvent::ExternalTerminal))))
                    .child(Button::new("external-provider-refresh").small().ghost().label("Reload credentials").disabled(self.external_loading).on_click(cx.listener(|this, _, _, cx| this.refresh_external(true, cx)))))
                .when(self.external_loading, |d| d.child(Spinner::new().small().color(ui::accent())))
                .when_some(self.error.clone(), |d, error| d.child(notice(IconName::CircleAlert, ui::danger(), error)))
                .child(self.render_list(cx))
                .into_any_element()
        } else if let Some((cwd, label)) = &self.remote {
            let (cwd, label) = (cwd.clone(), label.clone());
            let command = if self.mode == Mode::Logout {
                "/logout"
            } else {
                "/login"
            };
            let message = if self.mode == Mode::Manage {
                format!(
                    "Agents here run on {label}, so they sign in there: open Gentle Shell \
                     in a terminal on {label} and run /login. Credentials go to its auth.json."
                )
            } else {
                format!(
                    "This agent runs on {label}. Open Gentle Shell in a terminal on \
                     {label} and run {command}. No local credentials will be changed."
                )
            };
            v_flex()
                .gap_3()
                .child(notice(IconName::SquareTerminal, ui::accent(), message))
                // The existing terminal launcher uses the current saved backend.
                // A slash command may concern an older, differently bound agent.
                .when(self.mode == Mode::Manage, |d| {
                    d.child(
                        h_flex().child(
                            Button::new("providers-remote-login")
                                .primary()
                                .small()
                                .icon(Icon::new(IconName::SquareTerminal))
                                .label(format!("Open a terminal on {label}"))
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    cx.emit(ProvidersEvent::Terminal(
                                        cwd.clone(),
                                        "gentle-shell".to_string(),
                                    ))
                                })),
                        ),
                    )
                })
                .into_any_element()
        } else if let Some(error) = &self.error
            && self.helper.is_none()
        {
            notice(IconName::CircleAlert, ui::danger(), error.clone()).into_any_element()
        } else if let Some(provider) = &self.pending_logout {
            v_flex()
                .gap_3()
                .child(notice(
                    IconName::LogOut,
                    ui::danger(),
                    format!(
                        "Sign out of {}? This removes its stored credentials on this computer and may affect other agents.",
                        provider.name
                    ),
                ))
                .child(
                    h_flex()
                        .gap_2()
                        .child(div().flex_1())
                        .child(
                            Button::new("cancel-provider-logout")
                                .ghost()
                                .small()
                                .label("Cancel")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.pending_logout = None;
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("confirm-provider-logout")
                                .primary()
                                .small()
                                .label("Sign out")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.confirm_logout(cx);
                                })),
                        ),
                )
                .into_any_element()
        } else if let Some(flow) = &self.flow {
            self.render_flow(flow, cx).into_any_element()
        } else if self.providers.is_empty() {
            h_flex()
                .py_8()
                .justify_center()
                .gap_2()
                .text_sm()
                .text_color(ui::muted())
                .child(Spinner::new().small().color(ui::accent()))
                .child("Loading providers…")
                .into_any_element()
        } else {
            self.render_list(cx).into_any_element()
        };
        let flow_finished = self.flow.as_ref().map(|f| f.finished.is_some());
        let (backdrop, panel) = ui::workspace_screen(Some(640.));
        backdrop.occlude().child(ui::pop_in(
            "providers-screen",
            panel
                .w_full()
                .max_w(rems(640. / 16.))
                .child(
                    ui::screen_header()
                        .child(
                            Icon::new(IconName::KeyRound)
                                .small()
                                .text_color(ui::muted()),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_base()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(ui::fg())
                                .child(match self.mode {
                                    Mode::Manage => "Providers",
                                    Mode::Login => "Sign in",
                                    Mode::Logout => "Sign out",
                                }),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .text_color(ui::muted())
                                .child(match self.mode {
                                    Mode::Logout => "Choose a provider to sign out of.",
                                    _ => "Credentials go to Gentle Shell's auth.json, like /login.",
                                }),
                        )
                        .child(
                            Button::new("providers-close")
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::X))
                                .on_click(
                                    cx.listener(|_, _, _, cx| cx.emit(ProvidersEvent::Close)),
                                ),
                        ),
                )
                .when(listing && !self.providers.is_empty(), |d| {
                    d.child(
                        div().px_4().pt_4().pb_1().child(
                            ui::field()
                                .child(Icon::new(IconName::Search).small().text_color(ui::faint()))
                                .child(Input::new(&self.filter).appearance(false).small()),
                        ),
                    )
                })
                .child(
                    div()
                        .id("providers-body")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .p_4()
                        .child(body),
                )
                .when_some(flow_finished, |d, finished| {
                    d.child(
                        h_flex()
                            .px_4()
                            .py_3()
                            .gap_2()
                            .border_t_1()
                            .border_color(ui::border())
                            .child(div().flex_1())
                            .child(
                                Button::new("flow-back")
                                    .small()
                                    .ghost()
                                    .icon(Icon::new(if finished {
                                        IconName::ArrowLeft
                                    } else {
                                        IconName::X
                                    }))
                                    .label(if finished { "Back" } else { "Cancel" })
                                    .on_click(cx.listener(|this, _, _, cx| this.cancel_flow(cx))),
                            ),
                    )
                }),
        ))
    }
}
