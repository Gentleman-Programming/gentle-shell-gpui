//! The detail in a window of its own, one at most: it goes on measuring with
//! the figures of the bar off.

use gpui_kit::component::{TitleBar, v_flex};
use gpui_kit::*;

use super::ResourceMeter;
use super::detail::Detail;
use crate::features::workspace::{ClosePane, CloseTab};
use crate::shared::{language, themes, ui};

/// The window's size, its smallest, and how far it opens from the main
/// window's corner (px).
const SIZE: (f32, f32) = (460., 560.);
const MIN: (f32, f32) = (320., 320.);
const OFFSET: f32 = 48.;

/// Open it near `main`, or bring it forward.
pub(super) fn open(meter: &Entity<ResourceMeter>, main: &Window, cx: &mut App) {
    if let Some(own) = meter.read(cx).window {
        cx.defer(move |cx| {
            let _ = own.update(cx, |_, window, _| window.activate_window());
        });
        return;
    }
    let display = main.display(cx);
    let wanted = size(px(SIZE.0), px(SIZE.1));
    let bounds = display.as_ref().map_or_else(
        || Bounds::centered(None, wanted, cx),
        |display| {
            let screen = display.visible_bounds();
            let size = wanted.min(&screen.size);
            let last = screen.bottom_right() - point(size.width, size.height);
            let beside = main.bounds().origin + point(px(OFFSET), px(OFFSET));
            Bounds::new(beside.min(&last).max(&screen.origin), size)
        },
    );
    let title: SharedString = language::text(cx, "meter.title").into();
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        display_id: display.map(|display| display.id()),
        window_min_size: Some(size(px(MIN.0), px(MIN.1))),
        window_background: themes::window_background(),
        titlebar: Some(TitlebarOptions {
            title: Some(title.clone()),
            ..TitleBar::title_bar_options()
        }),
        app_id: Some("dev.gentle-shell.gpui".into()),
        #[cfg(target_os = "linux")]
        icon: crate::platform::icons::window_icon(),
        ..TitleBar::window_options()
    };
    let meter = meter.clone();
    let opening = gpui_kit::open_window(options, cx, move |window, cx| {
        window.set_window_title(&title);
        let handle = window.window_handle();
        ui::set_side_window(handle.window_id(), true, cx);
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let own = cx.new(|cx| {
            let measured = meter.clone();
            cx.on_release(move |_, cx| {
                ui::set_side_window(handle.window_id(), false, cx);
                measured.update(cx, |meter, cx| {
                    if meter.window == Some(handle) {
                        meter.window = None;
                        meter.follow(cx);
                        cx.notify();
                    }
                });
            })
            .detach();
            // It may be the only one in sight, or the one that isn't.
            let seen = cx.observe_window_visibility(window, |own: &mut MeterWindow, now, _, cx| {
                own.meter.update(cx, |meter, cx| {
                    meter.window_seen = now.is_visible();
                    meter.follow(cx);
                });
            });
            MeterWindow {
                meter: meter.clone(),
                detail: cx.new(|cx| Detail::new(&meter, cx)),
                focus,
                _seen: seen,
            }
        });
        meter.update(cx, |meter, cx| {
            meter.window = Some(handle);
            meter.window_seen = window.is_visible();
            meter.follow(cx);
            cx.notify();
        });
        own
    });
    cx.spawn(async move |_| {
        if let Err(error) = opening.await {
            eprintln!("gentle-shell-gpui: could not open the meter's window: {error:#}");
        }
    })
    .detach();
}

struct MeterWindow {
    meter: Entity<ResourceMeter>,
    detail: Entity<Detail>,
    focus: FocusHandle,
    _seen: Subscription,
}

impl Render for MeterWindow {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .track_focus(&self.focus)
            .bg(ui::screen_bg())
            .text_color(ui::fg())
            .on_action(|_: &ClosePane, window, _| window.remove_window())
            .on_action(|_: &CloseTab, window, _| window.remove_window())
            .child(TitleBar::new().bg(gpui_kit::transparent_black()))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .px(rems(14. / 16.))
                    .pb(rems(14. / 16.))
                    .child(self.detail.clone()),
            )
    }
}
