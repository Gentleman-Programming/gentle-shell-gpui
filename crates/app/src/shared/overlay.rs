//! A live overlay: indicators that move for a whole agent turn (pulses,
//! shimmers, spinners, the composer's orbit) drawn on a layer of their own
//! instead of inside the view they belong to.
//!
//! Every frame an indicator asks for redraws the view it is drawn in and
//! that view's ancestors, and a cached view that redraws rebuilds every
//! view inside it. Drawn in place, a pulsing dot in the conversation would
//! rebuild the whole agent pane thirty times a second. Instead the view
//! lays out a still, invisible copy that holds the indicator's place
//! ([`LiveSlots::slot`]) and records where it landed; the [`LiveLayer`],
//! a small view drawn right after the owner (outside it, over its bounds),
//! draws the moving indicator there. The layer's frames redraw the layer
//! and the views above it, and the owner is reused from its cache.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::*;

use crate::shared::ui;

/// Builds an indicator: still in its placeholder, moving on the layer.
type Build = Rc<dyn Fn() -> AnyElement>;

/// Where an indicator sits and how to draw it.
struct Slot {
    bounds: Bounds<Pixels>,
    /// The content mask its placeholder was drawn under (a scrolled list's
    /// edge, say): the indicator is clipped to it too.
    clip: Bounds<Pixels>,
    build: Build,
    /// It belongs to something floating over the owner (see
    /// [`LiveSlots::floating`]): its own island's cover doesn't hide it
    /// (every other cover does), and it is drawn after the others.
    floats: bool,
}

/// Something floating over the owner's content.
struct Cover {
    owner: EntityId,
    bounds: Bounds<Pixels>,
    /// The key of the floating indicator inside it ([`LiveSlots::island`]),
    /// which it doesn't hide.
    holds: Option<ElementId>,
}

#[derive(Default)]
struct Registry {
    /// By the view that placed them and their key.
    slots: HashMap<(EntityId, ElementId), Slot>,
    /// What floats over the owner's content (an island): indicators under
    /// it aren't drawn, as their placeholders are covered.
    covers: Vec<Cover>,
}

impl Registry {
    /// The indicators to draw: none a cover hides (a floating one shows
    /// over its own island only), and what floats last, over the rest.
    fn drawn(&self) -> Vec<(&(EntityId, ElementId), &Slot)> {
        let mut shown: Vec<_> = self
            .slots
            .iter()
            .filter(|((owner, key), slot)| {
                let own_island = |cover: &Cover| {
                    slot.floats && cover.owner == *owner && cover.holds.as_ref() == Some(key)
                };
                !self
                    .covers
                    .iter()
                    .any(|cover| cover.bounds.intersects(&slot.bounds) && !own_island(cover))
            })
            .collect();
        shown.sort_by_key(|(_, slot)| slot.floats);
        shown
    }
}

/// The indicators placed this frame. Each view clears its own as it
/// renders and places them again; a view reused from its cache keeps
/// them, since its layout didn't change.
#[derive(Clone, Default)]
pub(crate) struct LiveSlots(Rc<RefCell<Registry>>);

impl LiveSlots {
    /// Forget the indicators and covers `owner` placed: it renders again.
    pub(crate) fn clear(&self, owner: EntityId) {
        let mut registry = self.0.borrow_mut();
        registry.slots.retain(|(view, _), _| *view != owner);
        registry.covers.retain(|cover| cover.owner != owner);
    }

    /// A placeholder for the indicator `build` makes, keyed by `key` among
    /// the view's indicators: a still, invisible copy laid out in its
    /// place, while the [`LiveLayer`] draws the moving one over it. Style
    /// the placeholder as the indicator would be placed (absolute insets,
    /// say); `build` sets its own text style, since the layer doesn't
    /// inherit the place's.
    pub(crate) fn slot(
        &self,
        key: impl Into<ElementId>,
        build: impl Fn() -> AnyElement + 'static,
    ) -> Div {
        self.place(key.into(), build, false)
    }

