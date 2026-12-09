//! Reply to a selection: once a drag (or a double-click) selects text in the
//! conversation, a small "Reply" pill shows where the button came up; a click
//! on it adds the selection as a quote card above the composer's text, sent
//! as a Markdown quote ahead of it (`gentle_core::quote::message`).
//!
//! The text is kept when the button comes up: pressing the pill may clear
//! the window's selection before its click arrives. The pill lasts only while
//! the window still selects that text and the conversation has not moved
//! under it (a scroll, the list following a stream): a selection cleared or
//! changed some other way takes it away.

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
    /// The conversation's scroll offset when it came up.
    scrolled: Point<Pixels>,
    /// Pressed, its click to come: the press may have cleared the selection.
    pressed: bool,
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
            scrolled: self.list.state().scroll_px_offset_for_scrollbar(),
            pressed: false,
        });
        cx.notify();
    }

    /// The pill goes away (a press, a scroll).
    pub(super) fn hide_quote_pill(&mut self, cx: &mut Context<Self>) {
        if self.live.quote.pill.take().is_some() {
            cx.notify();
        }
    }

    /// Whether the pill no longer stands for what is on screen: the window
    /// selects other text (or none), or the conversation moved under it.
    fn quote_pill_stale(&self, window: &mut Window, cx: &mut App) -> bool {
        let Some(pill) = self.live.quote.pill.as_ref() else {
            return false;
        };
        pill.scrolled != self.list.state().scroll_px_offset_for_scrollbar()
            || (!pill.pressed && TextSelection::selected_text(window, cx).trim_end() != pill.text)
    }

    /// The pill goes away once it is stale ([`Self::quote_pill_stale`]).
    fn drop_stale_quote_pill(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.quote_pill_stale(window, cx) {
            self.hide_quote_pill(cx);
        }
    }

    /// The selection, quoted: it waits as a card above the composer's text
    /// (after any already there) and goes with the next prompt; the composer
    /// takes the focus, the selection and the pill go away.
    fn quote_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.quote_pill_stale(window, cx) {
            self.hide_quote_pill(cx);
            return;
        }
        let Some(pill) = self.live.quote.pill.take() else {
            return;
        };
        if !gentle_core::quote::quote(&pill.text).is_empty() {
            self.quotes.push(pill.text);
        }
        self.composer
            .update(cx, |state, cx| state.focus(window, cx));
        TextSelection::clear(window, cx);
        cx.notify();
    }

    /// Drop quote `index` (0-based); later ones move up.
    pub(super) fn remove_quote(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.quotes.len() {
            self.quotes.remove(index);
            cx.notify();
        }
    }

    /// The "Reply" pill over everything, beside the selection's end; a stale
    /// one is dropped instead. The list lays out after this render, so the
    /// check runs again once the frame is drawn: content that moved in it
    /// takes the pill with the next frame.
    pub(super) fn render_quote_pill(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.drop_stale_quote_pill(window, cx);
        let pill = self.live.quote.pill.as_ref()?;
        cx.defer_in(window, Self::drop_stale_quote_pill);
        Some(
            deferred(
                anchored()
                    .position(pill.position)
                    .snap_to_window_with_margin(px(8.))
                    // A press on the pill keeps it for its click: the
                    // conversation's press below would hide it, and the
                    // selection it may clear no longer counts. Released
                    // elsewhere, nothing is quoted and the pill goes. Not an
                    // occluding layer, so a new drag passes over it while
                    // it is still drawn.
                    .child(
                        div()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    if let Some(pill) = this.live.quote.pill.as_mut() {
                                        pill.pressed = true;
                                    }
                                }),
                            )
                            .on_mouse_up_out(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    if this.live.quote.pill.as_ref().is_some_and(|p| p.pressed) {
                                        this.hide_quote_pill(cx);
                                    }
                                }),
                            )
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
