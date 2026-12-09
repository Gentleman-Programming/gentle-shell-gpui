//! Whether selecting text copies it to the clipboard as soon as the mouse
//! button goes up (app-wide), saved in the app's `settings.json`
//! ([`SETTINGS_KEY`]). On by default.

use crate::shared::{language, ui};
use gentle_core::copy_on_select::{
    CHIP_FADE, CHIP_VISIBLE, Press, chip_lifetime, chip_origin, should_copy,
};
#[cfg(test)]
use gpui_kit::Entity;
use gpui_kit::EntityId;
use gpui_kit::assets::IconName;
use gpui_kit::base::TextSelection;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::{
    Anchor, AnyElement, AnyView, App, ClipboardItem, Context, Global, IntoElement, MouseButton,
    MouseDownEvent, MouseUpEvent, ParentElement as _, Pixels, Point, Render, RenderOnce,
    SharedString, Styled as _, Window, WindowId, anchored, canvas, deferred, div, px,
};
use std::collections::HashMap;
use std::ops::Range;
#[cfg(test)]
use std::time::Duration;

/// `false` turns copy on select off; missing (the default) leaves it on.
const SETTINGS_KEY: &str = "copyOnSelect";

struct CopyOnSelect(bool);

impl Global for CopyOnSelect {}

/// Read the saved choice (on when nothing is saved).
pub fn init(cx: &mut App) {
    let on = crate::shared::themes::store_path()
        .and_then(|path| crate::shared::themes::read_key(&path, SETTINGS_KEY))
        .and_then(|value| value.as_bool())
        .unwrap_or(true);
    cx.set_global(CopyOnSelect(on));
}

/// Whether a finished selection is copied.
pub fn enabled(cx: &App) -> bool {
    cx.try_global::<CopyOnSelect>().is_none_or(|c| c.0)
}

/// Turn copy on select on or off, and save it. Written at once (a click, a
/// small file), so writes can't land out of order.
pub fn set(on: bool, cx: &mut App) {
    cx.set_global(CopyOnSelect(on));
    if let Some(path) = crate::shared::themes::store_path()
        && let Err(err) = crate::shared::themes::write_key(&path, SETTINGS_KEY, on.into())
    {
        eprintln!("gentle-shell-gpui: could not save copy on select: {err}");
    }
}

/// The "Copied" chips on screen, one per window.
#[derive(Default)]
struct Chips {
    on_screen: HashMap<WindowId, Chip>,
    /// Counts copies, so every chip is a new one to the animator.
    copies: usize,
}

struct Chip {
    /// Where the button went up, in window coordinates.
    at: (f32, f32),
    /// Which copy this is: an older copy's timer must not hide the chip a
    /// newer copy restarted.
    serial: usize,
}

impl Global for Chips {}

/// Show the "Copied" chip by `at` (where the button went up) after something
/// was copied by selecting, for every surface. A chip already showing moves to
/// the new point and starts over. Does nothing when copy on select is off.
pub fn announce(at: Point<Pixels>, window: &mut Window, cx: &mut App) {
    if !enabled(cx) {
        return;
    }
    let id = window.window_handle().window_id();
    let chips = cx.default_global::<Chips>();
    chips.copies += 1;
    let serial = chips.copies;
    chips.on_screen.insert(
        id,
        Chip {
            at: position(at),
            serial,
        },
    );
    let life = chip_lifetime(cx.reduce_motion());
    window
        .spawn(cx, async move |cx| {
            cx.background_executor().timer(life).await;
            cx.update(|window, cx| {
                let chips = cx.default_global::<Chips>();
                if chips
                    .on_screen
                    .get(&id)
                    .is_some_and(|chip| chip.serial == serial)
                {
                    chips.on_screen.remove(&id);
                    window.refresh();
                }
            })
            .ok();
        })
        .detach();
    window.refresh();
}

