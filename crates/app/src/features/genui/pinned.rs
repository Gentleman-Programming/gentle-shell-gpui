//! The conversation's side panel for pinned surfaces: the same live views
//! as in the conversation (an agent's update shows here at once), docked
//! beside it so they stay in sight while the conversation scrolls. Several
//! pinned surfaces are tabs; a tab's × unpins it.
//!
//! Its left edge drags to change its width, one for the whole app, kept in
//! `settings.json` ([`SETTINGS_KEY`]).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::diagram::DiagramEvent;
use super::{Surface, store};
use crate::shared::{language, themes, ui};

/// The chosen width's key in the app's `settings.json`: px at 100 %, absent
/// while nobody chose one.
const SETTINGS_KEY: &str = "genuiPinnedWidth";
/// The panel's narrowest, the widest it gets on its own and the room a
/// chosen width leaves the conversation (px at 100 %).
const MIN: f32 = 300.;
const DEFAULT_MAX: f32 = 560.;
const CONVERSATION_MIN: f32 = 320.;
/// Wider than any screen: more in the file is not a width.
const SAVED_MAX: f32 = 10_000.;

/// The width chosen for the app's pinned panels (px at 100 %), if any.
struct PinnedWidth {
    chosen: Option<f32>,
    /// While a divider is dragged: its session, and what was chosen (and is
    /// in the file) when the drag began. Behind a cell, so ending the drag
    /// redraws nobody.
    drag: RefCell<Option<(EntityId, Option<f32>)>>,
}

impl Global for PinnedWidth {}

/// Redraw `T` when the width changes. The first session reads the saved one.
pub fn follow<T: 'static>(cx: &mut Context<T>) -> Subscription {
    if !cx.has_global::<PinnedWidth>() {
        let chosen = store::dir(cx)
            .and_then(|dir| themes::read_key(&dir.join("settings.json"), SETTINGS_KEY))
            .and_then(|value| saved(&value));
        cx.set_global(PinnedWidth {
            chosen,
            drag: Default::default(),
        });
    }
    cx.observe_global::<PinnedWidth>(|_, cx| cx.notify())
}

/// The width a settings file holds; anything a drag can't leave is none.
fn saved(value: &serde_json::Value) -> Option<f32> {
    let width = value.as_f64()? as f32;
    (MIN..=SAVED_MAX).contains(&width).then_some(width)
}

pub fn chosen(cx: &App) -> Option<f32> {
    cx.try_global::<PinnedWidth>()?.chosen
}

fn choose(width: Option<f32>, cx: &mut App) {
    if chosen(cx) != width {
        cx.global_mut::<PinnedWidth>().chosen = width;
    }
}

fn save(cx: &App) {
    let Some(path) = store::dir(cx).map(|dir| dir.join("settings.json")) else {
        return;
    };
    let written = match chosen(cx) {
        Some(width) => themes::write_key(&path, SETTINGS_KEY, (width as u32).into()),
        None => themes::remove_key(&path, SETTINGS_KEY),
    };
    if let Err(err) = written {
        eprintln!("gentle-shell-gpui: could not save the pinned panel's width: {err}");
    }
}

/// Save the width once the drag that changed it is over. Asked by every
/// session's frame: GPUI ends a drag (let go anywhere, cancelled) with a
/// redraw of the window, not an event for who started it.
pub fn save_when_dropped(cx: &App) {
    if cx.has_active_drag() {
        return;
    }
    if let Some(width) = cx.try_global::<PinnedWidth>()
        && let Some((_, before)) = width.drag.take()
        && before != width.chosen
    {
        save(cx);
    }
}

/// The most a chosen width may take of a `session` px wide (at 100 %).
fn room(session: f32) -> f32 {
    session - CONVERSATION_MIN
}

/// The width to draw the panel at when `chosen` and `session` is what it
/// shares with the conversation (`0` when not measured yet). `None`, the
/// panel's own share, with nothing chosen or no room for both minimums.
fn chosen_width(chosen: Option<f32>, session: Pixels, rem: Pixels) -> Option<Pixels> {
    let scale = rem / px(16.);
    let (chosen, session) = (chosen?, session.as_f32() / scale);
    if session <= 0. {
        return Some(px(chosen * scale));
    }
    (room(session) >= MIN).then(|| px(chosen.min(room(session)) * scale))
}