    /// [`Self::slot`] for an indicator inside something that floats over
    /// the owner's content and puts in its [`Self::island`] cover (a bubble
    /// over the conversation): that cover hides the indicators under it but
    /// not this one, which is drawn over them. Every other cover (the drop
    /// veil, another island) hides it like any indicator.
    pub(crate) fn floating(
        &self,
        key: impl Into<ElementId>,
        build: impl Fn() -> AnyElement + 'static,
    ) -> Div {
        self.place(key.into(), build, true)
    }

    fn place(&self, key: ElementId, build: impl Fn() -> AnyElement + 'static, floats: bool) -> Div {
        let build: Build = Rc::new(build);
        let held = ui::still(|| build());
        let slots = self.clone();
        div().relative().invisible().child(held).child(
            canvas(
                move |bounds, window, _| {
                    let slot = Slot {
                        bounds,
                        clip: window.content_mask().bounds,
                        build,
                        floats,
                    };
                    let owner = window.current_view();
                    slots.0.borrow_mut().slots.insert((owner, key), slot);
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0(),
        )
    }

    /// The keys of the indicators the layer would draw now, in its order.
    #[cfg(all(test, unix))]
    pub(crate) fn drawn_keys(&self) -> Vec<ElementId> {
        let registry = self.0.borrow();
        registry
            .drawn()
            .into_iter()
            .map(|((_, key), _)| key.clone())
            .collect()
    }

    /// Put in something that floats over the view's content (an island,
    /// absolute): indicators it covers aren't drawn. Only the part of it
    /// left visible by the clips it is drawn under covers anything.
    pub(crate) fn cover(&self) -> impl IntoElement {
        self.cover_holding(None)
    }

    /// [`Self::cover`] for an island that holds the floating indicator
    /// `key` ([`Self::floating`]): every indicator it covers but that one
    /// isn't drawn.
    pub(crate) fn island(&self, key: impl Into<ElementId>) -> impl IntoElement {
        self.cover_holding(Some(key.into()))
    }

    fn cover_holding(&self, holds: Option<ElementId>) -> impl IntoElement {
        let slots = self.clone();
        canvas(
            move |bounds, window, _| {
                let owner = window.current_view();
                let shown = bounds.intersect(&window.content_mask().bounds);
                slots.0.borrow_mut().covers.push(Cover {
                    owner,
                    bounds: shown,
                    holds,
                });
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
    }
}

/// Draws the indicators in [`LiveSlots`] where their placeholders are. The
/// view that places them hands it out; whoever draws that view draws the
/// layer right after it, over its bounds. Not cached, and it takes no
/// mouse.
pub(crate) struct LiveLayer {
    slots: LiveSlots,
}

impl LiveLayer {
    pub(crate) fn new(slots: LiveSlots) -> Self {
        Self { slots }
    }
}

impl Render for LiveLayer {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        crate::shared::diagnostics::render("LiveLayer");
        div()
            .absolute()
            .inset_0()
            .child(Indicators(self.slots.clone()))
    }
}

/// The layer's element: the slots are read in prepaint, once the
/// placeholders drawn before it have recorded where they landed.
struct Indicators(LiveSlots);

impl IntoElement for Indicators {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for Indicators {
    type RequestLayoutState = ();
    type PrepaintState = Vec<(AnyElement, Bounds<Pixels>)>;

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
    ) -> (LayoutId, Self::RequestLayoutState) {
        (window.request_layout(Style::default(), None, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let shown: Vec<_> = {
            let registry = (self.0).0.borrow();
            registry
                .drawn()
                .into_iter()
                .map(|(_, slot)| (slot.bounds, slot.clip, slot.build.clone()))
                .collect()
        };
        shown
            .into_iter()
            .map(|(bounds, clip, build)| {
                let mut element = build();
                window.with_content_mask(Some(ContentMask { bounds: clip }), |window| {
                    element.layout_as_root(bounds.size.into(), window, cx);
                    element.prepaint_at(bounds.origin, window, cx);
                });
                (element, clip)
            })
            .collect()
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        indicators: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        for (element, clip) in indicators {
            window.with_content_mask(Some(ContentMask { bounds: *clip }), |window| {
                element.paint(window, cx)
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use gpui_kit::{
        AppContext as _, Bounds, Context, ElementId, Entity, EntityId, InteractiveElement as _,
        IntoElement, ParentElement as _, Pixels, Render, Styled as _, TestAppContext, Window, div,
        point, px, size,
    };

    use super::{Cover, LiveLayer, LiveSlots, Registry, Slot};

    fn bounds(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    fn slot(at: Bounds<Pixels>, floats: bool) -> Slot {
        Slot {
            bounds: at,
            clip: at,
            build: Rc::new(|| div().into_any_element()),
            floats,
        }
    }

    fn drawn(registry: &Registry) -> Vec<ElementId> {
        registry
            .drawn()
            .into_iter()
            .map(|((_, key), _)| key.clone())
            .collect()
    }

    /// A floating indicator shows over its own island's cover, drawn after
    /// the rest, while that cover hides what lies under it; any other cover
    /// (another island, the drop veil, another view's island holding a key
    /// of the same name) hides the floating one too.
    #[test]
    fn a_floating_indicator_hides_under_every_cover_but_its_own_island() {
        let owner = EntityId::from(1_u64);
        let other = EntityId::from(2_u64);
        let wave: ElementId = "wave".into();
        let pulse: ElementId = "pulse".into();
        let bubble = bounds(100., 400., 200., 40.);
        let mut registry = Registry::default();
        registry.slots.insert(
            (owner, wave.clone()),
            slot(bounds(110., 410., 30., 20.), true),
        );
        registry.slots.insert(
            (owner, pulse.clone()),
            slot(bounds(150., 405., 10., 10.), false),
        );
        registry.covers.push(Cover {
            owner,
            bounds: bubble,
            holds: Some(wave.clone()),
        });
        assert_eq!(
            drawn(&registry),
            std::slice::from_ref(&wave),
            "the island hides the pulse"
        );

        // The same key held by another view's island is not its own.
        registry.covers[0].owner = other;
        assert!(drawn(&registry).is_empty());
        registry.covers[0].owner = owner;

        // Another island over it (the task list), or the veil.
        for cover in [bounds(120., 380., 300., 200.), bounds(0., 0., 800., 600.)] {
            registry.covers.push(Cover {
                owner,
                bounds: cover,
                holds: None,
            });
            assert!(drawn(&registry).is_empty(), "covered by {cover:?}");
            registry.covers.pop();
        }
        // A cover beside it hides nothing of it.
        registry.covers.push(Cover {
            owner,
            bounds: bounds(0., 0., 80., 80.),
            holds: None,
        });
        assert_eq!(drawn(&registry), [wave]);
    }

    /// A cover far taller than the clip it sits in, and an indicator just
    /// below that clip: on screen, nothing lies over it.
    struct Host {
        slots: LiveSlots,
        layer: Entity<LiveLayer>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            self.slots.clear(cx.entity_id());
            div()
                .relative()
                .size_full()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .h(px(50.))
                                .overflow_hidden()
                                .child(div().relative().h(px(200.)).child(self.slots.cover())),
                        )
                        .child(div().mt(px(20.)).child(self.slots.slot("probe", || {
                            div()
                                .size(px(10.))
                                .debug_selector(|| "probe".into())
                                .into_any_element()
                        }))),
                )
                .child(self.layer.clone())
        }
    }

    #[gpui::test]
    fn a_cover_hides_nothing_past_the_clip_it_is_drawn_under(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, cx| {
            let slots = LiveSlots::default();
            let layer = cx.new(|_| LiveLayer::new(slots.clone()));
            Host { slots, layer }
        });
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("probe").is_some(),
            "the clipped-away part of the cover lies over nothing"
        );
    }
}
