use super::{Preview, Rope, render, snapshot, v_flex};
use gpui_kit::component::text::TextView;
use gpui_kit::{
    AppContext as _, Bounds, Context, Global, InteractiveElement as _, IntoElement, Modifiers,
    MouseButton, ParentElement as _, Pixels, Render, Styled as _, TestAppContext,
    VisualTestContext, Window, div, point, px,
};

#[derive(Default)]
pub(super) struct BlockedImages(pub Vec<String>);
impl Global for BlockedImages {}

struct Reader(Preview);

impl Render for Reader {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .child(div().h(px(450.)).child(render(&self.0, cx)))
            .child(
                div().debug_selector(|| "ordinary".into()).child(
                    TextView::markdown("ordinary", LINK)
                        .selectable(true)
                        .scrollable(false)
                        .stream_fade(false),
                ),
            )
    }
}

fn preview(cells: serde_json::Value) -> Preview {
    let json = serde_json::json!({"nbformat": 4, "cells": cells}).to_string();
    snapshot(&Rope::from(json.as_str()))
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

const LINK: &str = "[example](https://example.com)";

#[gpui::test]
fn notebook_links_do_not_open_while_ordinary_markdown_links_do(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (_, cx) = cx.add_window_view(|window, cx| {
        let cells = preview(serde_json::json!([
            {"cell_type": "markdown", "source": LINK}
        ]));
        let reader = cx.new(|_| Reader(cells));
        gpui_kit::base::Root::new(reader, window, cx)
    });
    draw(cx);
    let target = |bounds: Bounds<Pixels>| bounds.origin + point(px(10.), px(10.));
    let source = cx.debug_bounds("notebook-source-0").unwrap();
    let link = target(source);
    cx.simulate_click(link, Modifiers::none());
    for button in [MouseButton::Middle, MouseButton::Right] {
        cx.simulate_mouse_down(link, button, Modifiers::none());
        cx.simulate_mouse_up(link, button, Modifiers::none());
    }
    cx.simulate_keystrokes("enter space");
    assert_eq!(cx.opened_url(), None);
    let start = point(source.left() + px(1.), link.y);
    let end = point(source.right() - px(1.), link.y);
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
    draw(cx);
    cx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::none());
    draw(cx);
    cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
    draw(cx);
    let selected = cx.update(gpui_kit::base::TextSelection::selected_text);
    assert_eq!(selected.trim(), "example");
    let ordinary = target(cx.debug_bounds("ordinary").unwrap());
    cx.simulate_click(ordinary, Modifiers::none());
    assert_eq!(cx.opened_url().as_deref(), Some("https://example.com"));
}

#[gpui::test]
fn footnote_and_backlink_scroll_the_notebook_without_opening_urls(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let text = format!("[^n] Start.\n\n{}[^n]: Note.", "Paragraph.\n\n".repeat(35));
    let (_, cx) = cx.add_window_view(|_, _| {
        Reader(preview(serde_json::json!([
            {"cell_type": "markdown", "source": text}
        ])))
    });
    draw(cx);
    let source = |cx: &mut VisualTestContext| cx.debug_bounds("notebook-source-0").unwrap();
    let before = source(cx);
    let bottom = cx.debug_bounds("ordinary").unwrap().top();
    assert!(before.bottom() > bottom);
    cx.simulate_click(before.origin + point(px(3.), px(6.)), Modifiers::none());
    for _ in 0..3 {
        draw(cx);
    }
    let after = source(cx);
    assert!(after.top() < px(0.), "reference still visible: {after:?}");
    assert!(
        after.bottom() <= bottom + px(30.),
        "note not visible: {after:?}"
    );
    assert_eq!(cx.opened_url(), None);

    // The return arrow follows the note; glyph widths vary between platforms.
    for x in (20..120).step_by(4) {
        cx.simulate_click(
            point(after.left() + px(x as f32), bottom - px(10.)),
            Modifiers::none(),
        );
        draw(cx);
        if source(cx).top() >= px(0.) {
            break;
        }
    }
    assert!(
        source(cx).top() >= px(0.),
        "backlink did not reveal the reference"
    );
    assert_eq!(cx.opened_url(), None);
}

#[gpui::test]
fn only_markdown_routes_images_to_the_failed_source_and_edits_replace_it(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_global(BlockedImages::default());
    });
    let cells = serde_json::json!([
        {"cell_type": "markdown", "source": "![local](plot.png)\n\ninline ![remote](https://example.invalid/plot.png) text\n\n![ref][path]\n\n[path]: /absolute.png"},
        {"cell_type": "markdown", "source": "[![linked](file:///linked.png)](https://example.com)\n\n<img src=\"html.png\" alt=\"html\">"},
        {"cell_type": "raw", "source": "![literal](raw.png)"},
        {"cell_type": "code", "source": "![literal](code.png)", "outputs": [
            {"output_type": "stream", "name": "stdout", "text": "![literal](output.png)"}
        ]}
    ]);
    let (reader, cx) = cx.add_window_view(|_, _| Reader(preview(cells)));
    draw(cx);
    let blocked = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            let mut urls = std::mem::take(&mut cx.global_mut::<BlockedImages>().0);
            urls.sort();
            urls.dedup();
            urls
        })
    };
    assert_eq!(
        blocked(cx),
        [
            "/absolute.png",
            "file:///linked.png",
            "html.png",
            "https://example.invalid/plot.png",
            "plot.png"
        ]
    );
    let edited = preview(serde_json::json!([
        {"cell_type": "markdown", "source": "![embedded](data:image/png;base64,iVBORw0KGgo=)"}
    ]));
    cx.update(|_, cx| {
        reader.update(cx, |reader, cx| {
            reader.0 = edited;
            cx.notify();
        })
    });
    draw(cx);
    assert_eq!(blocked(cx), ["data:image/png;base64,iVBORw0KGgo="]);
}