/// The chip, drawn above everything at its place and never in the way: a
/// deferred, window-anchored element with no handlers, so it has no hitbox,
/// takes no clicks or focus and shifts nothing.
fn chip_element(window: &Window, cx: &App) -> Option<AnyElement> {
    let chip = cx
        .try_global::<Chips>()?
        .on_screen
        .get(&window.window_handle().window_id())?;
    let size = window.viewport_size();
    let (x, y) = chip_origin(chip.at, (size.width.into(), size.height.into()));
    let text = language::text(cx, "copy_on_select.copied");
    let body = ui::chip(text, ui::success())
        .flex()
        .flex_row_reverse()
        .items_center()
        .gap_1()
        .child(
            Icon::new(IconName::Check)
                .xsmall()
                .text_color(ui::success()),
        );
    #[cfg(test)]
    let body = {
        use gpui_kit::InteractiveElement as _;
        body.id("copied-chip-body")
            .debug_selector(|| "copied-chip".into())
    };
    let id = ("copied-chip", chip.serial);
    let shown = if cx.reduce_motion() {
        body.into_any_element()
    } else {
        // A holder for the fade, so the chip's own entrance and the fade
        // multiply instead of fighting over one opacity.
        ui::fade_out(
            id,
            CHIP_VISIBLE,
            CHIP_FADE,
            div().child(ui::appear(id, body)),
        )
        .into_any_element()
    };
    Some(
        deferred(
            anchored()
                .position(Point::new(px(x), px(y)))
                .anchor(Anchor::TopLeft)
                .child(shown),
        )
        .with_priority(usize::MAX)
        .into_any_element(),
    )
}

/// Where and how the left button last went down: the press a release ends.
#[derive(Default)]
struct Pressed(Option<Down>);

struct Down {
    at: (f32, f32),
    selectable: bool,
    /// The window `TextSelection`'s text when the button went down.
    text: String,
    /// The focused input and its selected range when the button went down
    /// (before anything handled the press).
    input: Option<(EntityId, Range<usize>)>,
}

impl Global for Pressed {}

/// An invisible element that hooks its window so finishing a mouse selection
/// gesture in it copies the selection, silently. Window listeners can only be
/// registered while painting, so put it in the window's view tree (see
/// [`Watched`]).
///
/// The press is tracked on capture (so nothing can swallow it) and read after
/// the release has been handled everywhere, so the widgets have ended their
/// gestures and settled their selections:
/// - a press that began on read-only text reads the window-wide
///   `TextSelection` (conversation, previews, memory, the diff viewer…);
/// - otherwise, if an input holds focus (composer, searches, the file editor),
///   its own selected text is copied, but only when the gesture changed that
///   input's selection (or focus moved to it), or the press began inside its
///   bounds (a double click on an already selected word); a drag that starts on
///   a scrollbar, a divider or empty space never re-copies the input's old
///   selection; a masked input refuses it, as it does for ⌘C;
/// - terminals copy their own selection and are neither of those.
pub fn layer() -> impl IntoElement {
    Layer
}

/// [`layer`]'s element: the hook, plus the "Copied" chip while one shows.
#[derive(IntoElement)]
struct Layer;

impl RenderOnce for Layer {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        div()
            .absolute()
            .size_0()
            .child(hook())
            .children(chip_element(window, cx))
    }
}

fn hook() -> impl IntoElement {
    canvas(
        |_, _, _| (),
        |_, _, window, _| {
            window.on_mouse_event(|event: &MouseDownEvent, phase, window, cx| {
                if !phase.capture() || event.button != MouseButton::Left {
                    return;
                }
                let selectable = TextSelection::is_selectable_at(event.position, window, cx);
                let text = TextSelection::selected_text(window, cx);
                let input = focused_input_state(window, cx).map(|input| (input.id, input.range));
                cx.default_global::<Pressed>().0 = Some(Down {
                    at: position(event.position),
                    selectable,
                    text,
                    input,
                });
            });
            window.on_mouse_event(|event: &MouseUpEvent, phase, window, cx| {
                if !phase.capture() || event.button != MouseButton::Left {
                    return;
                }
                let Some(down) = cx.default_global::<Pressed>().0.take() else {
                    return;
                };
                let press = Press {
                    down: down.at,
                    up: position(event.position),
                    click_count: event.click_count,
                    shift: event.modifiers.shift,
                };
                if !enabled(cx) || !press.is_selection_gesture() {
                    return;
                }
                let event_up = event.position;
                window.defer(cx, move |window, cx| {
                    // Read-only text first: a press on selectable text, or a
                    // gesture that changed the window selection (a drag that
                    // starts in the margin around text), copies it. Otherwise
                    // the focused input gets its turn; the two never both fire.
                    let text = TextSelection::selected_text(window, cx);
                    if (down.selectable || text != down.text) && !text.trim().is_empty() {
                        let text = text.trim();
                        if should_copy(true, &press, text) {
                            cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
                            announce(event_up, window, cx);
                        }
                    } else if !down.selectable {
                        copy_focused_input(&press, down.input, event_up, window, cx);
                    }
                });
            });
        },
    )
    .absolute()
    .size_0()
}

/// A window's root view with copy on select hooked in, around its content.
pub struct Watched(AnyView);