/// What is chosen when the divider asks for `asked`, from the width chosen
/// when the drag began. Drawn narrower than that, the panel is at its widest
/// for now: asking for at least that keeps it.
fn dragged_to(before: Option<f32>, asked: Pixels, session: Pixels, rem: Pixels) -> Option<f32> {
    let scale = rem / px(16.);
    let (asked, room) = (asked.as_f32() / scale, room(session.as_f32() / scale));
    if room < MIN || (asked >= room && before.is_some_and(|before| before > room)) {
        return before;
    }
    Some(asked.clamp(MIN, room.min(SAVED_MAX)).round())
}

/// Dragged by the left edge of this session's panel.
struct PanelDrag(EntityId);

/// The sidebars' divider, over the panel's side padding.
fn divider(owner: EntityId, cx: &App) -> impl IntoElement {
    let label = language::text(cx, "workspace.sidebar.resize");
    let tip = label.clone();
    let dragging = cx
        .try_global::<PinnedWidth>()
        .is_some_and(|width| width.drag.borrow().is_some_and(|(by, _)| by == owner));
    ui::resize_handle("genui-pinned-resize", dragging, !cx.has_active_drag())
        .debug_selector(|| "genui-pinned-resize".into())
        .role(Role::Splitter)
        .aria_label(label)
        .absolute()
        .top_0()
        .bottom_0()
        .left_0()
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_drag(PanelDrag(owner), move |_, _, _, cx| {
            let before = chosen(cx);
            if let Some(width) = cx.try_global::<PinnedWidth>() {
                width.drag.replace(Some((owner, before)));
            }
            cx.new(|_| Empty)
        })
        .on_click(|event, _, cx| {
            if event.click_count() == 2 && chosen(cx).is_some() {
                choose(None, cx);
                save(cx);
            }
        })
        .tooltip(move |window, cx| {
            gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
        })
        .test_support()
}

