//! Passive desktop chrome. The transparent window deliberately has no Kit
//! Root: it must never paint the app's normal window background.
use gpui_kit::assets::IconName;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, h_flex};
use gpui_kit::*;

use super::panic;
use crate::platform::desktop_indicator;
use crate::shared::{language, ui};

struct Indicator;

impl Render for Indicator {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.set_rem_size(cx.theme().font_size);
        let label = panic::label(cx);
        // Key caps only for a shortcut that is watched and works everywhere.
        let shortcut = if panic::promised(cx) {
            h_flex()
                .gap_1()
                .flex_wrap()
                .justify_center()
                .child(
                    div()
                        .mr_1()
                        .text_xs()
                        .text_color(ui::muted())
                        .child(language::text(cx, "screen_desktop.notice.stop")),
                )
                .children(label.split(['-', '+']).map(|key| {
                    let mut cap = key.replace("escape", "Esc").replace('^', "⌃");
                    if let Some(first) = cap.get_mut(..1) {
                        first.make_ascii_uppercase();
                    }
                    ui::kbd(cap.clone())
                        .text_color(ui::fg())
                        .debug_selector(move || format!("control-key-{cap}"))
                }))
        } else {
            // An unbound or unwatched shortcut is not a key cap.
            div()
                .text_xs()
                .text_color(ui::muted())
                .child(panic::not_promised(cx))
        };
        let banner = ui::island(cx)
            .debug_selector(|| "control-banner".into())
            .max_w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_center()
            .gap_3()
            .px_4()
            .py_2()
            .child(
                h_flex()
                    .min_w_0()
                    .gap_2()
                    .child(
                        Icon::new(IconName::MousePointer2)
                            .small()
                            .text_color(ui::accent()),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(language::text(cx, "screen_desktop.indicator.title")),
                    ),
            )
            .child(shortcut.debug_selector(|| "control-stop-keys".into()));
        // Paint inward so the accent stays visible even when the OS clips
        // the outermost pixels. Keep the center transparent and the hint on top.
        let accent = ui::accent();
        let depth = px(36.);
        let edge = |angle| {
            div().absolute().bg(linear_gradient(
                angle,
                linear_color_stop(accent, 0.1),
                linear_color_stop(accent.opacity(0.), 1.),
            ))
        };
        div()
            .debug_selector(|| "control-frame".into())
            .size_full()
            .relative()
            .p_3()
            .flex()
            .items_start()
            .justify_center()
            .child(edge(180.).top_0().left_0().w_full().h(depth))
            .child(edge(0.).bottom_0().left_0().w_full().h(depth))
            .child(edge(90.).top_0().left_0().h_full().w(depth))
            .child(edge(270.).top_0().right_0().h_full().w(depth))
            .child(banner)
    }
}

/// One overlay per display, not one per application window. Reconcile only
/// when a display is attached, removed or resized during the grant.
pub(super) fn show(cx: &mut App, #[cfg(target_os = "linux")] scale: f32) {
    close(cx);
    for display in cx.displays() {
        #[cfg(target_os = "linux")]
        let monitors = desktop_indicator::monitors(display.as_ref(), scale);
        #[cfg(not(target_os = "linux"))]
        let monitors = [display.bounds()];
        for bounds in monitors {
            open(display.id(), bounds, cx);
        }
    }
}

fn open(id: DisplayId, bounds: Bounds<Pixels>, cx: &mut App) {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        display_id: Some(id),
        titlebar: None,
        kind: WindowKind::PopUp,
        window_background: WindowBackgroundAppearance::Transparent,
        focus: false,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        ..Default::default()
    };
    let mut prepared = Ok(());
    let handle = cx.open_window(options, |window, cx| {
        #[cfg(target_os = "linux")]
        {
            let handle = window.window_handle();
            let scale = window.scale_factor();
            prepared = desktop_indicator::prepare(window, bounds).map(|changes| {
                cx.spawn(async move |cx| {
                    if changes.recv().await.is_ok() {
                        cx.update(|cx| {
                            // Only the first live overlay rebuilds the group.
                            if super::active(cx) && cx.windows().contains(&handle) {
                                show(cx, scale);
                            }
                        });
                    }
                })
                .detach();
            });
        }
        #[cfg(not(target_os = "linux"))]
        {
            prepared = desktop_indicator::prepare(window);
        }
        cx.new(|_| Indicator)
    });
    match (handle, prepared) {
        (Err(error), _) => eprintln!("desktop indicator: {error}"),
        (Ok(handle), Err(error)) => {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
            eprintln!("desktop indicator: {error}");
        }
        (Ok(_), Ok(())) => {}
    }
}