impl Watched {
    pub fn new(content: impl Into<AnyView>) -> Self {
        Self(content.into())
    }
}

impl Render for Watched {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.0.clone()).child(layer())
    }
}

fn position(point: Point<Pixels>) -> (f32, f32) {
    (point.x.into(), point.y.into())
}

/// The focused input as the hook sees it.
struct FocusedInput {
    id: EntityId,
    range: Range<usize>,
    bounds: gpui_kit::Bounds<Pixels>,
    /// The selected text, when it may be copied out (not masked, not empty).
    text: Option<String>,
}

/// The focused text input (single line, multi line or editor), if any, read
/// straight from its state. Reading has no side effects.
fn focused_input_state(window: &mut Window, cx: &mut App) -> Option<FocusedInput> {
    let in_input = window
        .context_stack()
        .last()
        .is_some_and(|context| context.contains("Input"));
    if !in_input {
        return None;
    }
    let state = window.focused_input(cx)?;
    if let Some(input) = state.as_input() {
        let (id, input) = (input.entity_id(), input.read(cx));
        Some(FocusedInput {
            id,
            range: input.selected_range(),
            bounds: input.input_bounds(),
            text: selected(input.is_copyable(), || input.selected_value()),
        })
    } else if let Some(textarea) = state.as_textarea() {
        let (id, input) = (textarea.entity_id(), textarea.read(cx));
        Some(FocusedInput {
            id,
            range: input.selected_range(),
            bounds: input.input_bounds(),
            text: selected(input.is_copyable(), || input.selected_value()),
        })
    } else if let Some(editor) = state.as_editor() {
        let (id, input) = (editor.entity_id(), editor.read(cx));
        Some(FocusedInput {
            id,
            range: input.selected_range(),
            bounds: input.input_bounds(),
            text: selected(input.is_copyable(), || input.selected_value()),
        })
    } else {
        None
    }
}

/// Copy what the focused input has selected, straight from its state (no
/// `Copy` action, so a pane's own Copy handler can never answer with an old
/// conversation selection or a toast). `before` is the focused input and its
/// selected range at mouse down. Copies only when the gesture changed things
/// (another input is focused now, or its selected range moved, as a drag that
/// starts in the input's padding does) or the press began inside the input's
/// bounds. Nothing is written for a blank selection or a masked input (as for
/// ⌘C); an input with no bounds (one-time-code fields) never copies.
fn copy_focused_input(
    press: &Press,
    before: Option<(EntityId, Range<usize>)>,
    up: Point<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(input) = focused_input_state(window, cx) else {
        return;
    };
    let changed = before.is_none_or(|(id, range)| id != input.id || range != input.range);
    let pressed_inside = input
        .bounds
        .contains(&Point::new(press.down.0.into(), press.down.1.into()));
    if !changed && !pressed_inside {
        return;
    }
    if let Some(text) = input.text
        && should_copy(true, press, &text)
    {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        announce(up, window, cx);
    }
}

/// The input's selected text, when it may be copied out.
fn selected(copyable: bool, text: impl FnOnce() -> SharedString) -> Option<String> {
    copyable.then(|| text().to_string())
}

/// Where the chip is shown in the window now, if it is.
#[cfg(test)]
fn shown_at(window: &Window, cx: &App) -> Option<(f32, f32)> {
    let id = window.window_handle().window_id();
    cx.try_global::<Chips>()?
        .on_screen
        .get(&id)
        .map(|chip| chip.at)
}

