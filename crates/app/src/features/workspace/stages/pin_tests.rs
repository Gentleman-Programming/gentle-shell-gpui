//! Pages the user pinned: the header's Pin, the Pages list, `settings.json`
//! and what agents see of them.

use gentle_core::browser::Profile;
use gpui_kit::{Entity, Modifiers, TestAppContext, VisualTestContext};
use serde_json::{Value, json};

use super::super::Workspace;
use super::super::command_center::tests::{act, nodes};
use super::super::view::tests::{isolated, workspace_window};
use crate::shared::themes;

const MAIL: &str = "https://mail.example.com/inbox";
const DOCS: &str = "https://docs.example.com/";

fn settings() -> Value {
    let text = std::fs::read_to_string(themes::store_path().unwrap()).unwrap_or("{}".into());
    serde_json::from_str(&text).unwrap()
}

fn write_settings(settings: Value) {
    let path = themes::store_path().unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, settings.to_string()).unwrap();
}

/// The saved pins' addresses.
fn saved() -> Vec<String> {
    let settings = settings();
    let pins = settings["pinnedPages"].as_array().cloned();
    pins.unwrap_or_default()
        .iter()
        .map(|pin| pin["url"].as_str().unwrap().to_string())
        .collect()
}

fn drawn(cx: &mut VisualTestContext, selector: &str) -> bool {
    cx.run_until_parked();
    // GPUI's test inspector accepts static selector names.
    cx.debug_bounds(Box::leak(selector.to_string().into_boxed_str()))
        .is_some()
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    assert!(drawn(cx, selector), "missing {selector}");
    let selector: &'static str = Box::leak(selector.to_string().into_boxed_str());
    let at = cx.debug_bounds(selector).unwrap().center();
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
}

fn open(ws: &Entity<Workspace>, cx: &mut VisualTestContext, url: &str) {
    act(ws, cx, |ws, window, cx| {
        ws.open_web(url.into(), None, true, window, cx)
    });
}

/// The pages with a card: address, and whether it shows.
fn cards(ws: &Entity<Workspace>, cx: &VisualTestContext) -> Vec<(String, bool)> {
    ws.read_with(cx, |ws, cx| {
        ws.stages
            .iter()
            .map(|stage| (stage.panel.read(cx).url().to_string(), stage.shown))
            .collect()
    })
}

