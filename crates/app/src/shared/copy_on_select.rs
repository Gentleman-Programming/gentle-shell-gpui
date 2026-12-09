//! Whether selecting text copies it to the clipboard as soon as the mouse
//! button goes up (app-wide), saved in the app's `settings.json`
//! ([`SETTINGS_KEY`]). On by default.

use gentle_core::copy_on_select::{Press, should_copy};
#[cfg(test)]
use gpui_kit::Entity;
use gpui_kit::base::TextSelection;
use gpui_kit::base::input::Copy;
use gpui_kit::component::WindowExt as _;
use gpui_kit::{
    AnyView, App, ClipboardItem, Context, Global, IntoElement, MouseButton, MouseDownEvent,
    MouseUpEvent, ParentElement as _, Pixels, Point, Render, Styled as _, Window, canvas, div,
};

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

/// Where and how the left button last went down: the press a release ends.
#[derive(Default)]
struct Pressed(Option<((f32, f32), bool)>);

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
///   its own Copy action runs, but only when the press began inside that
///   input's bounds (a drag that starts on a scrollbar, a divider or empty
///   space never re-copies the input's old selection); a masked input refuses
///   it, as it does for ⌘C;
/// - terminals copy their own selection and are neither of those.
pub fn layer() -> impl IntoElement {
    canvas(
        |_, _, _| (),
        |_, _, window, _| {
            window.on_mouse_event(|event: &MouseDownEvent, phase, window, cx| {
                if !phase.capture() || event.button != MouseButton::Left {
                    return;
                }
                let selectable = TextSelection::is_selectable_at(event.position, window, cx);
                cx.default_global::<Pressed>().0 = Some((position(event.position), selectable));
            });
            window.on_mouse_event(|event: &MouseUpEvent, phase, window, cx| {
                if !phase.capture() || event.button != MouseButton::Left {
                    return;
                }
                let Some((start, selectable)) = cx.default_global::<Pressed>().0.take() else {
                    return;
                };
                let press = Press {
                    down: start,
                    up: position(event.position),
                    click_count: event.click_count,
                    shift: event.modifiers.shift,
                };
                if !enabled(cx) || !press.is_selection_gesture() {
                    return;
                }
                window.defer(cx, move |window, cx| {
                    if selectable {
                        let text = TextSelection::selected_text(window, cx);
                        let text = text.trim();
                        if should_copy(true, &press, text) {
                            cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
                        }
                    } else {
                        copy_focused_input(&press, window, cx);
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

/// Run Copy on the focused input, leaving the clipboard as it was when what
/// it copied is blank. An input's Copy is silent, and does nothing for a
/// masked input or an empty selection.
fn copy_focused_input(press: &Press, window: &mut Window, cx: &mut App) {
    let in_input = window
        .context_stack()
        .last()
        .is_some_and(|context| context.contains("Input"));
    if !in_input {
        return;
    }
    let Some(focus) = window.focused(cx) else {
        return;
    };
    if !pressed_in_focused_input(press, window, cx) {
        return;
    }
    let before = cx.read_from_clipboard();
    focus.dispatch_action(&Copy, window, cx);
    let copied = cx.read_from_clipboard();
    if copied == before {
        return;
    }
    let text = copied.as_ref().and_then(|item| item.text());
    if !should_copy(true, press, text.as_deref().unwrap_or_default()) {
        match before {
            Some(item) => cx.write_to_clipboard(item),
            None => cx.write_to_clipboard(ClipboardItem::new_string(String::new())),
        }
    }
}

/// Whether the press began inside the focused input's visible bounds. The
/// bounds come from the input's own state (painted every frame), through the
/// window's focused-input registry. An input with no bounds (one-time-code
/// fields) never copies.
fn pressed_in_focused_input(press: &Press, window: &mut Window, cx: &mut App) -> bool {
    let Some(state) = window.focused_input(cx) else {
        return false;
    };
    let bounds = if let Some(input) = state.as_input() {
        input.read(cx).input_bounds()
    } else if let Some(textarea) = state.as_textarea() {
        textarea.read(cx).input_bounds()
    } else if let Some(editor) = state.as_editor() {
        editor.read(cx).input_bounds()
    } else {
        return false;
    };
    bounds.contains(&Point::new(press.down.0.into(), press.down.1.into()))
}

/// Set the choice for a test, without touching the saved settings.
#[cfg(test)]
fn set_for_test(on: bool, cx: &mut App) {
    cx.set_global(CopyOnSelect(on));
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::component::input::{Input, InputState};
    use gpui_kit::{AppContext as _, Bounds, InteractiveElement as _};
    use gpui_kit::{
        ClipboardItem, Context, IntoElement, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent,
        TestAppContext, VisualTestContext, point, px,
    };

    const TEXT: &str = "hello selectable world";

    struct Fixture {
        masked: Entity<InputState>,
        spaces: Entity<InputState>,
        plain: Entity<InputState>,
    }

    impl Render for Fixture {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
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

    #[gpui::test]
    fn a_blank_selection_in_an_input_leaves_the_clipboard_alone(cx: &mut TestAppContext) {
        let cx = mount(cx);
        drag_across(cx, "spaces");
        assert_eq!(clipboard(cx), "sentinel");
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
}
