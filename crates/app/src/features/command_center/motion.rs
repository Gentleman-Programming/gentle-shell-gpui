//! What moves when the user goes somewhere (S29): an outline goes from a card
//! to the panel as what the panel says comes in, and back to the card when it
//! is left; the next one and the one before come from their side; and what is
//! folded in the map comes out of its line.
//!
//! It is only drawn. What is chosen, read and answered changes at once, and
//! the panel's options and buttons are in their place from the first frame.
//! Something else to do starts from where all of it is. A frame is asked for
//! only while something moves, and with reduced motion nothing does.

use gentle_core::command_center::{Before, Layout, Spot};
use gpui_kit::*;

use super::map::{Map, RowLine, unit};
use super::{CommandCenter, Recipient};
use crate::features::workspace::SessionKey;
use crate::shared::ui;

/// How long going to a card's panel takes, and going back, in milliseconds.
const OPENS: u64 = 400;
const CLOSES: u64 = 320;
/// How long each part of the panel takes to come in, after the one over it.
const ENTERS: u64 = 260;
const FIRST: u64 = 40;
const EACH: u64 = 20;
const PARTS: usize = 5;
/// How far they come from: up or down, and from a side; px at 100 %.
const RISES: f32 = 14.;
const FALLS: f32 = -10.;
const ASIDE: f32 = 22.;
/// The options and the buttons are never less seen than this.
const SEEN: f32 = 0.4;
/// The outline gets there at this part of its time, and then fades.
const THERE: f32 = 0.8;
/// How tall it is at most around the panel, and how far inside it, px at 100 %.
const PANE: f32 = 150.;
const INSIDE: f32 = 6.;

/// How long unfolding takes, and folding, in milliseconds.
const UNFOLDS: u64 = 340;
const FOLDS: u64 = 220;

/// The user went from one panel to another.
pub(super) struct Turn {
    began: u64,
    way: Way,
    /// Where the outline came from, when that was in sight.
    from: Option<Bounds<Pixels>>,
    /// The card at its other end, and where it was.
    card: Option<RowLine>,
    card_was: Option<Bounds<Pixels>>,
}

#[derive(Clone, Copy, PartialEq)]
enum Way {
    Opens,
    Closes,
    /// To the next one, or to one before.
    Aside {
        back: bool,
    },
}

/// The user folded or unfolded something of the map.
pub(super) struct Folding {
    before: Before<SessionKey>,
    began: u64,
    long: u64,
}

/// How far it got at `now` of what takes `long` since `began`, 0 to 1.
fn part(now: u64, began: u64, long: u64) -> f32 {
    (now.saturating_sub(began) as f32 / long as f32).min(1.)
}

fn between(from: Bounds<Pixels>, to: Bounds<Pixels>, part: f32) -> Bounds<Pixels> {
    let go = |from: Pixels, to: Pixels| from + (to - from) * part;
    Bounds::new(
        point(go(from.left(), to.left()), go(from.top(), to.top())),
        size(
            go(from.size.width, to.size.width),
            go(from.size.height, to.size.height),
        ),
    )
}

/// The part of `at` seen in `view`.
fn seen(at: Bounds<Pixels>, view: Bounds<Pixels>) -> Option<Bounds<Pixels>> {
    at.intersects(&view).then(|| at.intersect(&view))
}

impl Folding {
    /// What was pressed.
    pub(super) fn pressed(&self) -> &Spot<SessionKey> {
        &self.before.pressed
    }

    pub(super) fn had(&self, spot: &Spot<SessionKey>) -> bool {
        self.before.had(spot)
    }

    pub(super) fn at(&self, now: u64) -> f32 {
        ease_out_quint()(part(now, self.began, self.long))
    }

    pub(super) fn place(&self, map: &mut Layout<SessionKey>, now: u64) {
        self.before.on_the_way(map, self.at(now));
    }
}

impl CommandCenter {
    /// Asks for the next frame while something moves, and forgets it once it
    /// is over.
    pub(super) fn follow_motion(&mut self, window: &Window, cx: &App) {
        let (now, calm) = (self.now(cx), cx.reduce_motion());
        let over = |began, long| calm || part(now, began, long) >= 1.;
        self.turn.take_if(|turn| over(turn.began, OPENS));
        let folding = &mut self.map.folding;
        folding.take_if(|folding| over(folding.began, folding.long));
        if self.turn.is_some() || self.map.folding.is_some() {
            window.request_animation_frame();
        }
    }

