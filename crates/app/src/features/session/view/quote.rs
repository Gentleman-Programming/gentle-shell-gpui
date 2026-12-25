//! Reply to a selection: once a drag (or a double-click) selects text in the
//! conversation, a small "Reply" pill shows just above it (below it when the
//! pane has no room above), centered on what was dragged across; a click
//! on it adds the selection as a quote card above the composer's text, sent
//! as a Markdown quote ahead of it (`gentle_core::quote::message`).
//!
//! The text is kept when the button comes up: pressing the pill may clear
//! the window's selection before its click arrives. The pill lasts only while
//! the window still selects that text and the conversation has not moved
//! under it (a scroll, the list following a stream): a selection cleared or
//! changed some other way takes it away.
//!
//! GPUI does not say where a mouse selection's lines are, so the place is
//! worked out from the press and the release: the line under the higher one
//! is the first selected, and the selectable text under them (as the last
//! frame drew it, [`QuoteTargets`]) bounds the pill's center.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::base::TextSelection;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, h_flex};
use gpui_kit::*;

use super::super::SessionView;
use crate::shared::{language, ui};

/// The space between the pill and the text it quotes.
const GAP: Pixels = px(4.);

/// The space the pill keeps from the pane's (or the window's) edges.
const MARGIN: Pixels = px(8.);

/// The pill's size until it has been drawn once.
const PILL_SIZE: Size<Pixels> = size(px(80.), px(32.));

/// The press that may become a selection, and the pill once it did.
#[derive(Default)]
pub(in crate::features::session) struct Quote {
    pressed: Option<Point<Pixels>>,
    pill: Option<Pill>,
    targets: QuoteTargets,
    /// The pill's size as last drawn.
    drawn: Rc<Cell<Option<Size<Pixels>>>>,
}

/// Where the last frame drew the conversation's pane and its selectable
/// text: the pane's probe ([`SessionView::quote_pane_probe`]) starts the
/// list over, each text's probe ([`QuoteTargets::probe`]) adds itself.
#[derive(Clone, Default)]
pub(in crate::features::session) struct QuoteTargets(Rc<RefCell<Targets>>);

#[derive(Default)]
struct Targets {
    pane: Option<Bounds<Pixels>>,
    texts: Vec<Target>,
}

/// Selectable text as drawn, with the height of its lines.
struct Target {
    bounds: Bounds<Pixels>,
    line_height: Pixels,
}

