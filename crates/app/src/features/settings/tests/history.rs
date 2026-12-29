//! Configuration › History draws its one row, the capture switch, as the
//! Gentle Shell TUI's Customize › History does.

use gpui_kit::{TestAppContext, VisualTestContext, px, size};

use super::super::navigation::SettingsPage;
use crate::features::workspace::{isolate_test_homes, settings_capture_window};

fn draw(cx: &mut VisualTestContext) {
    // The first frame measures the page; the second draws for it.
    for _ in 0..2 {
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
    }
}

#[gpui::test]
fn the_history_page_draws_its_capture_switch(cx: &mut TestAppContext) {
    if isolate_test_homes(
        "features::settings::history::history_tests::the_history_page_draws_its_capture_switch",
    ) {
        return;
    }
    let (settings, mut cx) = settings_capture_window(cx);
    cx.simulate_resize(size(px(1280.), px(900.)));
    cx.update(|_, cx| {
        settings.update(cx, |this, cx| {
            this.page = SettingsPage::History;
            this.page_opened(SettingsPage::History, cx);
            cx.notify();
        })
    });
    draw(&mut cx);
    assert!(
        cx.debug_bounds("history-capture-row").is_some(),
        "the History page shows its capture switch once the preference is read"
    );
}
