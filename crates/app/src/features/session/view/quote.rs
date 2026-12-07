//! Reply to a selection: once a drag (or a double-click) selects text in the
//! conversation, a small "Reply" pill shows where the button came up; a click
//! on it quotes the selection in the composer (`gentle_core::quote`).
//!
//! The text is kept when the button comes up: pressing the pill may clear
//! the window's selection before its click arrives.

use gpui_kit::assets::IconName;
use gpui_kit::base::TextSelection;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable as _, h_flex};
use gpui_kit::*;

use super::super::SessionView;
use crate::shared::{language, ui};

/// Where the pill goes, below and to the right of the release.
const OFFSET: Pixels = px(8.);

/// The press that may become a selection, and the pill once it did.
#[derive(Default)]
pub(in crate::features::session) struct Quote {
    pressed: Option<Point<Pixels>>,
    pill: Option<Pill>,
}

struct Pill {
    text: String,
    position: Point<Pixels>,
}

impl SessionView {
    /// A left press in the conversation: the pill goes away, and a drag
    /// may start from here.
    pub(super) fn on_transcript_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.live.quote.pressed = Some(event.position);
        self.hide_quote_pill(cx);
    }

    /// A left release in the conversation: after a drag or a double-click
    /// that selected text, the pill shows where the button came up.
    pub(super) fn on_transcript_mouse_up(
        &mut self,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pressed = self.live.quote.pressed.take();
        let dragged = pressed.is_some_and(|at| at != event.position);
        if !dragged && event.click_count < 2 {
            return;
        }
        let text = TextSelection::selected_text(window, cx);
        let text = text.trim_end();
        if text.trim().is_empty() {
            return;
        }
        self.live.quote.pill = Some(Pill {
            text: text.to_string(),
            position: event.position + point(OFFSET, OFFSET),
        });
        cx.notify();
    }

    /// The pill goes away (a press, a scroll).
    pub(super) fn hide_quote_pill(&mut self, cx: &mut Context<Self>) {
        if self.live.quote.pill.take().is_some() {
            cx.notify();
        }
    }

    /// The selection, quoted at the composer's caret on a line of its own;
    /// the composer takes the focus, the selection and the pill go away.
    fn quote_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pill) = self.live.quote.pill.take() else {
            return;
        };
        self.composer.update(cx, |state, cx| {
            let value = state.value();
            let before = &value[..state.cursor().min(value.len())];
            let quoted = gentle_core::quote::insertion(before, &pill.text);
            if !quoted.is_empty() {
                state.insert(quoted, window, cx);
            }
            state.focus(window, cx);
        });
        TextSelection::clear(window, cx);
        cx.notify();
    }

    /// The "Reply" pill over everything, beside the selection's end.
    pub(super) fn render_quote_pill(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let pill = self.live.quote.pill.as_ref()?;
        Some(
            deferred(
                anchored()
                    .position(pill.position)
                    .snap_to_window_with_margin(px(8.))
                    // A press on the pill keeps it for its click: the
                    // conversation's press below would hide it. Not an
                    // occluding layer, so a new drag passes over it while
                    // it is still drawn.
                    .child(
                        div()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(Self::quote_pill(cx)),
                    ),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }

    fn quote_pill(cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .id("quote-selection")
            .debug_selector(|| "quote-selection".into())
            .gap_1()
            .px_2()
            .py_1()
            .rounded_full()
            .bg(ui::popover_bg())
            .border_1()
            .border_color(ui::border())
            .text_sm()
            .text_color(ui::muted())
            .cursor_pointer()
            .hover(|s| s.text_color(ui::fg()).bg(ui::surface_hover()))
            .tooltip(|window, cx| {
                Tooltip::new(language::text(cx, "session.view.reply_selection_tip"))
                    .build(window, cx)
            })
            .on_click(cx.listener(|this, _, window, cx| this.quote_selection(window, cx)))
            .child(Icon::new(IconName::Reply).small())
            .child(language::text(cx, "session.view.reply_selection"))
    }
}