impl QuoteTargets {
    /// Drawn over a selectable text's container (which must be
    /// `relative`): records its bounds and line height as it is drawn.
    pub(in crate::features::session) fn probe(&self) -> impl IntoElement {
        let targets = self.0.clone();
        canvas(
            move |bounds, window, _| {
                targets.borrow_mut().texts.push(Target {
                    bounds,
                    line_height: window.line_height(),
                })
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full()
    }
}

/// Where the pill goes for a selection from `pressed` to `released`: its
/// center's x and, `above`, its bottom edge over the first selected line,
/// or else its top edge under the last one.
fn place(
    pressed: Point<Pixels>,
    released: Point<Pixels>,
    targets: &Targets,
    window: Bounds<Pixels>,
    pill: Size<Pixels>,
    fallback_line: Pixels,
) -> (Point<Pixels>, bool) {
    let under: Vec<&Target> = targets
        .texts
        .iter()
        .filter(|t| t.bounds.contains(&pressed) || t.bounds.contains(&released))
        .collect();
    let line = under
        .iter()
        .map(|t| t.line_height)
        .reduce(Pixels::max)
        .unwrap_or(fallback_line);
    let pane = targets.pane.unwrap_or(window);
    // The center stays over the text, and the whole pill in the pane.
    let half = pill.width / 2.;
    let (mut left, mut right) = under
        .iter()
        .map(|t| (t.bounds.left(), t.bounds.right()))
        .reduce(|(l, r), (tl, tr)| (l.min(tl), r.max(tr)))
        .unwrap_or((pane.left(), pane.right()));
    left = left.max(pane.left() + MARGIN + half);
    right = right.min(pane.right() - MARGIN - half);
    let x = (pressed.x + released.x) / 2.;
    let x = if left <= right {
        x.clamp(left, right)
    } else {
        pane.center().x
    };
    let bottom = pressed.y.min(released.y) - line - GAP;
    if bottom - pill.height >= pane.top() + MARGIN {
        (point(x, bottom), true)
    } else {
        (point(x, pressed.y.max(released.y) + line + GAP), false)
    }
}

struct Pill {
    text: String,
    /// The pill's center x, and its bottom edge (`above`) or its top edge.
    position: Point<Pixels>,
    above: bool,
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
    /// that selected text, the pill shows over it ([`place`]).
    pub(super) fn on_transcript_mouse_up(
        &mut self,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pressed = self.live.quote.pressed.take();
        let dragged = pressed.is_some_and(|at| at != event.position);
        let pressed = pressed.unwrap_or(event.position);
        if !dragged && event.click_count < 2 {
            return;
        }
        let text = TextSelection::selected_text(window, cx);
        let text = text.trim_end();
        if text.trim().is_empty() {
            return;
        }
        let (position, above) = place(
            pressed,
            event.position,
            &self.live.quote.targets.0.borrow(),
            Bounds::new(Point::default(), window.viewport_size()),
            self.live.quote.drawn.get().unwrap_or(PILL_SIZE),
            window.line_height(),
        );
        self.live.quote.pill = Some(Pill {
            text: text.to_string(),
            position,
            above,
            scrolled: self.list.state().scroll_px_offset_for_scrollbar(),
            pressed: false,
        });
        cx.notify();
    }

    /// A left release outside the conversation: after a press in it (a drag
    /// that ended over the composer, say), it counts as a release inside;
    /// with no press there it is someone else's and offers nothing.
    pub(super) fn on_transcript_mouse_up_out(
        &mut self,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live.quote.pressed.is_some() {
            self.on_transcript_mouse_up(event, window, cx);
        }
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

    /// The conversation's selectable text, for its probes.
    pub(super) fn quote_targets(&self) -> &QuoteTargets {
        &self.live.quote.targets
    }

    /// Drawn over the conversation's pane, before its rows: records the
    /// pane's bounds and starts the frame's list of selectable text over.
    pub(super) fn quote_pane_probe(&self) -> impl IntoElement {
        let targets = self.live.quote.targets.0.clone();
        canvas(
            move |bounds, _, _| {
                let mut targets = targets.borrow_mut();
                targets.pane = Some(bounds);
                targets.texts.clear();
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full()
    }

    /// The "Reply" pill over everything, over the selection; a stale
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
        let drawn = self.live.quote.drawn.clone();
        Some(
            deferred(
                anchored()
                    .position(pill.position)
                    .anchor(if pill.above {
                        Anchor::BottomCenter
                    } else {
                        Anchor::TopCenter
                    })
                    .snap_to_window_with_margin(MARGIN)
                    // A press on the pill keeps it for its click: the
                    // conversation's press below would hide it, and the
                    // selection it may clear no longer counts. Released
                    // elsewhere, nothing is quoted and the pill goes. Not an
                    // occluding layer, so a new drag passes over it while
                    // it is still drawn.
                    .child(
                        div()
                            .on_children_prepainted(move |bounds, _, _| {
                                drawn.set(bounds.first().map(|b| b.size))
                            })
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

    /// Dressed as the selection it quotes: its highlight, made solid over a
    /// floating card so the text behind never bleeds through, and the
    /// accent for its label.
    fn quote_pill(cx: &mut Context<Self>) -> impl IntoElement {
        let bg = ui::popover_bg().blend(cx.theme().selection);
        h_flex()
            .id("quote-selection")
            .debug_selector(|| "quote-selection".into())
            .gap_1()
            .px_2()
            .py_1()
            .rounded_full()
            .bg(bg)
            .text_sm()
            .text_color(ui::accent())
            .cursor_pointer()
            .hover(|s| s.text_color(ui::petal_active()))
            .tooltip(|window, cx| {
                Tooltip::new(language::text(cx, "session.view.reply_selection_tip"))
                    .build(window, cx)
            })
            .on_click(cx.listener(|this, _, window, cx| this.quote_selection(window, cx)))
            .child(Icon::new(IconName::Reply).small())
            .child(language::text(cx, "session.view.reply_selection"))
    }
}