pub(super) fn close(cx: &mut App) {
    for handle in cx.windows() {
        if let Some(indicator) = handle.downcast::<Indicator>() {
            let _ = indicator.update(cx, |_, window, _| window.remove_window());
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{TestAppContext, component::Theme, px, size};

    #[gpui_kit::test]
    fn stopping_closes_only_the_desktop_indicators(cx: &mut TestAppContext) {
        use gentle_core::screen_desktop::End;
        use gpui_kit::{AppContext as _, Empty};
        cx.update(|cx| {
            gpui_kit::init(cx);
            super::super::init(cx);
        });
        let host = cx.add_window(|_, _| Empty);
        cx.update(|cx| {
            for _ in 0..2 {
                cx.open_window(Default::default(), |_, cx| cx.new(|_| super::Indicator))
                    .unwrap();
            }
            assert_eq!(cx.windows().len(), 3);
            super::super::end(End::Stopped, cx);
        });
        cx.run_until_parked();
        cx.update(|cx| assert_eq!(cx.windows(), vec![host.into()]));
    }

    /// A shortcut nothing watches (Wayland, a hot key another app holds) is
    /// never drawn as keys to press: the strip says it doesn't work.
    #[gpui_kit::test]
    fn an_unwatched_shortcut_is_not_shown_as_keys(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::app::bind_keys_from(gentle_core::keymap::parse("{}"), cx);
        });
        let (_, cx) = cx.add_window_view(|_, _| super::Indicator);
        cx.run_until_parked();
        let keys = if cfg!(target_os = "macos") {
            "control-key-⌃⌥⎋"
        } else {
            "control-key-Esc"
        };
        assert!(cx.debug_bounds(keys).is_none());
        assert!(cx.debug_bounds("control-stop-keys").is_some());
        cx.update(|_, cx| {
            assert_eq!(
                super::panic::not_promised(cx),
                crate::shared::language::text(cx, "screen_desktop.stop.unsupported")
            );
        });
    }

    #[gpui_kit::test]
    fn desktop_hint_follows_keyboard_settings(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::app::bind_keys_from(gentle_core::keymap::parse("{}"), cx);
            super::panic::promise_for_test(true, cx);
        });
        let (view, cx) = cx.add_window_view(|_, _| super::Indicator);
        cx.run_until_parked();
        let initial = if cfg!(target_os = "macos") {
            "control-key-⌃⌥⎋"
        } else {
            "control-key-Esc"
        };
        assert!(cx.debug_bounds(initial).is_some());
        cx.update(|_, cx| {
            crate::app::bind_keys_from(
                gentle_core::keymap::parse(
                    r#"{"bindings":[
                {"keys":"ctrl-alt-escape","action":null},
                {"keys":"ctrl-alt-k","action":"gentle::StopDesktopControl"}
            ]}"#,
                ),
                cx,
            );
            // A grant on re-arms with the new keys.
            super::panic::promise_for_test(true, cx);
        });
        view.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert!(cx.debug_bounds(initial).is_none());
        let current = if cfg!(target_os = "macos") {
            "control-key-⌃⌥K"
        } else {
            "control-key-K"
        };
        assert!(cx.debug_bounds(current).is_some());
    }

    #[gpui_kit::test]
    fn the_accent_fades_inward_from_all_four_display_edges(cx: &mut TestAppContext) {
        use gpui_kit::{Bounds, linear_color_stop, linear_gradient, point};

        cx.update(gpui_kit::init);
        let (_, cx) = cx.add_window_view(|_, _| super::Indicator);
        cx.simulate_resize(size(px(1440.), px(900.)));
        cx.run_until_parked();
        cx.update(|window, _| {
            let quads = window.painted_quads();
            let accent = super::ui::accent();
            for (angle, x, y, width, height) in [
                (180., 0., 0., 1440., 36.),
                (0., 0., 864., 1440., 36.),
                (90., 0., 0., 36., 900.),
                (270., 1404., 0., 36., 900.),
            ] {
                let expected = Bounds::new(point(px(x), px(y)), size(px(width), px(height)))
                    .scale(window.scale_factor());
                let fade = linear_gradient(
                    angle,
                    linear_color_stop(accent, 0.1),
                    linear_color_stop(accent.opacity(0.), 1.),
                );
                assert!(
                    quads
                        .iter()
                        .any(|q| q.bounds == expected && q.background == fade),
                    "no inward accent fade at {x},{y} ({angle} degrees)"
                );
            }
        });
    }

    #[gpui_kit::test]
    fn desktop_frame_and_stop_hint_fit_the_display(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::app::bind_keys_from(gentle_core::keymap::parse("{}"), cx);
            super::panic::promise_for_test(true, cx);
        });
        let (view, cx) = cx.add_window_view(|_, _| super::Indicator);
        for (width, height, language) in
            [(360., 640., "es"), (720., 480., "en"), (1440., 900., "es")]
        {
            cx.update(|_, cx| crate::shared::language::use_for_test(language, cx));
            for scale in [0.8, 1., 1.5] {
                cx.update(|_, cx| Theme::global_mut(cx).font_size = px(16. * scale));
                let viewport = size(px(width), px(height));
                cx.simulate_resize(viewport);
                view.update(cx, |_, cx| cx.notify());
                cx.run_until_parked();
                let frame = cx.debug_bounds("control-frame").unwrap();
                let banner = cx.debug_bounds("control-banner").unwrap();
                let keys = cx.debug_bounds("control-stop-keys").unwrap();
                assert_eq!(frame.size, viewport);
                assert!((banner.center().x - frame.center().x).abs() <= px(1.));
                assert!(banner.top() > frame.top() && banner.bottom() < frame.center().y);
                assert!(banner.left() >= frame.left() && banner.right() <= frame.right());
                assert!(keys.left() >= banner.left() && keys.right() <= banner.right());
                assert!(keys.top() >= banner.top() && keys.bottom() <= banner.bottom());
            }
        }
    }
}