/// The Pages list, opened: the name of each row, in order.
fn listed(cx: &mut VisualTestContext) -> Vec<String> {
    let mut rows: Vec<_> = nodes("instance-open", cx)
        .iter()
        .map(|node| {
            (
                node["bounds"]["origin"]["y"].as_f64().unwrap_or_default(),
                node["aria"]["label"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));
    rows.into_iter().map(|(_, name)| name).collect()
}

fn agent(ws: &Entity<Workspace>, cx: &mut VisualTestContext, op: Value) -> Option<Value> {
    let (reply, answer) = std::sync::mpsc::channel();
    act(ws, cx, |ws, window, cx| {
        ws.browser_request(op, reply, window, cx)
    });
    answer.try_recv().ok()
}

fn tabs(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<Value> {
    let answer = agent(ws, cx, json!({"op": "tabs"})).unwrap();
    answer["ok"]["tabs"].as_array().unwrap().clone()
}

/// A pin outlives its card and the app: the list shows it, loading nothing,
/// and a click opens it at its address in its profile. The settings around
/// it stay, whoever writes them.
#[gpui::test]
fn a_pinned_page_stays_in_the_list_after_a_restart(cx: &mut TestAppContext) {
    if isolated(
        "features::workspace::stages::pin_tests::a_pinned_page_stays_in_the_list_after_a_restart",
    ) {
        return;
    }
    write_settings(json!({"browserProfiles": ["Work"], "unknown": 1}));
    let (ws, mut window) = workspace_window(cx);
    open(&ws, &mut window, DOCS);
    open(&ws, &mut window, MAIL);
    act(&ws, &mut window, |ws, _, cx| {
        ws.stages[1].panel.update(cx, |panel, cx| {
            panel.set_profile(Profile::Named("Work".into()), cx)
        });
        ws.stages[0].set_shown(false, cx);
    });
    click(&mut window, "Pin page");
    let pin = settings()["pinnedPages"][0].clone();
    assert_eq!(
        pin,
        json!({"id": pin["id"], "title": "mail.example.com", "url": MAIL, "profile": "Work"})
    );
    let id = pin["id"].as_str().unwrap().to_string();
    assert!(!id.is_empty());

    click(&mut window, "pages-tray");
    assert_eq!(
        listed(&mut window),
        ["mail.example.com", "docs.example.com"],
        "pins first"
    );
    window.simulate_keystrokes("escape");
    click(&mut window, "Close");
    assert_eq!(cards(&ws, &window), [(DOCS.to_string(), false)]);
    assert_eq!(saved(), [MAIL], "closing keeps the pin");
    // An older build saves a setting of its own.
    themes::write_key(&themes::store_path().unwrap(), "browserProfiles", json!([])).unwrap();

    let (ws, mut window) = workspace_window(cx);
    assert!(cards(&ws, &window).is_empty(), "nothing loads at start");
    assert!(!drawn(&mut window, "pages-count"));
    click(&mut window, "pages-tray");
    assert_eq!(listed(&mut window), ["mail.example.com"]);
    assert!(cards(&ws, &window).is_empty(), "nor when the list opens");
    click(&mut window, &format!("page-row-{id}"));
    assert_eq!(cards(&ws, &window), [(MAIL.to_string(), true)]);
    ws.read_with(&window, |ws, cx| {
        let profile = ws.stages[0].panel.read(cx).profile(cx);
        assert_eq!(profile, Profile::Named("Work".into()));
    });
    // Hidden, the same row shows that card again.
    act(&ws, &mut window, |ws, window, cx| {
        ws.hide_all_stages(window, cx)
    });
    click(&mut window, "pages-tray");
    window.simulate_keystrokes("down enter");
    assert_eq!(cards(&ws, &window), [(MAIL.to_string(), true)]);

    click(&mut window, "pages-tray");
    click(&mut window, &format!("page-unpin-{id}"));
    assert!(saved().is_empty());
    assert_eq!(cards(&ws, &window).len(), 1, "unpinning keeps the card");
    let settings = settings();
    assert_eq!(
        (&settings["browserProfiles"], &settings["unknown"]),
        (&json!([]), &json!(1))
    );
}

/// The header's button is a toggle a screen reader can tell, and pinning an
/// address twice, from any card, keeps one pin.
#[gpui::test]
fn the_header_pins_an_address_once_and_unpins_it(cx: &mut TestAppContext) {
    if isolated(
        "features::workspace::stages::pin_tests::the_header_pins_an_address_once_and_unpins_it",
    ) {
        return;
    }
    let (ws, mut cx) = workspace_window(cx);
    let button = |cx: &mut VisualTestContext| {
        let found = nodes("browser-pin", cx);
        assert_eq!(found.len(), 1, "one button");
        let aria = &found[0]["aria"];
        ["role", "label", "toggled"].map(|key| aria[key].as_str().unwrap_or("").to_string())
    };
    open(&ws, &mut cx, MAIL);
    assert_eq!(button(&mut cx), ["Button", "Pin page", "False"]);
    click(&mut cx, "Pin page");
    assert_eq!(button(&mut cx), ["Button", "Unpin page", "True"]);
    assert_eq!(saved(), [MAIL]);

    // A second card on that address, which an agent gave back.
    agent(
        &ws,
        &mut cx,
        json!({"op": "open", "url": MAIL, "name": "own", "profile": "shared"}),
    );
    agent(&ws, &mut cx, json!({"op": "release", "tab": "own"}));
    act(&ws, &mut cx, |ws, window, cx| {
        ws.set_stage_shown(1, false, window, cx)
    });
    click(&mut cx, "Pin page");
    assert_eq!(saved(), [MAIL], "pinned once");

    click(&mut cx, "Unpin page");
    assert_eq!(button(&mut cx), ["Button", "Pin page", "False"]);
    assert!(saved().is_empty());
}

/// A Private page keeps nothing, a driven one is the agent's and the design
/// canvas ends with its server: none offers a pin.
#[gpui::test]
fn private_driven_and_design_pages_offer_no_pin(cx: &mut TestAppContext) {
    let (ws, mut cx) = workspace_window(cx);
    open(&ws, &mut cx, MAIL);
    let panel = ws.read_with(&cx, |ws, _| ws.stages[0].panel.clone());
    assert!(drawn(&mut cx, "Pin page"));
    let profile = |profile, cx: &mut VisualTestContext| {
        panel.update(cx, |panel, cx| panel.set_profile(profile, cx))
    };
    profile(Profile::Private, &mut cx);
    assert!(!drawn(&mut cx, "Pin page"));
    profile(Profile::Shared, &mut cx);
    assert!(drawn(&mut cx, "Pin page"));
    panel.update(&mut cx, |panel, cx| panel.set_driven(true, cx));
    assert!(!drawn(&mut cx, "Pin page"));
    panel.update(&mut cx, |panel, cx| panel.set_driven(false, cx));
    assert!(drawn(&mut cx, "Pin page"));
    panel.update(&mut cx, |panel, cx| {
        panel.navigate(DOCS.into(), Some("Design canvas".into()), cx)
    });
    assert!(!drawn(&mut cx, "Pin page"));
}

/// Data nobody can open is skipped: the good pins stay, and so does the rest
/// of the file once another page is pinned.
#[gpui::test]
fn broken_pins_are_skipped(cx: &mut TestAppContext) {
    if isolated("features::workspace::stages::pin_tests::broken_pins_are_skipped") {
        return;
    }
    let pin = |id: &str, url: &str| json!({"id": id, "title": id, "url": url, "profile": "shared"});
    for (pins, names) in [
        (json!("nonsense"), vec![]),
        (Value::Null, vec![]),
        (
            json!([
                7,
                {"id": "no address"},
                pin("file", "file:///etc/hosts"),
                pin("script", "javascript:alert(1)"),
                pin("port", "http://localhost:${PORT}/"),
                pin("mail", MAIL),
            ]),
            vec!["mail"],
        ),
    ] {
        write_settings(json!({"browserProfiles": ["Work"], "pinnedPages": pins}));
        let (ws, mut window) = workspace_window(cx);
        click(&mut window, "pages-tray");
        assert_eq!(listed(&mut window), names);
        window.simulate_keystrokes("escape");
        open(&ws, &mut window, DOCS);
        click(&mut window, "Pin page");
        assert_eq!(saved().len(), names.len() + 1);
        assert_eq!(settings()["browserProfiles"], json!(["Work"]));
    }
}

/// Agents neither list, drive nor reuse a page the user pinned: asking for
/// its address, they get a card of their own.
#[gpui::test]
fn agents_leave_a_pinned_page_alone(cx: &mut TestAppContext) {
    let (ws, mut cx) = workspace_window(cx);
    open(&ws, &mut cx, MAIL);
    open(&ws, &mut cx, DOCS);
    assert_eq!(tabs(&ws, &mut cx).len(), 2);
    act(&ws, &mut cx, |ws, window, cx| {
        ws.set_stage_shown(2, false, window, cx)
    });
    click(&mut cx, "Pin page");
    let listed = tabs(&ws, &mut cx);
    assert_eq!(listed.len(), 1);
    assert_eq!(
        (&listed[0]["tab"], &listed[0]["url"]),
        (&json!("2"), &json!(DOCS)),
        "the other page keeps its number"
    );
    let answer = agent(&ws, &mut cx, json!({"op": "close", "tab": "1"})).unwrap();
    assert_eq!(answer["error"]["kind"], "not_found");

    agent(&ws, &mut cx, json!({"op": "open", "url": MAIL}));
    act(&ws, &mut cx, |ws, window, cx| {
        ws.open_agent_page(MAIL.into(), None, false, window, cx)
    });
    ws.read_with(&cx, |ws, cx| {
        assert_eq!(ws.stages.len(), 3, "one of its own, reused after that");
        assert!(!ws.stages[0].panel.read(cx).is_driven());
        assert!(ws.stages[2].panel.read(cx).is_driven());
    });
    // The user's own opens still land on the pinned card.
    open(&ws, &mut cx, MAIL);
    assert_eq!(cards(&ws, &cx).len(), 3);

    // A name the user pinned with its page goes to the agent's next one.
    let named = json!({"op": "open", "url": "https://example.com/", "name": "dev"});
    agent(&ws, &mut cx, named.clone());
    let dev = |cx: &VisualTestContext| ws.read_with(cx, |ws, cx| ws.find_stage("dev", cx));
    let (id, theirs) = dev(&cx).unwrap();
    agent(&ws, &mut cx, json!({"op": "release", "tab": "dev"}));
    act(&ws, &mut cx, |ws, window, cx| {
        ws.hide_all_stages(window, cx);
        ws.set_stage_shown(id, true, window, cx);
    });
    click(&mut cx, "Pin page");
    assert!(dev(&cx).is_none());
    agent(&ws, &mut cx, named);
    assert_ne!(dev(&cx).unwrap().1, theirs);
}

/// The card stops being the pin when the user sends it to another address or
/// profile, and a card already on the pinned page is shown, not doubled.
#[gpui::test]
fn a_pin_keeps_its_page_when_the_card_moves_on(cx: &mut TestAppContext) {
    let (ws, mut cx) = workspace_window(cx);
    open(&ws, &mut cx, MAIL);
    click(&mut cx, "Pin page");
    let panel = ws.read_with(&cx, |ws, _| ws.stages[0].panel.clone());
    panel.update(&mut cx, |panel, cx| panel.navigate(DOCS.into(), None, cx));
    assert!(drawn(&mut cx, "Pin page"));
    click(&mut cx, "pages-tray");
    assert_eq!(listed(&mut cx), ["mail.example.com", "docs.example.com"]);
    cx.simulate_keystrokes("escape");

    panel.update(&mut cx, |panel, cx| panel.navigate(MAIL.into(), None, cx));
    click(&mut cx, "pages-tray");
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    assert_eq!(cards(&ws, &cx).len(), 1);
    assert!(drawn(&mut cx, "Unpin page"));

    panel.update(&mut cx, |panel, cx| panel.set_profile(Profile::Agent, cx));
    assert!(drawn(&mut cx, "Pin page"));
}
