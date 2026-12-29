//! A long paste's whole text, over the composer: what its card stands for,
//! readable before it is sent, and a way to put it back as plain text.

use crate::shared::button::ActionButton;
use gpui_kit::assets::IconName;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme as _, Icon, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::features::session::SessionView;
use crate::shared::language;
use crate::shared::ui;

impl SessionView {
    /// The paste [`super::live::Live::pasted_preview`] names, whole, with
    /// its number and line count, a button that expands it into the
    /// composer's text and one that closes it. Nothing while none is shown
    /// (or it is gone).
    pub(super) fn render_pasted_preview(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (ix, paste) = self.previewed_paste()?;
        let unit = if paste.lines == 1 {
            language::text(cx, "session.composer.pasted_lines.one")
        } else {
            language::text(cx, "session.composer.pasted_lines.other")
        };
        let title = language::text(cx, "session.composer.pasted_preview.title")
            .replace("{}", &(ix + 1).to_string());
        let lines = format!("{} {unit}", paste.lines);
        let composer = self.composer.read(cx).value();
        let expandable =
            crate::features::session::attachments::expansion(&composer, ix + 1, &self.pasted)
                .is_some();
        Some(
            v_flex()
                .id("pasted-preview")
                .debug_selector(|| "pasted-preview".into())
                .role(Role::Dialog)
                .aria_label(title.clone())
                .w_full()
                .gap_2()
                .p_2()
                .rounded_xl()
                .border_1()
                .border_color(ui::border_strong())
                .bg(ui::surface())
                .shadow_lg()
                .font_family(cx.theme().font_family.clone())
                .text_size(rems(14. / 16.))
                .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                    // Let the clicked control keep its focus and handle the click.
                    this.live.pasted_preview = None;
                    cx.notify();
                }))
                .child(
                    h_flex()
                        .justify_between()
                        .gap_2()
                        .child(
                            h_flex()
                                .gap_2()
                                .min_w_0()
                                .child(ui::section_label(title))
                                .child(
                                    div()
                                        .text_size(rems(12. / 16.))
                                        .text_color(ui::muted())
                                        .child(lines),
                                ),
                        )
                        .child(
                            h_flex()
                                .gap_1()
                                .child(
                                    ActionButton::new("expand-pasted")
                                        .debug_selector(|| "pasted-preview-expand".into())
                                        .outline()
                                        .xsmall()
                                        .label(language::text(
                                            cx,
                                            "session.composer.pasted_preview.expand",
                                        ))
                                        .disabled(!expandable)
                                        .when(!expandable, |button| {
                                            button.tooltip(language::text(
                                                cx,
                                                "session.composer.pasted_preview.would_change",
                                            ))
                                        })
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.expand_pasted(ix, window, cx);
                                        })),
                                )
                                .child(
                                    ActionButton::new("close-pasted-preview")
                                        .debug_selector(|| "pasted-preview-close".into())
                                        .aria_label(language::text(cx, "ui.close"))
                                        .ghost()
                                        .xsmall()
                                        .icon(Icon::new(IconName::X))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.live.pasted_preview = None;
                                            cx.notify();
                                        })),
                                ),
                        ),
                )
                .child(
                    div()
                        .relative()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .id("pasted-preview-text")
                                .debug_selector(|| "pasted-preview-text".into())
                                .w_full()
                                .min_h_0()
                                .max_h(rems(240. / 16.))
                                .overflow_y_scroll()
                                .track_scroll(&self.live.pasted_scroll)
                                .p_2()
                                .rounded_lg()
                                .bg(ui::well())
                                .font_family(ui::mono())
                                .text_size(ui::code_rems(12.))
                                .text_color(ui::fg())
                                .whitespace_normal()
                                .child(paste.text.clone()),
                        )
                        .vertical_scrollbar(&self.live.pasted_scroll),
                )
                .into_any_element(),
        )
    }
}
