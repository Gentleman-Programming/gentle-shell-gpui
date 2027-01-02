use super::*;

const COMPACT: &str = "context-compact";

impl Home {
    pub(super) fn context(&mut self, n: usize) {
        let agent = self.agents[n].clone();
        act(&self.workspace, &mut self.cx, |_, _, cx| {
            agent.update(cx, SessionView::known_context)
        });
    }
}

#[gpui::test]
fn context_indicator_follows_general_settings(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.context(ONE);
    assert!(home.shows("command-center-meter-0"));
    for visible in [false, true] {
        act(&home.workspace, &mut home.cx, |ws, window, cx| {
            ws.open_settings(window, cx);
        });
        assert!(!home.shows("settings-nav-general-command-center"));
        if visible {
            home.types("command center");
            home.keys("tab space");
        } else {
            home.click("settings-nav-general-shell");
            home.click("settings-command-center-context");
        }
        home.keys("escape");
        assert!(home.shows("command-center-card-0"));
        assert_eq!(home.shows("command-center-meter-0"), visible);
    }
    assert_eq!(home.started.get(), 0);
}

#[gpui::test]
fn context_fits_beside_the_status_at_each_scale(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.context(ONE);
    home.target("command-center-target-0");
    for (width, scale) in [(1500., 1.), (640., 1.5), (640., 1.), (1500., 0.8)] {
        home.cx.simulate_resize(size(px(width), px(1200.)));
        home.cx
            .update(|_, cx| gpui_kit::component::Theme::global_mut(cx).font_size = px(16. * scale));
        for _ in 0..3 {
            home.redraw();
        }
        assert!(!home.shows("command-center-meter-1"));
        assert!(!home.shows(COMPACT));
        let ring = home.bounds("command-center-meter-0");
        let card = home.bounds("command-center-card-0");
        assert!(ring.size.width <= px(25. * scale + 1.));
        assert!(ring.center().y > card.center().y);
        assert!(ring.left() >= card.left() && ring.right() <= card.right());
        assert!(ring.top() >= card.top() && ring.bottom() <= card.bottom());
    }
}

#[gpui::test]
fn context_only_compacts_the_ring_owner_once(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.context(TWO);
    home.quiet_about("76%");
    home.target("command-center-target-0");
    assert!(!home.shows(COMPACT));
    home.click("command-center-meter-1");
    assert!(home.shows("context-ring-usage-76%"));
    assert!(home.shows("context-ring-used-tokens-152k"));
    assert!(home.shows("context-ring-context-window-200k"));
    home.click(COMPACT);
    assert!(!home.shows(COMPACT));
    home.click("command-center-meter-1");
    assert!(!home.shows(COMPACT));
    assert_eq!(home.sent(TWO, 1), [json!({"type": "compact"})]);
    for n in [ONE, THREE] {
        assert!(home.sent(n, 0).is_empty());
    }
    home.feed(
        TWO,
        [event(json!({
            "type": "compaction_end", "result": {"estimatedTokensAfter": 40000}
        }))],
    );
    home.click("command-center-meter-1");
    assert!(home.shows("context-ring-usage-~20%"));
    assert!(home.shows("context-ring-used-tokens-~40k"));
    home.keys("escape");
    home.types("same recipient");
    home.keys("enter");
    assert_eq!(home.sent(ONE, 1), [json!("same recipient")]);
    assert_eq!(home.started.get(), 0);
}

#[gpui::test]
fn context_press_cannot_follow_a_conversation_change(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.attached(ONE, "one", "One", false);
    home.context(ONE);
    home.click("command-center-meter-0");
    let position = home.bounds(COMPACT).center();
    let button = gpui_kit::MouseButton::Left;
    home.cx.simulate_event(gpui_kit::MouseDownEvent {
        position,
        button,
        modifiers: Modifiers::none(),
        click_count: 1,
        first_mouse: false,
    });
    home.attached(ONE, "other", "Other", false);
    home.context(ONE);
    assert!(!home.shows(COMPACT));
    home.cx.simulate_event(gpui_kit::MouseUpEvent {
        position,
        button,
        modifiers: Modifiers::none(),
        click_count: 1,
    });
    assert!(home.sent(ONE, 0).is_empty());
}

#[gpui::test]
fn context_details_and_auto_compaction_belong_to_the_ring_owner(cx: &mut TestAppContext) {
    let mut home = Home::new(cx);
    home.cx.simulate_resize(size(px(721.), px(1191.)));
    home.context(ONE);
    home.context(TWO);
    home.click("command-center-meter-0");
    home.click("context-session-details-toggle");
    assert!(home.shows("context-session-details"));
    home.click("context-session-details-toggle");
    assert!(!home.shows("context-session-details"));
    home.click("context-session-details-toggle");
    assert!(home.shows("context-session-details"));
    home.click(COMPACT);
    assert!(!home.shows(COMPACT));
    home.click("command-center-meter-1");
    assert!(!home.shows("context-session-details"));
    home.click("context-auto-compaction");
    assert_eq!(
        home.sent(TWO, 1),
        [json!({"type": "set_auto_compaction", "enabled": true})]
    );
    assert_eq!(home.sent(ONE, 1), [json!({"type": "compact"})]);
    assert_eq!(home.started.get(), 0);
}