/// Set the choice for a test, without touching the saved settings.
#[cfg(test)]
fn set_for_test(on: bool, cx: &mut App) {
    cx.set_global(CopyOnSelect(on));
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
    use gpui_kit::{AppContext as _, Bounds, InteractiveElement as _};
    use gpui_kit::{
        ClipboardItem, Context, IntoElement, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent,
        TestAppContext, VisualTestContext, point, px,
    };

    const TEXT: &str = "hello selectable world";
    const MARGIN_TEXT: &str = "margin paragraph text";
    /// What the pane's Copy handler finds when a field has no selection.
    const STALE: &str = "old conversation selection";

    struct Fixture {
        masked: Entity<InputState>,
        spaces: Entity<InputState>,
        plain: Entity<InputState>,
        padded: Entity<TextareaState>,
        empty: Entity<InputState>,
    }

    impl Render for Fixture {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                // Like the agent pane's `copy_selection`: ahead of the input,
                // a Copy with no field selection copies the conversation's
                // old `TextSelection` (and would toast).
                .capture_action(
                    cx.listener(|this, _: &gpui_kit::base::input::Copy, window, cx| {
                        if [&this.plain, &this.spaces, &this.masked, &this.empty]
                            .iter()
                            .any(|input| input.read(cx).is_copyable())
                            || this.padded.read(cx).is_copyable()
                        {
                            return;
                        }
                        // gpui-base keeps the window selection on a Shift
                        // press; the test window drops it, so a stand-in
                        // for the old conversation selection is used then.
                        let text = TextSelection::selected_text(window, cx);
                        let text = text.trim();
                        let text = if text.is_empty() { STALE } else { text };
                        cx.stop_propagation();
                        cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
                    }),
                )
                .child(gpui_kit::base::TextSelectionLayer)
                .child(layer())
                .child(
                    div()
                        .id("text")
                        .debug_selector(|| "text".into())
                        .w(px(200.))
                        .child(gpui_kit::base::SelectableText::new("run", TEXT)),
                )
                .child(
                    // Like a bubble or the preview: read-only text inside a
                    // padded block; the padding is in the view, not on text.
                    div()
                        .id("margin")
                        .debug_selector(|| "margin".into())
                        .w(px(224.))
                        .pl(px(24.))
                        .child(gpui_kit::base::SelectableText::new(
                            "margin-run",
                            MARGIN_TEXT,
                        )),
                )
                .child(
                    div()
                        .id("blank")
                        .debug_selector(|| "blank".into())
                        .w(px(200.))
                        .child(gpui_kit::base::SelectableText::new("blank-run", "      ")),
                )
                .child(
                    div()
                        .id("other")
                        .debug_selector(|| "other".into())
                        .w(px(200.))
                        .h(px(20.))
                        .child("elsewhere"),
                )
                .child(
                    div()
                        .id("button")
                        .debug_selector(|| "button".into())
                        .w(px(200.))
                        .h(px(20.))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child("a button"),
                )
                .child(
                    div()
                        .debug_selector(|| "plain".into())
                        .w(px(200.))
                        .child(Input::new(&self.plain)),
                )
                .child(
                    // A multi-line field like the composer: its text element
                    // holds the press, and its padding (left of the text)
                    // is outside `input_bounds()`.
                    div()
                        .debug_selector(|| "padded".into())
                        .w(px(200.))
                        .child(Textarea::new(&self.padded)),
                )
                .child(
                    div()
                        .debug_selector(|| "empty".into())
                        .w(px(200.))
                        .child(Input::new(&self.empty)),
                )
                .child(
                    div()
                        .debug_selector(|| "spaces".into())
                        .w(px(200.))
                        .child(Input::new(&self.spaces)),
                )
                .child(
                    div()
                        .debug_selector(|| "masked".into())
                        .w(px(200.))
                        .child(Input::new(&self.masked)),
                )
        }
    }

    fn mount(cx: &mut TestAppContext) -> &mut VisualTestContext {
        cx.update(gpui_kit::init);
        let (_, cx) = cx.add_window_view(|window, cx| {
            let fixture = cx.new(|cx| Fixture {
                plain: cx.new(|cx| InputState::new(window, cx).default_value(TEXT)),
                padded: cx.new(|cx| TextareaState::new(window, cx).default_value(TEXT)),
                empty: cx.new(|cx| InputState::new(window, cx)),
                spaces: cx.new(|cx| InputState::new(window, cx).default_value("        ")),
                masked: cx.new(|cx| InputState::new(window, cx).masked(true).default_value(TEXT)),
            });
            gpui_kit::base::Root::new(fixture, window, cx)
        });
        cx.run_until_parked();
        cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("sentinel".into())));
        cx
    }

    fn clipboard(cx: &mut VisualTestContext) -> String {
        cx.run_until_parked();
        cx.update(|_, cx| {
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .unwrap_or_default()
        })
    }

    fn bounds(cx: &mut VisualTestContext, name: &'static str) -> Bounds<Pixels> {
        cx.debug_bounds(name).unwrap()
    }

    fn drag_across(cx: &mut VisualTestContext, name: &'static str) {
        let b = bounds(cx, name);
        let y = b.center().y;
        cx.simulate_mouse_down(
            point(b.left() + px(12.), y),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.simulate_mouse_move(
            point(b.right() - px(12.), y),
            Some(MouseButton::Left),
            Modifiers::none(),
        );
        cx.simulate_mouse_up(
            point(b.right() - px(12.), y),
            MouseButton::Left,
            Modifiers::none(),
        );
    }

    fn click(cx: &mut VisualTestContext, name: &'static str) {
        let at = bounds(cx, name).center();
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    }

    #[gpui::test]
    fn dragging_over_read_only_text_copies_it(cx: &mut TestAppContext) {
        let cx = mount(cx);
        drag_across(cx, "text");
        assert_eq!(clipboard(cx), TEXT);
    }

    #[gpui::test]
    fn a_plain_click_copies_nothing(cx: &mut TestAppContext) {
        let cx = mount(cx);
        click(cx, "text");
        assert_eq!(clipboard(cx), "sentinel");
    }

    #[gpui::test]
    fn setting_off_copies_nothing(cx: &mut TestAppContext) {
        let cx = mount(cx);
        cx.update(|_, cx| set_for_test(false, cx));
        drag_across(cx, "text");
        assert_eq!(clipboard(cx), "sentinel");
        drag_across(cx, "plain");
        assert_eq!(clipboard(cx), "sentinel");
    }

    #[gpui::test]
    fn a_blank_selection_copies_nothing(cx: &mut TestAppContext) {
        let cx = mount(cx);
        drag_across(cx, "blank");
        assert_eq!(clipboard(cx), "sentinel");
    }

    #[gpui::test]
    fn dragging_inside_an_input_copies_its_selection(cx: &mut TestAppContext) {
        let cx = mount(cx);
        drag_across(cx, "plain");
        assert_eq!(clipboard(cx), TEXT);
    }

    /// Press `from_left` px right of the element's left edge (in its
    /// padding when small), drag to `to_left` px and release.
    fn drag_between(cx: &mut VisualTestContext, name: &'static str, from_left: f32, to_left: f32) {
        let b = bounds(cx, name);
        let y = b.center().y;
        cx.simulate_mouse_down(
            point(b.left() + px(from_left), y),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.simulate_mouse_move(
            point(b.left() + px(to_left), y),
            Some(MouseButton::Left),
            Modifiers::none(),
        );
        cx.simulate_mouse_up(
            point(b.left() + px(to_left), y),
            MouseButton::Left,
            Modifiers::none(),
        );
    }

    #[gpui::test]
    fn a_drag_starting_in_the_margin_of_read_only_text_copies_the_selection(
        cx: &mut TestAppContext,
    ) {
        let cx = mount(cx);
        drag_between(cx, "margin", 6., 200.);
        let copied = clipboard(cx);
        assert!(
            copied.starts_with("margin") && MARGIN_TEXT.starts_with(&copied),
            "{copied:?}"
        );
    }

    #[gpui::test]
    fn an_unchanged_read_only_selection_is_not_copied_by_a_drag_in_empty_space(
        cx: &mut TestAppContext,
    ) {
        let cx = mount(cx);
        drag_across(cx, "text");
        assert_eq!(clipboard(cx), TEXT);
        sentinel(cx);
        drag_across(cx, "other");
        assert_eq!(clipboard(cx), "sentinel");
        // A margin gesture that selects nothing new copies nothing either.
        drag_between(cx, "margin", 4., 10.);
        assert_eq!(clipboard(cx), "sentinel");
    }

    #[gpui::test]
    fn double_clicking_an_already_selected_read_only_word_copies_it_again(cx: &mut TestAppContext) {
        let cx = mount(cx);
        let at = bounds(cx, "text").origin + point(px(6.), px(8.));
        double_click(cx, at);
        let first = clipboard(cx);
        assert!(!first.is_empty() && first != "sentinel", "{first:?}");
        sentinel(cx);
        double_click(cx, at);
        assert_eq!(clipboard(cx), first);
    }

    /// Double click at `at`: two presses with their click counts.
    fn double_click(cx: &mut VisualTestContext, at: Point<Pixels>) {
        for count in [1, 2] {
            cx.simulate_event(MouseDownEvent {
                position: at,
                modifiers: Modifiers::none(),
                button: MouseButton::Left,
                click_count: count,
                first_mouse: false,
            });
            cx.simulate_event(MouseUpEvent {
                position: at,
                modifiers: Modifiers::none(),
                button: MouseButton::Left,
                click_count: count,
            });
        }
    }

    fn sentinel(cx: &mut VisualTestContext) {
        cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("sentinel".into())));
    }

    #[gpui::test]
    fn double_clicking_a_word_in_an_input_copies_the_word(cx: &mut TestAppContext) {
        let cx = mount(cx);
        let at = bounds(cx, "plain").origin + point(px(14.), px(16.));
        double_click(cx, at);
        assert_eq!(clipboard(cx), "hello");
    }

    #[gpui::test]
    fn a_drag_outside_the_focused_input_does_not_copy_its_old_selection(cx: &mut TestAppContext) {
        let cx = mount(cx);
        let at = bounds(cx, "plain").origin + point(px(14.), px(16.));
        double_click(cx, at);
        assert_eq!(clipboard(cx), "hello");
        sentinel(cx);
        drag_across(cx, "other");
        assert_eq!(clipboard(cx), "sentinel");
    }

    #[gpui::test]
    fn a_drag_on_another_interactive_element_does_not_copy_the_old_selection(
        cx: &mut TestAppContext,
    ) {
        let cx = mount(cx);
        let at = bounds(cx, "plain").origin + point(px(14.), px(16.));
        double_click(cx, at);
        sentinel(cx);
        drag_across(cx, "button");
        assert_eq!(clipboard(cx), "sentinel");
    }

    #[gpui::test]
    fn a_new_gesture_in_the_input_copies_again_after_an_outside_drag(cx: &mut TestAppContext) {
        let cx = mount(cx);
        let at = bounds(cx, "plain").origin + point(px(14.), px(16.));
        double_click(cx, at);
        sentinel(cx);
        drag_across(cx, "other");
        assert_eq!(clipboard(cx), "sentinel");
        drag_across(cx, "plain");
        assert_eq!(clipboard(cx), TEXT);
        sentinel(cx);
        drag_across(cx, "button");
        assert_eq!(clipboard(cx), "sentinel");
        double_click(cx, at);
        assert_eq!(clipboard(cx), "hello");
    }

    /// Press 4 px into the padded field (inside its element, left of
    /// `input_bounds()`), drag across the text and release.
    fn drag_from_the_padding(cx: &mut VisualTestContext) {
        let b = bounds(cx, "padded");
        let y = b.center().y;
        cx.simulate_mouse_down(
            point(b.left() + px(4.), y),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.simulate_mouse_move(
            point(b.right() - px(12.), y),
            Some(MouseButton::Left),
            Modifiers::none(),
        );
        cx.simulate_mouse_up(
            point(b.right() - px(12.), y),
            MouseButton::Left,
            Modifiers::none(),
        );
    }

    /// The drag selected the text from its start up to where it ended.
    fn assert_padding_drag_copied(cx: &mut VisualTestContext) {
        let copied = clipboard(cx);
        assert!(
            copied.starts_with("hello") && TEXT.starts_with(&copied),
            "{copied:?}"
        );
    }

    #[gpui::test]
    fn a_drag_starting_in_the_inputs_padding_copies_the_selection(cx: &mut TestAppContext) {
        let cx = mount(cx);
        // Focus it first, as a person would have.
        click(cx, "padded");
        sentinel(cx);
        let b = bounds(cx, "padded");
        let inside = cx.update(|window, cx| {
            let state = window.focused_input(cx).unwrap();
            state.as_textarea().unwrap().read(cx).input_bounds()
        });
        assert!(
            b.left() + px(4.) < inside.left(),
            "the press must start outside input_bounds()"
        );
        drag_from_the_padding(cx);
        assert_padding_drag_copied(cx);
    }

    #[gpui::test]
    fn a_drag_starting_in_the_padding_of_an_unfocused_input_copies_the_selection(
        cx: &mut TestAppContext,
    ) {
        let cx = mount(cx);
        drag_from_the_padding(cx);
        assert_padding_drag_copied(cx);
    }

    #[gpui::test]
    fn double_clicking_the_already_selected_word_copies_it_again(cx: &mut TestAppContext) {
        let cx = mount(cx);
        let at = bounds(cx, "plain").origin + point(px(14.), px(16.));
        double_click(cx, at);
        assert_eq!(clipboard(cx), "hello");
        sentinel(cx);
        double_click(cx, at);
        assert_eq!(clipboard(cx), "hello");
    }

    #[gpui::test]
    fn a_blank_selection_in_an_input_leaves_the_clipboard_alone(cx: &mut TestAppContext) {
        let cx = mount(cx);
        drag_across(cx, "spaces");
        assert_eq!(clipboard(cx), "sentinel");
    }

    #[gpui::test]
    fn shift_click_in_an_empty_input_does_not_copy_the_old_conversation_selection(
        cx: &mut TestAppContext,
    ) {
        let cx = mount(cx);
        drag_across(cx, "text");
        assert_eq!(clipboard(cx), TEXT);
        sentinel(cx);
        let at = bounds(cx, "empty").center();
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::shift());
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::shift());
        assert_eq!(clipboard(cx), "sentinel");
    }

    #[gpui::test]
    fn a_drag_selection_in_an_input_copies_exactly_the_selection(cx: &mut TestAppContext) {
        let cx = mount(cx);
        let b = bounds(cx, "plain");
        let y = b.center().y;
        cx.simulate_mouse_down(
            point(b.left() + px(14.), y),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.simulate_mouse_move(
            point(b.left() + px(40.), y),
            Some(MouseButton::Left),
            Modifiers::none(),
        );
        cx.simulate_mouse_up(
            point(b.left() + px(40.), y),
            MouseButton::Left,
            Modifiers::none(),
        );
        let copied = clipboard(cx);
        assert!(
            !copied.is_empty() && copied != "sentinel" && TEXT.contains(&copied),
            "{copied:?}"
        );
        assert!(copied.len() < TEXT.len(), "{copied:?}");
    }

    #[gpui::test]
    fn a_masked_input_never_copies(cx: &mut TestAppContext) {
        let cx = mount(cx);
        drag_across(cx, "masked");
        assert_eq!(clipboard(cx), "sentinel");
    }

    #[gpui::test]
    fn a_plain_click_elsewhere_does_not_copy_an_old_selection_again(cx: &mut TestAppContext) {
        let cx = mount(cx);
        drag_across(cx, "text");
        assert_eq!(clipboard(cx), TEXT);
        cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("sentinel".into())));
        click(cx, "other");
        assert_eq!(clipboard(cx), "sentinel");
        drag_across(cx, "plain");
        cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("sentinel".into())));
        click(cx, "other");
        assert_eq!(clipboard(cx), "sentinel");
    }

    const PATCH: &str = "diff --git a/src/lib.rs b/src/lib.rs
