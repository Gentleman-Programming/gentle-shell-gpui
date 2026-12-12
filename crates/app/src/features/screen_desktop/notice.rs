//! Where the user sees desktop control is on: a notice in the main window
//! when it starts, gone after ten seconds, and a title-bar button, there
//! while the grant lasts, whose popover shows the same panel (minutes
//! left, the yolo switch, Stop). Outside the window, the panic shortcut
//! stops control.

use std::time::Duration;

use gentle_core::screen_desktop::{End, minutes_left};
use gpui_kit::assets::IconName;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::popover::Popover;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, Selectable, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::DesktopControl;
use crate::shared::{button::ActionButton, language, ui};

/// How long the notice stays when control starts.
const NOTICE_FOR: Duration = Duration::from_secs(10);

/// The title-bar popover's id, also how the in-app browser knows it is open.
const POPOVER: &str = "desktop-control";

/// The id that keeps one notice and lets it be taken down.
struct DesktopNotice;

/// Show the notice in `window` for [`NOTICE_FOR`].
pub(super) fn show(window: &mut Window, cx: &mut App) {
    let shown = {
        let control = cx.global_mut::<DesktopControl>();
        control.notices += 1;
        control.notices
    };
    let notice = Notification::warning("")
        .id::<DesktopNotice>()
        .autohide(false)
        .content(|_, _, cx| panel(cx).into_any_element());
    window.push_notification(notice, cx);
    cx.spawn(async move |cx| {
        cx.background_executor().timer(NOTICE_FOR).await;
        cx.update(|cx| {
            // A later notice (a new grant) keeps its own ten seconds.
            if cx.global::<DesktopControl>().notices == shown {
                hide(cx);
            }
        });
    })
    .detach();
}

/// Take the notice down. Deferred: Stop asks for it from inside the
/// notice's own update, where removing it fails.
pub(super) fn hide(cx: &mut App) {
    if let Some(handle) = cx.global::<DesktopControl>().window {
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, cx| {
                window.remove_notification::<DesktopNotice>(cx);
            });
        });
    }
}

/// The grant ended: the title-bar button goes, and with it an open popover,
/// which then never says it closed; say it for it.
pub(super) fn ended(cx: &mut App) {
    hide(cx);
    if let Some(handle) = cx.global::<DesktopControl>().window {
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, cx| {
                crate::features::browser::popover_open(POPOVER, false, window, cx);
            });
        });
    }
    cx.refresh_windows();
}

/// The title-bar button, while desktop control is on: a pulsing dot over a
/// pointer that opens the panel.
pub fn title_button(cx: &App) -> Option<AnyElement> {
    if !super::active(cx) {
        return None;
    }
    let popover = Popover::new(POPOVER)
        .anchor(Anchor::TopRight)
        .trigger(Trigger { open: false })
        .w(rems(380. / 16.))
        .p_0()
        .on_open_change(|open, window, cx| {
            crate::features::browser::popover_open(POPOVER, *open, window, cx)
        })
        .content(|_, _, cx| {
            ui::popover_in(
                ElementId::Name("desktop-control-in".into()),
                v_flex()
                    .w_full()
                    .font_family(cx.theme().font_family.clone())
                    .child(
                        h_flex().px_3().pt_2p5().pb_2().child(
                            div()
                                .text_size(rems(13. / 16.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(ui::fg())
                                .child(language::text(cx, "screen_desktop.panel.title")),
                        ),
                    )
                    .child(div().h(px(1.)).bg(ui::border()))
                    .child(div().px_3().py_2().child(panel(cx))),
            )
            .into_any_element()
        });
    Some(
        div()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(popover)
            .into_any_element(),
    )
}

#[derive(IntoElement)]
struct Trigger {
    open: bool,
}

impl Selectable for Trigger {
    fn selected(mut self, selected: bool) -> Self {
        self.open = selected;
        self
    }

    fn is_selected(&self) -> bool {
        self.open
    }
}

impl RenderOnce for Trigger {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        div()
            .id("desktop-control-button")
            .relative()
            .size(rems(28. / 16.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(rems(8. / 16.))
            .cursor_pointer()
            .text_color(ui::fg())
            .hover(|s| s.bg(ui::surface_hover()))
            .when(self.open, |d| d.bg(ui::surface_hover()))
            // The open popover sits right under the button; a tooltip would cover it.
            .when(!self.open, |d| {
                d.tooltip(|window, cx| {
                    Tooltip::new(language::text(cx, "screen_desktop.panel.title")).build(window, cx)
                })
            })
            .child(Icon::new(IconName::MousePointer2).small())
            .child(ui::pulse(
                div()
                    .absolute()
                    .top(px(5.))
                    .right(px(5.))
                    .size(px(6.))
                    .rounded_full()
                    .bg(ui::danger()),
            ))
    }
}

/// Minutes left, the yolo switch and Stop, redrawn every second.
fn panel(cx: &mut App) -> Div {
    let control = cx.global::<DesktopControl>();
    let now = control.now_ms();
    let minutes = control
        .session
        .ends_at(now)
        .map_or(0, |end| minutes_left(end, now));
    let yolo = control
        .session
        .yolo_ends_at(now)
        .map(|end| minutes_left(end, now));
    let text =
        language::text(cx, "screen_desktop.notice.text").replace("{minutes}", &minutes.to_string());
    let yolo_button = match yolo {
        Some(left) => ActionButton::new("desktop-yolo")
            .ghost()
            .xsmall()
            .label(
                language::text(cx, "screen_desktop.notice.yolo_on")
                    .replace("{minutes}", &left.to_string()),
            )
            .on_click(|_, _, cx| super::set_yolo(false, cx)),
        None => ActionButton::new("desktop-yolo")
            .ghost()
            .xsmall()
            .label(language::text(cx, "screen_desktop.notice.yolo_off"))
            .on_click(|_, _, cx| super::set_yolo(true, cx)),
    };
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(div().text_sm().child(text))
        .child(
            div()
                .flex()
                .items_center()
                .justify_end()
                .gap_2()
                .child(yolo_button)
                .child(
                    ActionButton::new("desktop-stop")
                        .danger()
                        .xsmall()
                        .label(language::text(cx, "screen_desktop.notice.stop"))
                        .on_click(|_, _, cx| super::end(End::Stopped, cx)),
                ),
        )
        .child(ui::each_second())
}
