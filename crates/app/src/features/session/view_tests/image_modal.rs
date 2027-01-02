use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use gentle_core::transcript::{Item, ToolStatus, UserImage};
use gpui_kit::{Entity, Modifiers, TestAppContext, VisualTestContext, point, px, size};
use serde_json::Value;

use super::super::attachments::{Attachment, Loaded};
use super::super::{Abort, CONTEXT, SessionView};
use super::{bounds, click, drawn, press_escape, rooted_tab, type_in_composer};

const MODAL: &str = "image-modal";

fn png(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(width, height, image::Rgba([200, 80, 120, 255]))
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

fn sent(bytes: &[u8]) -> UserImage {
    UserImage::new("image/png", STANDARD.encode(bytes).into())
}

fn show(view: &Entity<SessionView>, cx: &mut VisualTestContext, item: Item) {
    view.update(cx, |view, cx| {
        view.transcript.items.push(item);
        view.transcript.touch_all();
        view.sync_view(cx);
        cx.notify();
    });
    cx.run_until_parked();
}

fn prompt(image: UserImage) -> Item {
    Item::User {
        text: "look".into(),
        images: vec![image],
    }
}

fn screenshot(image: UserImage) -> Item {
    Item::Tool {
        call_id: "t1".into(),
        name: "browser".into(),
        args: Value::Null,
        status: ToolStatus::Done,
        output: String::new(),
        images: vec![image],
        details: Value::Null,
        duration_ms: None,
    }
}

fn attach(view: &Entity<SessionView>, cx: &mut VisualTestContext, bytes: Vec<u8>) {
    let image = Attachment::from_bytes("a.png", bytes).unwrap();
    view.update_in(cx, |view, window, cx| {
        view.attach(vec![Ok(Loaded::Image(image))], window, cx);
    });
    cx.run_until_parked();
}

fn waiting(view: &Entity<SessionView>, cx: &mut VisualTestContext) -> usize {
    view.read_with(cx, |view, _| view.attachments.len())
}

#[gpui::test]
fn a_sent_image_opens_larger_and_follows_the_window(cx: &mut TestAppContext) {
    let (view, cx) = rooted_tab(cx);
    cx.simulate_resize(size(px(1400.), px(1000.)));
    show(&view, cx, prompt(sent(&png(40, 20))));
    let tile = bounds(cx, "user-image-0-0").size;
    assert_eq!(tile, size(px(160.), px(120.)), "the tile keeps its size");
    assert!(!drawn(cx, MODAL));

    click(cx, "user-image-0-0");
    assert_eq!(bounds(cx, MODAL).size, size(px(960.), px(480.)));

    for (width, height) in [(500., 700.), (1400., 300.), (260., 300.)] {
        cx.simulate_resize(size(px(width), px(height)));
        let image = bounds(cx, MODAL);
        let dialog = bounds(cx, "dialog-0");
        let ratio = image.size.width / image.size.height;
        assert!((ratio - 2.).abs() < 0.02, "{width}x{height}: {image:?}");
        assert!(
            image.left() >= dialog.left()
                && image.right() <= dialog.right()
                && image.top() >= dialog.top()
                && image.bottom() <= dialog.bottom() - px(16.),
            "{width}x{height}: {image:?} is cut by {dialog:?}"
        );
        assert!(
            dialog.left() >= px(0.)
                && dialog.top() >= px(0.)
                && dialog.right() <= px(width)
                && dialog.bottom() <= px(height),
            "{width}x{height}: {dialog:?} leaves the window"
        );
    }
}

#[gpui::test]
fn a_tool_image_opens_larger_and_its_card_stays_open(cx: &mut TestAppContext) {
    let (view, cx) = rooted_tab(cx);
    show(&view, cx, screenshot(sent(&png(40, 20))));
    click(cx, "tool-image-0-0");
    assert!(drawn(cx, MODAL));
    assert!(drawn(cx, "tool-image-0-0"), "the card did not fold");
}

#[gpui::test]
fn a_composer_image_opens_larger_and_its_cross_only_removes_it(cx: &mut TestAppContext) {
    let (view, cx) = rooted_tab(cx);
    attach(&view, cx, png(40, 20));
    click(cx, "composer-image-0");
    assert!(drawn(cx, MODAL));
    assert_eq!(waiting(&view, cx), 1);
    press_escape(cx);
    assert!(!drawn(cx, MODAL));

    click(cx, "attachment-remove-0");
    assert_eq!(waiting(&view, cx), 0);
    assert!(!drawn(cx, MODAL), "the × never opens the image");
}

#[gpui::test]
fn escape_closes_the_image_without_arming_the_stop(cx: &mut TestAppContext) {
    let (view, cx) = rooted_tab(cx);
    cx.update(|_, cx| {
        cx.bind_keys([gpui_kit::KeyBinding::new("escape", Abort, Some(CONTEXT))]);
    });
    type_in_composer(&view, cx, "draft");
    show(&view, cx, prompt(sent(&png(40, 20))));
    view.update(cx, |view, cx| {
        view.transcript.running = true;
        view.sync_view(cx);
    });
    click(cx, "user-image-0-0");
    assert!(drawn(cx, MODAL));

    press_escape(cx);
    assert!(!drawn(cx, MODAL));
    assert!(
        !drawn(cx, "escape-stop-hint"),
        "closing never arms the stop"
    );
    view.read_with(cx, |view, _| {
        assert!(view.live.escape_stop.armed().is_none());
        assert_eq!(view.live.stopping, None);
    });

    press_escape(cx);
    assert!(
        drawn(cx, "escape-stop-hint"),
        "with the image closed, Esc is the session's again"
    );
}

#[gpui::test]
fn a_click_outside_or_on_close_only_closes_the_image(cx: &mut TestAppContext) {
    let (view, cx) = rooted_tab(cx);
    cx.simulate_resize(size(px(1400.), px(1000.)));
    attach(&view, cx, png(10, 400));
    let cross = bounds(cx, "attachment-remove-0").center();

    click(cx, "composer-image-0");
    let dialog = bounds(cx, "dialog-0");
    assert!(!dialog.contains(&cross), "the × is behind the backdrop");
    cx.simulate_click(cross, Modifiers::none());
    assert!(!drawn(cx, MODAL));
    assert_eq!(waiting(&view, cx), 1, "nothing behind took the click");

    click(cx, "composer-image-0");
    let dialog = bounds(cx, "dialog-0");
    let close = point(dialog.right() - px(20.), dialog.top() + px(20.));
    cx.simulate_click(close, Modifiers::none());
    assert!(!drawn(cx, MODAL), "the close button closes it");
}

#[gpui::test]
fn an_image_that_cannot_be_decoded_does_not_open(cx: &mut TestAppContext) {
    let (view, cx) = rooted_tab(cx);
    show(
        &view,
        cx,
        prompt(UserImage::new("image/png", "not base64!".into())),
    );
    click(cx, "user-image-0-0");
    assert!(!drawn(cx, MODAL));
}
