//! Each window's extensions layer, drawn over its workspace: the overlay
//! canvas playing and the notices. One window draws them (the active one,
//! or the last active while none is), so nothing shows twice and only one
//! canvas computes frames.
//!
//! The canvas follows the theme backdrop's rule (`shared/backdrop`): it
//! moves only while the window is in front (unless the person keeps motion
//! running behind it), motion isn't Still and the system doesn't ask for
//! reduced motion. Otherwise the extension draws one still frame and then
//! nothing (ADR 0005, Decision 7).

use std::sync::Arc;

use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use gentle_core::extensions::NoticeKey;

use super::notices;
use super::registry::Registry;
use crate::shared::backdrop::{self, Frame, Motion};

pub struct Layer {
    /// Weak: the registry keeps the layers.
    registry: WeakEntity<Registry>,
    /// The center notice's focus: Escape closes it.
    focus: FocusHandle,
    /// The center notice that has (or had) the focus.
    focused: Option<NoticeKey>,
    /// What had the focus before the center notice took it.
    restore: Option<FocusHandle>,
}

impl Layer {
    pub fn new(registry: WeakEntity<Registry>, cx: &mut Context<Self>) -> Self {
        Self {
            registry,
            focus: cx.focus_handle(),
            focused: None,
            restore: None,
        }
    }

    /// A center notice that just showed takes the keyboard, so Escape
    /// closes it; once it is gone, what had the keyboard gets it back.
    fn follow_center(&mut self, center: Option<NoticeKey>, window: &mut Window, cx: &mut App) {
        if center == self.focused {
            return;
        }
        let had_focus = self.focus.is_focused(window);
        self.focused = center;
        if self.focused.is_some() {
            if !had_focus {
                self.restore = window.focused(cx);
            }
            let focus = self.focus.clone();
            window.defer(cx, move |window, cx| window.focus(&focus, cx));
        } else if let Some(previous) = self.restore.take().filter(|_| had_focus) {
            window.defer(cx, move |window, cx| window.focus(&previous, cx));
        }
    }
}

/// Whether a canvas in `window` may move now: the theme backdrop's rule.
fn canvas_moves(window: &Window, cx: &App) -> bool {
    backdrop::motion_now(cx) != Motion::Still
        && backdrop::window_lets_move(window, cx)
        && !cx.reduce_motion()
}

impl Render for Layer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let layer = div().absolute().inset_0();
        let Some(registry) = self.registry.upgrade() else {
            return layer;
        };
        let window_id = window.window_handle().window_id();
        let active = window.is_window_active();
        let host = registry.update(cx, |r, cx| r.claim_host(window_id, active, cx));
        let center = host
            .then(|| registry.read(cx).notices.center().map(|e| e.key.clone()))
            .flatten();
        self.follow_center(center, window, cx);
        if !host {
            return layer;
        }
        let r = registry.read(cx);
        let playing = r.playing().map(|(id, started)| (id.to_string(), started));
        let corners: Vec<AnyElement> = r
            .notices
            .corners()
            .iter()
            .map(|entry| notices::corner_card(entry, &registry, cx))
            .collect();
        let center = r
            .notices
            .center()
            .map(|entry| notices::center_card(entry, &registry, &self.focus, cx));
        layer
            .when_some(playing, |layer, (id, started)| {
                layer.child(surface(registry.clone(), id, started))
            })
            .when(!corners.is_empty(), |layer| {
                layer.child(
                    div()
                        .absolute()
                        .bottom(rems(1.))
                        .right(rems(1.))
                        .flex()
                        .flex_col()
                        .gap_2()
                        .children(corners),
                )
            })
            .when_some(center, |layer, card| {
                layer.child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(card),
                )
            })
    }
}

/// Extension `id`'s overlay canvas over the whole window: tells it its size
/// and whether it may move, and paints its latest frame of this play with
/// the backdrop's painter. It asks for no frames itself: a new frame from
/// the extension redraws the layer.
fn surface(
    registry: Entity<Registry>,
    id: String,
    started: std::time::Instant,
) -> impl IntoElement {
    canvas(
        move |bounds, window, cx| -> Option<Arc<Frame>> {
            let moving = canvas_moves(window, cx);
            registry.update(cx, |r, _| {
                r.size_canvas(
                    &id,
                    f32::from(bounds.size.width),
                    f32::from(bounds.size.height),
                    moving,
                );
                r.frame(&id).filter(|frame| frame.at >= started)
            })
        },
        |bounds, frame, window, cx| {
            if let Some(frame) = frame {
                backdrop::paint_frame(&frame.commands, &frame.points, bounds, window, cx);
            }
        },
    )
    .absolute()
    .size_full()
}