/// `pinned` as (id, surface, title), `shown` the tab on top; a surface
/// shown expanded gets a note in its place (a view is drawn in one place).
/// `owner` is the session it is drawn in, `session` that session's measured
/// width.
pub fn panel(
    pinned: &[(String, Surface, String)],
    shown: &str,
    expanded: Option<&str>,
    owner: EntityId,
    session: &Rc<Cell<Pixels>>,
    rem_size: Pixels,
    cx: &App,
) -> AnyElement {
    let unpin_tip = language::text(cx, "genui.pinned.unpin");
    let tabs = h_flex()
        .id("genui-pinned-tabs")
        .px_2()
        .py_1p5()
        .gap_1()
        .min_w_0()
        .overflow_x_scroll()
        .child(
            Icon::new(IconName::Pin)
                .xsmall()
                .flex_shrink_0()
                .text_color(ui::muted()),
        )
        .children(pinned.iter().enumerate().map(|(i, (id, surface, title))| {
            let active = id == shown;
            let (show, unpin) = (surface.clone(), surface.clone());
            let tab_selector = format!("genui-pinned-tab-{id}");
            let close_selector = format!("genui-unpin-{id}");
            let tip = unpin_tip.clone();
            h_flex()
                .id(("genui-pinned-tab", i))
                .debug_selector(move || tab_selector)
                .role(Role::Tab)
                .aria_label(title.clone())
                .aria_selected(active)
                .flex_shrink_0()
                .max_w(rems(180. / 16.))
                .gap_1()
                .pl_2()
                .pr_1()
                .py_0p5()
                .rounded_md()
                .cursor_pointer()
                .text_size(rems(12. / 16.))
                .text_color(if active { ui::fg() } else { ui::muted() })
                .when(active, |d| d.bg(ui::raised()))
                .hover(|d| d.bg(ui::surface_hover()))
                .child(div().min_w_0().truncate().child(title.clone()))
                .child(
                    div()
                        .id(("genui-unpin", i))
                        .debug_selector(move || close_selector)
                        .flex_shrink_0()
                        .rounded_sm()
                        .text_color(ui::faint())
                        .hover(|d| d.text_color(ui::fg()))
                        .child(Icon::new(IconName::X).xsmall())
                        .role(Role::Button)
                        .aria_label(tip.clone())
                        .tooltip(move |window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(tip.clone())
                                .build(window, cx)
                        })
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            unpin.emit(DiagramEvent::Pin(false), cx);
                        })
                        .test_support(),
                )
                // Pinning again brings it to the front.
                .on_click(move |_, _, cx| show.emit(DiagramEvent::Pin(true), cx))
                .test_support()
        }));
    let body = pinned
        .iter()
        .find(|(id, ..)| id == shown)
        .map(|(id, surface, _)| {
            if expanded == Some(id.as_str()) {
                div()
                    .p_4()
                    .text_size(rems(12. / 16.))
                    .text_color(ui::faint())
                    .child(language::text(cx, "genui.pinned.expanded"))
                    .into_any_element()
            } else {
                surface
                    .view()
                    .cached(StyleRefinement::default().size_full())
                    .into_any_element()
            }
        });
    v_flex()
        .id("genui-pinned")
        .debug_selector(|| "genui-pinned".into())
        .relative()
        .map(
            |d| match chosen_width(chosen(cx), session.get(), rem_size) {
                Some(width) => d.w(width),
                None => d
                    .w(relative(0.4))
                    .min_w(rems(MIN / 16.))
                    .max_w(rems(DEFAULT_MAX / 16.)),
            },
        )
        .on_drag_move({
            let session = session.clone();
            move |event: &DragMoveEvent<PanelDrag>, window, cx| {
                if event.drag(cx).0 != owner {
                    return;
                }
                // Let go where the window didn't hear of it.
                if event.event.pressed_button != Some(MouseButton::Left) {
                    cx.stop_active_drag(window);
                    return;
                }
                let before = cx
                    .try_global::<PinnedWidth>()
                    .and_then(|width| width.drag.borrow().and_then(|(_, before)| before));
                // The pointer keeps the middle of the divider: 6 px wide at
                // 100 %, inside the panel's hairline.
                let rem = window.rem_size();
                let middle = px(1.) + rem * (3. / 16.);
                let asked = event.bounds.right() - event.event.position.x + middle;
                choose(dragged_to(before, asked, session.get(), rem), cx);
            }
        })
        .flex_shrink_0()
        .h_full()
        .border_l_1()
        .border_color(ui::border())
        .child(tabs)
        .child(div().flex_1().min_h_0().px_2().pb_2().children(body))
        .child(divider(owner, cx))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{chosen_width, dragged_to, saved};
    use gpui_kit::px;
    use serde_json::json;

    /// The rem at 80, 100 and 150 % interface size.
    const REMS: [f32; 3] = [12.8, 16., 24.];

    #[test]
    fn a_chosen_width_leaves_the_conversation_its_room_at_every_interface_size() {
        for rem in REMS {
            // Every length below is in px at 100 %.
            let at = |v: f32| px(v * rem / 16.);
            let shown = |chosen, session| {
                chosen_width(chosen, at(session), px(rem)).map(|w| f32::from(w / rem * 16.).round())
            };
            // No value: the panel's own share of the session, as ever.
            assert_eq!(shown(None, 1400.), None);
            assert_eq!(shown(Some(420.), 1400.), Some(420.));
            // It can pass the widest the panel gets on its own.
            assert_eq!(shown(Some(900.), 1400.), Some(900.));
            // A session too small for it: what leaves the conversation 320.
            assert_eq!(shown(Some(900.), 1000.), Some(680.));
            assert_eq!(shown(Some(900.), 620.), Some(300.));
            // Too narrow for both minimums: as with no value.
            assert_eq!(shown(Some(900.), 610.), None);
            // Not measured yet.
            assert_eq!(shown(Some(420.), 0.), Some(420.));
        }
    }

    #[test]
    fn a_drag_stays_between_the_minimums_and_keeps_a_width_that_only_fits_later() {
        for rem in REMS {
            let at = |v: f32| px(v * rem / 16.);
            let drag = |before, asked, session| dragged_to(before, at(asked), at(session), px(rem));
            assert_eq!(drag(None, 480.2, 1400.), Some(480.));
            assert_eq!(drag(Some(480.), 100., 1400.), Some(300.));
            assert_eq!(drag(Some(480.), 5000., 1400.), Some(1080.));
            // Drawn at 680 for now: pushing against that edge keeps 900,
            // pulling away from it chooses again.
            assert_eq!(drag(Some(900.), 700., 1000.), Some(900.));
            assert_eq!(drag(Some(900.), 500., 1000.), Some(500.));
            // No wider than what a new start takes from the file.
            let widest = drag(None, 20_000., 30_000.).unwrap();
            assert_eq!(saved(&json!(widest as u32)), Some(widest));
            // No room to choose in: nothing changes.
            assert_eq!(drag(None, 400., 600.), None);
            assert_eq!(drag(Some(900.), 400., 600.), Some(900.));
        }
    }

    #[test]
    fn only_a_width_a_drag_could_leave_counts_as_saved() {
        assert_eq!(saved(&json!(480)), Some(480.));
        assert_eq!(saved(&json!(300)), Some(300.));
        for bad in [
            json!(null),
            json!("480"),
            json!(true),
            json!([480]),
            json!(-480),
            json!(0),
            json!(299),
            json!(1e12),
        ] {
            assert_eq!(saved(&bad), None, "{bad}");
        }
    }
}