    /// The user went from `was` to who is chosen now.
    pub(super) fn turn(&mut self, was: Option<Recipient>, window: &Window, cx: &App) {
        let now = self.recipient();
        if was.as_ref().map(Recipient::id) == now.as_ref().map(Recipient::id) {
            return;
        }
        // Back to where the only column was, unless it was left by the map.
        match (&was, &now) {
            (None, Some(_)) => self.back = Some(self.page.offset()),
            (Some(_), None) => {
                if let Some(back) = self.back.take() {
                    self.page.set_offset(back);
                    self.map_at.set(None);
                }
            }
            _ => {}
        }
        if cx.reduce_motion() || self.size.get().width <= 0. {
            self.turn = None;
            return;
        }
        let number = |to: &Option<Recipient>| self.for_you.number(&to.as_ref()?.talk.key);
        let way = match (&was, &now) {
            (_, None) => Way::Closes,
            (None, _) => Way::Opens,
            _ => Way::Aside {
                back: number(&now)
                    .zip(number(&was))
                    .is_some_and(|(to, from)| to < from),
            },
        };
        let card = now.as_ref().or(was.as_ref()).map(|to| {
            let line = to.subagent.as_ref();
            let line = line.map(|subagent| self.line_of(&to.talk.key, &subagent.id, cx));
            // One that isn't on its card yet: the card.
            (Spot::Session(to.talk.key.clone()), line.flatten())
        });
        let card_was = card.as_ref().and_then(|card| self.card_at(card, window));
        let from = self.outline(window, cx).map(|(at, _)| at);
        let from = from.or_else(|| match way {
            Way::Closes => self.pane(window),
            _ => card_was,
        });
        self.turn = Some(Turn {
            began: self.now(cx),
            way,
            from,
            card,
            card_was,
        });
    }

    /// Where the top of the panel is seen on the window.
    fn pane(&self, window: &Window) -> Option<Bounds<Pixels>> {
        let unit = unit(window);
        let mut pane = self.panel_at.get()?;
        pane.size.height = pane.size.height.min(unit * PANE);
        let pane = pane.inset(unit * INSIDE);
        (pane.size.width > px(0.) && pane.size.height > px(0.)).then_some(pane)
    }

    /// Where a card, or that line under it, is seen on the window.
    fn card_at(&self, card: &RowLine, window: &Window) -> Option<Bounds<Pixels>> {
        let at = self.map.on_window(card, window)?;
        // In the only column, what is over the map hides it too.
        match self.map_at.get() {
            Some(_) => seen(at, self.page.bounds()),
            None => Some(at),
        }
    }

    /// The outline on its way between a card and the panel, and how strong it
    /// is.
    fn outline(&self, window: &Window, cx: &App) -> Option<(Bounds<Pixels>, f32)> {
        let turn = self.turn.as_ref()?;
        let closes = turn.way == Way::Closes;
        let went = part(
            self.now(cx),
            turn.began,
            if closes { CLOSES } else { OPENS },
        );
        if went >= 1. {
            return None;
        }
        let card = turn.card.as_ref();
        let card = card.and_then(|card| self.card_at(card, window));
        let (from, to) = match closes {
            true => (turn.from?, card.or(turn.card_was)?),
            false => (turn.from.or(card)?, self.pane(window)?),
        };
        let at = between(from, to, ease_out_quint()((went / THERE).min(1.)));
        let fades = ((went - THERE) / (1. - THERE)).max(0.);
        Some((at, 1. - fades))
    }

    pub(super) fn render_outline(&self, window: &Window, cx: &App) -> Option<Div> {
        let (at, strong) = self.outline(window, cx)?;
        let at = at - self.origin.get();
        let outline = div().debug_selector(|| "command-center-outline".into());
        Some(
            outline
                .absolute()
                .left(at.left())
                .top(at.top())
                .w(at.size.width)
                .h(at.size.height)
                .rounded_lg()
                .border_2()
                .border_color(ui::petal())
                .bg(ui::petal().opacity(0.07))
                .opacity(strong),
        )
    }

    /// The `n`th part of the panel, words alone, coming in.
    pub(super) fn enters<E: Styled>(&self, n: usize, words: E, cx: &App) -> E {
        let Some(turn) = &self.turn else {
            return words;
        };
        let after = turn.began + FIRST + n.min(PARTS) as u64 * EACH;
        let went = ease_out_quint()(part(self.now(cx), after, ENTERS));
        let (x, y) = match turn.way {
            Way::Opens => (0., RISES),
            Way::Closes => (0., FALLS),
            Way::Aside { back: false } => (ASIDE, 0.),
            Way::Aside { back: true } => (-ASIDE, 0.),
        };
        let far = |far: f32| rems(far * (1. - went) / 16.);
        words.relative().left(far(x)).top(far(y)).opacity(went)
    }

    /// A part of the panel that is pressed, or holds what is: it comes in
    /// where it stays.
    pub(super) fn settles<E: Styled>(&self, held: E, cx: &App) -> E {
        let Some(turn) = &self.turn else {
            return held;
        };
        let went = part(self.now(cx), turn.began, ENTERS);
        held.opacity(SEEN + (1. - SEEN) * went)
    }

    /// `pressed` is about to unfold, or to fold: the map goes from where it
    /// is now.
    pub(super) fn folds(&mut self, pressed: Spot<SessionKey>, unfolds: bool, cx: &App) {
        let before = self.map.before(pressed);
        self.map.folding = (!cx.reduce_motion()).then(|| Folding {
            before,
            began: self.now(cx),
            long: if unfolds { UNFOLDS } else { FOLDS },
        });
    }
}

impl Map {
    /// Where a card, or that line under it, is seen on the window.
    fn on_window(&self, card: &RowLine, window: &Window) -> Option<Bounds<Pixels>> {
        let (place, unit) = (self.place_of(card)?, unit(window));
        let view = self.scroll.bounds();
        let at = point(place.left, place.top + self.lead).map(|at| at * unit);
        let long = size(place.width, place.height).map(|side| side * unit);
        seen(
            Bounds::new(view.origin + self.scroll.offset() + at, long),
            view,
        )
    }
}
