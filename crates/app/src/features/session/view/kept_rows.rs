//! A selection in an answer cut into rows, kept while they scroll away.
//!
//! The Kit drops a selection once the text at either end of it is no longer
//! drawn, and copies only what is. The list draws the rows on screen, so the
//! rows a selection was made over are drawn past its edges as well, clipped
//! away, for as long as there is one. Any other row is let go as always.

use gpui_kit::base::TextSelection;
use gpui_kit::*;

use super::SessionView;
use super::transcript_list::{Row, TranscriptList};

/// The rows a selection was made over.
#[derive(Default)]
pub(super) struct Kept {
    /// Where the list drew its rows in this frame.
    pub(super) drawn: Vec<(usize, Bounds<Pixels>)>,
    /// The first and last of those rows.
    on_screen: Option<(usize, usize)>,
    /// The mouse is down: a selection may reach any row on screen. Until
    /// there is one, only the rows of the press are kept, where it starts.
    pressed: bool,
    /// The first and last place, as item and part: rows move as items split.
    over: Option<[(usize, usize); 2]>,
}

impl TranscriptList {
    pub(super) fn forget_kept(&mut self) {
        self.kept = Kept::default();
    }

    /// The rows to keep drawn, on screen or not: those from one end of the
    /// selection to the other, when a cut answer is among them.
    pub(in crate::features::session) fn kept_rows(&self) -> Option<std::ops::Range<usize>> {
        let [first, last] = self.kept.over?;
        if (first.0..=last.0).all(|item| self.parts(item).is_empty()) {
            return None;
        }
        let row = |(item, part): (usize, usize)| {
            self.item_row(item) + part.min(self.parts(item).len().saturating_sub(1))
        };
        Some(row(first)..row(last) + 1)
    }

    /// The selection may reach the rows on screen.
    fn keep_on_screen(&mut self) {
        let Some((first, last)) = self.kept.on_screen else {
            return;
        };
        let (first, last) = (self.item_at(first), self.item_at(last));
        let over = self.kept.over.get_or_insert([first, last]);
        *over = [over[0].min(first), over[1].max(last)];
    }

    /// The list drew its rows. Returns where, and the rows to keep.
    fn rows_drawn(
        &mut self,
        selection: bool,
    ) -> (Vec<(usize, Bounds<Pixels>)>, std::ops::Range<usize>) {
        let mut drawn = std::mem::take(&mut self.kept.drawn);
        drawn.retain(|(row, _)| matches!(self.row(*row), Some(Row::Item(_) | Row::Part { .. })));
        drawn.sort_by_key(|(row, _)| *row);
        self.kept.on_screen = drawn.first().zip(drawn.last()).map(|(a, b)| (a.0, b.0));
        if selection && (self.kept.pressed || self.kept.over.is_none()) {
            self.keep_on_screen();
        } else if !selection && !self.kept.pressed {
            self.kept.over = None;
        }
        (drawn, self.kept_rows().unwrap_or_default())
    }
}

/// The conversation's list, and the [`Kept`] rows it doesn't draw.
pub(super) struct ConversationRows {
    list: AnyElement,
    view: Entity<SessionView>,
}

impl ConversationRows {
    pub(super) fn new(list: List, view: Entity<SessionView>) -> Self {
        Self {
            list: list.into_any_element(),
            view,
        }
    }

    /// `rows` laid out as the list would, stacked from `y` on: downwards, or
    /// upwards when `up`. In the order they come in the conversation.
    fn stack(
        &self,
        rows: std::ops::Range<usize>,
        mut y: Pixels,
        up: bool,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<AnyElement> {
        let space = size(
            AvailableSpace::Definite(bounds.size.width),
            AvailableSpace::MinContent,
        );
        let mut rows: Vec<usize> = rows.collect();
        if up {
            rows.reverse();
        }
        let mut elements = Vec::with_capacity(rows.len());
        for row in rows {
            let mut element = self
                .view
                .update(cx, |view, cx| view.render_row(row, window, cx));
            let height = element.layout_as_root(space, window, cx).height;
            if up {
                y -= height;
            }
            element.prepaint_at(point(bounds.left(), y), window, cx);
            if !up {
                y += height;
            }
            elements.push(element);
        }
        if up {
            elements.reverse();
        }
        elements
    }
}

impl Element for ConversationRows {
    type RequestLayoutState = ();
    /// The kept rows above the ones on screen, and below them.
    type PrepaintState = [Vec<AnyElement>; 2];

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.list.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.view.update(cx, |view, _| view.list.kept.drawn.clear());
        self.list.prepaint(window, cx);
        let selection = TextSelection::has_selection(window, cx);
        let (drawn, kept) = self
            .view
            .update(cx, |view, _| view.list.rows_drawn(selection));
        let (Some(first), Some(last)) = (drawn.first(), drawn.last()) else {
            return Default::default();
        };
        let above = kept.start..kept.end.min(first.0);
        let below = kept.start.max(last.0 + 1)..kept.end;
        // Rows next to the ones on screen go where the list would put them;
        // rows further away, somewhere past the edge.
        let gap = |near: bool| if near { px(0.) } else { bounds.size.height };
        let top = first.1.top().min(bounds.top()) - gap(above.end == first.0);
        let bottom = last.1.bottom().max(bounds.bottom()) + gap(below.start == last.0 + 1);
        let mask = ContentMask { bounds };
        window.with_content_mask(Some(mask), |window| {
            [
                self.stack(above, top, true, bounds, window, cx),
                self.stack(below, bottom, false, bounds, window, cx),
            ]
        })
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        [above, below]: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let view = self.view.downgrade();
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Capture
                || event.button != MouseButton::Left
                || !bounds.contains(&event.position)
            {
                return;
            }
            // Once the press has started a selection, extended one, or left
            // the one there was.
            let view = view.clone();
            window.defer(cx, move |window, cx| {
                let selection = TextSelection::has_selection(window, cx);
                let _ = view.update(cx, |view, _| {
                    if !selection {
                        view.list.kept.over = None;
                    }
                    view.list.kept.pressed = true;
                    view.list.keep_on_screen();
                });
            });
        });
        let view = self.view.downgrade();
        window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
            if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                let view = view.clone();
                window.defer(cx, move |window, cx| {
                    let selection = TextSelection::has_selection(window, cx);
                    let _ = view.update(cx, |view, _| {
                        // It can have started since the last frame.
                        if selection && view.list.kept.pressed {
                            view.list.keep_on_screen();
                        }
                        view.list.kept.pressed = false;
                    });
                });
            }
        });
        // Released outside the window.
        let view = self.view.downgrade();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
            if phase == DispatchPhase::Capture && event.pressed_button.is_none() {
                let _ = view.update(cx, |view, _| view.list.kept.pressed = false);
            }
        });
        // In the order of the conversation: it is the order of the copy.
        let mask = || Some(ContentMask { bounds });
        window.with_content_mask(mask(), |window| {
            for row in above {
                row.paint(window, cx);
            }
        });
        self.list.paint(window, cx);
        window.with_content_mask(mask(), |window| {
            for row in below {
                row.paint(window, cx);
            }
        });
    }
}