index 3b18e51..a1c2d3e 100644
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,3 +1,3 @@
 fn main() {
-    println!(\"old line\");
+    println!(\"new line\");
 }
";

    struct DiffFixture(Entity<gpui_kit::component::diff::DiffState>);

    impl Render for DiffFixture {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .child(gpui_kit::base::TextSelectionLayer)
                .child(layer())
                .child(
                    div()
                        .debug_selector(|| "diff".into())
                        .w(px(700.))
                        .h(px(300.))
                        .child(gpui_kit::component::diff::Diff::new(&self.0)),
                )
        }
    }

    #[gpui::test]
    fn dragging_over_the_diff_viewer_copies_the_selected_code(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (_, cx) = cx.add_window_view(|window, cx| {
            let files = gpui_kit::component::diff::DiffFile::parse(PATCH).unwrap();
            let state = cx.new(|cx| gpui_kit::component::diff::DiffState::new(files, cx));
            let view = cx.new(|_| DiffFixture(state));
            gpui_kit::base::Root::new(view, window, cx)
        });
        cx.run_until_parked();
        cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("sentinel".into())));
        let b = bounds(cx, "diff");
        let y = b.top() + px(80.);
        cx.simulate_mouse_down(
            point(b.left() + px(80.), y),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.simulate_mouse_move(
            point(b.left() + px(400.), y + px(40.)),
            Some(MouseButton::Left),
            Modifiers::none(),
        );
        cx.simulate_mouse_up(
            point(b.left() + px(400.), y + px(40.)),
            MouseButton::Left,
            Modifiers::none(),
        );
        // Source only: no gutters, markers or the other side's lines.
        assert_eq!(clipboard(cx), "println!(\"old line\");");
    }

    /// The chip's bounds as drawn, if it is on screen.
    fn chip(cx: &mut VisualTestContext) -> Option<Bounds<Pixels>> {
        cx.run_until_parked();
        cx.debug_bounds("copied-chip")
    }

    fn chip_state(cx: &mut VisualTestContext) -> Option<(f32, f32)> {
        cx.run_until_parked();
        cx.update(|window, cx| shown_at(window, cx))
    }

    /// Where `drag_across` lets go of `name`.
    fn release_point(cx: &mut VisualTestContext, name: &'static str) -> Point<Pixels> {
        let b = bounds(cx, name);
        point(b.right() - px(12.), b.center().y)
    }

    fn assert_near(chip: Bounds<Pixels>, release: Point<Pixels>) {
        let dx = f32::from(chip.left() - release.x);
        let dy = f32::from(chip.center().y - release.y).abs();
        assert!(
            (0. ..=40.).contains(&dx) && dy <= 40.,
            "chip {chip:?} is not by the release point {release:?}"
        );
    }

    #[gpui::test]
    fn a_copy_shows_the_chip_by_the_release_point(cx: &mut TestAppContext) {
        let cx = mount(cx);
        drag_across(cx, "text");
        assert_eq!(clipboard(cx), TEXT);
        let release = release_point(cx, "text");
        let at = chip_state(cx).expect("the copy announces itself");
        assert!((at.0 - f32::from(release.x)).abs() < 40.);
        assert_near(chip(cx).expect("the chip is drawn"), release);
    }

    #[gpui::test]
    fn an_input_copy_shows_the_chip_too(cx: &mut TestAppContext) {
        let cx = mount(cx);
        drag_across(cx, "plain");
        assert_eq!(clipboard(cx), TEXT);
        let release = release_point(cx, "plain");
        assert_near(chip(cx).expect("the chip is drawn"), release);
    }

    #[gpui::test]
    fn the_chip_does_not_shift_the_layout(cx: &mut TestAppContext) {
        let cx = mount(cx);
        let before = [bounds(cx, "other"), bounds(cx, "plain")];
        drag_across(cx, "text");
        assert!(chip(cx).is_some(), "the chip is drawn");
        assert_eq!(before, [bounds(cx, "other"), bounds(cx, "plain")]);
    }

    #[gpui::test]
    fn nothing_copied_shows_no_chip(cx: &mut TestAppContext) {
        let cx = mount(cx);
        click(cx, "text");
        drag_across(cx, "blank");
        drag_across(cx, "spaces");
        drag_across(cx, "masked");
        drag_across(cx, "other");
        assert_eq!(clipboard(cx), "sentinel");
        assert_eq!(chip_state(cx), None);
        assert!(chip(cx).is_none());
    }

    #[gpui::test]
    fn setting_off_shows_no_chip(cx: &mut TestAppContext) {
        let cx = mount(cx);
        cx.update(|_, cx| set_for_test(false, cx));
        drag_across(cx, "text");
        drag_across(cx, "plain");
        assert_eq!(chip_state(cx), None);
        assert!(chip(cx).is_none());
    }

    #[gpui::test]
    fn the_chip_goes_away_after_its_time(cx: &mut TestAppContext) {
        let cx = mount(cx);
        drag_across(cx, "text");
        assert!(chip_state(cx).is_some());
        // Still there before the visible window ends.
        cx.executor()
            .advance_clock(gentle_core::copy_on_select::CHIP_VISIBLE / 2);
        assert!(chip_state(cx).is_some());
        assert!(chip(cx).is_some());
        cx.executor()
            .advance_clock(gentle_core::copy_on_select::CHIP_VISIBLE);
        assert_eq!(chip_state(cx), None);
        assert!(chip(cx).is_none());
    }

    #[gpui::test]
    fn with_reduced_motion_the_chip_hides_after_the_visible_window(cx: &mut TestAppContext) {
        let cx = mount(cx);
        cx.update(|_, cx| cx.set_reduce_motion(true));
        drag_across(cx, "text");
        assert!(chip(cx).is_some());
        cx.executor()
            .advance_clock(gentle_core::copy_on_select::CHIP_VISIBLE + Duration::from_millis(1));
        assert_eq!(chip_state(cx), None);
        assert!(chip(cx).is_none());
    }

    #[gpui::test]
    fn a_second_copy_restarts_the_chip_at_the_new_point(cx: &mut TestAppContext) {
        let cx = mount(cx);
        drag_across(cx, "text");
        let first = chip_state(cx).expect("shown");
        cx.executor()
            .advance_clock(gentle_core::copy_on_select::CHIP_VISIBLE * 3 / 4);
        sentinel(cx);
        drag_across(cx, "plain");
        let second = chip_state(cx).expect("still shown");
        assert_ne!(first, second);
        // The first copy's timer must not hide the restarted chip.
        cx.executor()
            .advance_clock(gentle_core::copy_on_select::CHIP_VISIBLE / 2);
        assert_eq!(chip_state(cx), Some(second));
        // The restarted one lives its own full time.
        cx.executor()
            .advance_clock(gentle_core::copy_on_select::CHIP_VISIBLE);
        assert_eq!(chip_state(cx), None);
    }

    #[gpui::test]
    fn announcing_shows_the_chip_for_a_copy_made_elsewhere(cx: &mut TestAppContext) {
        let cx = mount(cx);
        cx.update(|window, cx| announce(point(px(120.), px(90.)), window, cx));
        assert_eq!(chip_state(cx), Some((120., 90.)));
        assert!(chip(cx).is_some());
        cx.update(|_, cx| set_for_test(false, cx));
        cx.update(|window, cx| announce(point(px(10.), px(10.)), window, cx));
        assert_eq!(chip_state(cx), Some((120., 90.)));
    }
}
