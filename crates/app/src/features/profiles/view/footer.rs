//! The footer: the status line and where the profile applies (this repo,
//! the repository declaration, the session binding, Save, Make default and
//! Use in this session).

use crate::shared::button::ActionButton;
use gentle_core::profiles::PinRead;
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::features::profiles::{Leave, ProfilesView, Tone};
use crate::shared::language;
use crate::shared::ui;

impl ProfilesView {
    pub(super) fn render_footer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let has = self.selected.is_some();
        let disabled = self.busy || !has;
        let unsaved = self.change_count();
        let name = self.selected.clone().unwrap_or_default();
        let pinned_here =
            matches!(self.pin.as_ref().map(|p| &p.local), Some(PinRead::Valid(p)) if *p == name);
        let declared_here =
            matches!(self.pin.as_ref().map(|p| &p.repo), Some(PinRead::Valid(p)) if *p == name);
        v_flex()
            .border_t_1()
            .border_color(ui::border())
            .when_some(self.status.as_ref(), |d, (message, tone)| {
                let (icon, color) = match tone {
                    Tone::Info => (IconName::Info, ui::muted()),
                    Tone::Good => (IconName::CircleCheck, ui::success()),
                    Tone::Warn => (IconName::TriangleAlert, ui::warning()),
                    Tone::Bad => (IconName::CircleAlert, ui::danger()),
                };
                d.child(
                    h_flex()
                        .px_4()
                        .pt_2()
                        .gap_2()
                        .items_start()
                        .text_xs()
                        .text_color(color)
                        .child(Icon::new(icon).xsmall().flex_shrink_0().mt(px(1.)))
                        .child(div().flex_1().min_w_0().child(message.clone()))
                        .when(self.sign_in, |d| {
                            d.child(
                                ActionButton::new("profiles-sign-in")
                                    .small()
                                    .icon(Icon::new(IconName::LogIn))
                                    .label(language::text(cx, "profiles.footer.sign_in"))
                                    .on_click(cx.listener(|this, _, _, cx| this.press_sign_in(cx))),
                            )
                        }),
                )
            })
            .child(
                h_flex()
                    .px_4()
                    .py_3()
                    .gap_2()
                    .flex_wrap()
                    // Where the profile applies beyond this screen.
                    .child(
                        h_flex()
                            .gap_1()
                            .flex_wrap()
                            .child(
                                ActionButton::new("repo-pin")
                                    .small()
                                    .icon(Icon::new(IconName::GitBranch))
                                    .label(if pinned_here {
                                        language::text(cx, "profiles.footer.unpin_repo")
                                    } else {
                                        language::text(cx, "profiles.footer.pin_repo")
                                    })
                                    .tooltip(language::text(cx, "profiles.footer.pin_tip"))
                                    .disabled(disabled || self.pin.is_none())
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.toggle_repo_pin(cx)),
                                    ),
                            )
                            .child(
                                ActionButton::new("publish")
                                    .small()
                                    .icon(Icon::new(IconName::Upload))
                                    .label(if declared_here {
                                        language::text(cx, "profiles.footer.unpublish")
                                    } else {
                                        language::text(cx, "profiles.footer.publish")
                                    })
                                    .tooltip(language::text(cx, "profiles.footer.publish_tip"))
                                    .disabled(disabled)
                                    .on_click(cx.listener(|this, _, _, cx| this.publish(cx))),
                            )
                            .child(
                                ActionButton::new("clear-session")
                                    .small()
                                    .icon(Icon::new(IconName::Unlink))
                                    .label(language::text(cx, "profiles.footer.clear_session"))
                                    .disabled(self.busy)
                                    .on_click(cx.listener(|this, _, _, cx| this.clear_session(cx))),
                            ),
                    )
                    .child(
                        h_flex()
                            .ml_auto()
                            .gap_2()
                            .flex_wrap()
                            .when(unsaved > 0, |d| {
                                d.child(ui::chip(
                                    format!(
                                        "{unsaved} {}",
                                        language::text(cx, "profiles.footer.unsaved_suffix")
                                    ),
                                    ui::warning(),
                                ))
                            })
                            .child(
                                ActionButton::new("save")
                                    .small()
                                    .icon(Icon::new(IconName::Check))
                                    .label(language::text(cx, "profiles.footer.save"))
                                    .disabled(disabled || unsaved == 0)
                                    .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                            )
                            .child(
                                ActionButton::new("make-default")
                                    .small()
                                    .icon(Icon::new(IconName::Star))
                                    .label(language::text(cx, "profiles.footer.make_default"))
                                    .tooltip(language::text(cx, "profiles.footer.make_default_tip"))
                                    .disabled(disabled)
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.request_make_default(cx)),
                                    ),
                            )
                            .child(
                                ActionButton::new("footer-close")
                                    .small()
                                    .icon(Icon::new(IconName::X))
                                    .label(language::text(cx, "profiles.footer.close"))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.leave(Leave::Close, window, cx)
                                    })),
                            )
                            .child(
                                ActionButton::new("use-session")
                                    .small()
                                    .primary()
                                    .icon(Icon::new(IconName::CircleCheck))
                                    .label(language::text(cx, "profiles.footer.use_session"))
                                    .tooltip(language::text(cx, "profiles.footer.use_session_tip"))
                                    .disabled(disabled)
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.use_in_session(cx)),
                                    ),
                            ),
                    ),
            )
    }
}
