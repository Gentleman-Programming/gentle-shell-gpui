//! The host driven as the app drives it: a test window with the
//! extensions layer, real runtimes on their threads, real files in a
//! temporary data folder.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gentle_core::extensions::NoticeKey;
use gpui_kit::{
    Context, Entity, IntoElement, Modifiers, ParentElement as _, Render, Styled as _,
    TestAppContext, VisualTestContext, Window, div,
};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

use super::registry::{PackageState, PackageView, Registry};
use super::runtime::tests::Scratch;
use super::saved::Reason;
use crate::shared::{language, themes};

const MS: Duration = Duration::from_millis(1);

/// A window that draws only the extensions layer.
struct Root;

impl Render for Root {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().children(super::layer(window, cx))
    }
}

fn setup<'a>(
    cx: &'a mut TestAppContext,
    root: &Path,
) -> (Entity<Registry>, &'a mut VisualTestContext) {
    // The extensions' threads wake the app's tasks from outside the test
    // scheduler.
    cx.executor().allow_parking();
    cx.update(|cx| {
        gpui_kit::init(cx);
        themes::init(cx);
        crate::shared::backdrop::init(cx);
        language::use_for_test("en", cx);
        super::init_at(root, Instant::now(), cx);
    });
    let registry = cx.update(|cx| super::registry(cx).expect("initialized"));
    let (_, vcx) = cx.add_window_view(|_, _| Root);
    vcx.update(|window, _| window.activate_window());
    vcx.run_until_parked();
    (registry, vcx)
}

fn install(root: &Path, id: &str, manifest: &str, main: &str) -> PathBuf {
    let dir = root.join("user-extensions").join(id);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("extension.json"), manifest).unwrap();
    std::fs::write(dir.join("main.js"), main).unwrap();
    dir
}

fn install_example(root: &Path, name: &str) -> PathBuf {
    let example = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/extensions/examples")
        .join(name);
    let read = |file: &str| std::fs::read_to_string(example.join(file)).unwrap();
    install(root, name, &read("extension.json"), &read("main.js"))
}

fn manifest(id: &str, extra: &str) -> String {
    format!(r#"{{ "api": 0, "id": "{id}", "name": "{id} name", "version": "1.0.0" {extra} }}"#)
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    cx.run_until_parked();
}

/// Draws and lets the threads work until `done`, or fails after 5 s.
fn wait(
    cx: &mut VisualTestContext,
    what: &str,
    mut done: impl FnMut(&mut VisualTestContext) -> bool,
) {
    let started = Instant::now();
    loop {
        draw(cx);
        if done(cx) {
            return;
        }
        assert!(
            started.elapsed() < 5000 * MS,
            "timed out waiting for {what}"
        );
        std::thread::sleep(5 * MS);
    }
}

fn view(registry: &Entity<Registry>, id: &str, cx: &mut VisualTestContext) -> Option<PackageView> {
    cx.update(|_, cx| registry.read(cx).list(cx).into_iter().find(|p| p.id == id))
}

fn state(
    registry: &Entity<Registry>,
    id: &str,
    cx: &mut VisualTestContext,
) -> Option<PackageState> {
    view(registry, id, cx).map(|p| p.state)
}

fn wait_state(
    registry: &Entity<Registry>,
    id: &str,
    what: &str,
    cx: &mut VisualTestContext,
    mut want: impl FnMut(&PackageState) -> bool,
) {
    wait(cx, what, |cx| {
        state(registry, id, cx).is_some_and(|s| want(&s))
    });
}

fn logged(registry: &Entity<Registry>, id: &str, line: &str, cx: &mut VisualTestContext) {
    wait(cx, line, |cx| {
        view(registry, id, cx).is_some_and(|p| p.logs.iter().any(|l| l.contains(line)))
    });
}

fn saved(root: &Path, id: &str) -> Value {
    themes::read_key(&root.join("settings.json"), "extensions")
        .and_then(|v| v.get(id).cloned())
        .unwrap_or(Value::Null)
}

fn enable(registry: &Entity<Registry>, id: &str, cx: &mut VisualTestContext) {
    cx.update(|_, cx| registry.update(cx, |r, cx| r.enable(id, cx)));
    wait_state(registry, id, "running", cx, |s| *s == PackageState::Running);
}

fn palette(cx: &mut VisualTestContext) -> Vec<String> {
    cx.update(|_, cx| {
        super::palette_commands(cx)
            .into_iter()
            .map(|c| c.title)
            .collect()
    })
}

fn corner_bodies(registry: &Entity<Registry>, cx: &mut VisualTestContext) -> Vec<String> {
    cx.update(|_, cx| {
        registry
            .read(cx)
            .notices
            .corners()
            .iter()
            .map(|e| e.notice.body.clone())
            .collect()
    })
}

/// The hello example end to end: found off, enabled with its digest
/// saved, its command in the palette shows a corner notice naming it, an
/// action reaches it and its stored count goes up; disabled, its command
/// and notice go.
#[gpui::test]
fn hello_runs_end_to_end_from_enabling_to_an_action(cx: &mut TestAppContext) {
    let scratch = Scratch::new("host-hello");
    let root = scratch.path();
    install_example(root, "hello");
    let (registry, cx) = setup(cx, root);

    wait_state(&registry, "hello", "found", cx, |s| *s == PackageState::Off);
    assert!(palette(cx).is_empty());
    assert_eq!(saved(root, "hello"), Value::Null);

    enable(&registry, "hello", cx);
    let entry = saved(root, "hello");
    assert_eq!(entry["enabled"], json!(true));
    assert_eq!(entry["digest"].as_str().map(str::len), Some(64));
    assert_eq!(entry["disabled"], Value::Null);
    assert_eq!(palette(cx), ["Hello: Say hello"]);

    cx.update(|_, cx| super::run_command("hello", "say-hello", cx));
    wait(cx, "the corner notice", |cx| {
        cx.debug_bounds("ext-notice-hello-hello").is_some()
    });
    assert_eq!(corner_bodies(&registry, cx), ["You have clicked 0 times."]);
    assert_eq!(
        cx.update(|_, cx| registry.read(cx).name("hello", cx)),
        "Hello"
    );

    let click = cx
        .debug_bounds("ext-notice-hello-hello-action-click")
        .unwrap();
    cx.simulate_click(click.center(), Modifiers::none());
    wait(cx, "the count shown again", |cx| {
        corner_bodies(&registry, cx) == ["You have clicked 1 times."]
    });

    cx.update(|_, cx| registry.update(cx, |r, cx| r.disable("hello", cx)));
    draw(cx);
    assert_eq!(state(&registry, "hello", cx), Some(PackageState::Off));
    assert!(palette(cx).is_empty());
    assert!(corner_bodies(&registry, cx).is_empty());
    assert!(cx.debug_bounds("ext-notice-hello-hello").is_none());
    assert_eq!(saved(root, "hello")["enabled"], json!(false));
    // Its thread saved the count as it stopped.
    let storage = root.join("user-extension-data/hello/storage.json");
    wait(cx, "the storage saved", |_| {
        std::fs::read_to_string(&storage)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .is_some_and(|v| v["clicks"] == json!(1))
    });
}

/// Consent is bound to the content: a package changed after it was
/// enabled stops and doesn't start again, at reload or at the next start,
/// until enabled again.
#[gpui::test]
fn a_package_changed_after_enabling_does_not_run(cx: &mut TestAppContext) {
    let scratch = Scratch::new("host-changed");
    let root = scratch.path();
    let dir = install(root, "probe", &manifest("probe", ""), "gentle.log('v1');");
    let (registry, cx) = setup(cx, root);
    wait_state(&registry, "probe", "found", cx, |s| *s == PackageState::Off);
    enable(&registry, "probe", cx);
    logged(&registry, "probe", "v1", cx);

    std::fs::write(dir.join("main.js"), "gentle.log('v2');").unwrap();
    cx.update(|_, cx| registry.update(cx, |r, cx| r.reload(cx)));
    wait_state(&registry, "probe", "changed", cx, |s| {
        *s == PackageState::Changed
    });
    std::thread::sleep(200 * MS);
    draw(cx);
    let logs = view(&registry, "probe", cx).unwrap().logs;
    assert!(!logs.iter().any(|l| l.contains("v2")), "{logs:?}");
    assert_eq!(saved(root, "probe")["enabled"], json!(true));

    enable(&registry, "probe", cx);
    logged(&registry, "probe", "v2", cx);
}

/// The code of an enabled package whose `main.js` is then spelled another
/// way never runs, whether or not the file system tells them apart.
#[gpui::test]
fn main_spelled_differently_does_not_run(cx: &mut TestAppContext) {
    let scratch = Scratch::new("host-main-case");
    let root = scratch.path();
    let dir = install(root, "probe", &manifest("probe", ""), "gentle.log('v1');");
    std::fs::rename(dir.join("main.js"), dir.join("main.JS")).unwrap();
    // A consent that covers the manifest alone, as a digest that passed
    // `main.JS` over would be.
    let covered = manifest("probe", "");
    let mut hasher = Sha256::new();
    hasher.update(b"extension.json\0");
    hasher.update((covered.len() as u64).to_le_bytes());
    hasher.update(&covered);
    let digest: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    themes::write_key(
        &root.join("settings.json"),
        "extensions",
        json!({ "probe": { "enabled": true, "digest": digest } }),
    )
    .unwrap();
    std::fs::write(dir.join("main.JS"), "gentle.log('v2');").unwrap();
    let (registry, cx) = setup(cx, root);
    wait_state(&registry, "probe", "found", cx, |_| true);
    let found = state(&registry, "probe", cx).unwrap();
    assert!(matches!(found, PackageState::Rejected(_)), "{found:?}");
    assert!(view(&registry, "probe", cx).unwrap().logs.is_empty());
}

/// A runaway is disabled: the reason is saved, its notices go, and
/// enabling it again starts a fresh runtime.
#[gpui::test]
fn a_runaway_is_disabled_with_its_reason_saved_and_its_notices_removed(cx: &mut TestAppContext) {
    let scratch = Scratch::new("host-runaway");
    let root = scratch.path();
    let code = "
        gentle.log('started');
        gentle.notify({ id: 'n', title: 'Soon gone' });
        gentle.after(300, () => gentle.every(10, () => { for (;;) {} }));";
    install(root, "spin", &manifest("spin", ""), code);
    let (registry, cx) = setup(cx, root);
    wait_state(&registry, "spin", "found", cx, |s| *s == PackageState::Off);
    enable(&registry, "spin", cx);
    wait(cx, "its notice", |cx| {
        cx.debug_bounds("ext-notice-spin-n").is_some()
    });

    wait_state(
        &registry,
        "spin",
        "disabled",
        cx,
        |s| matches!(s, PackageState::Disabled(d) if d.reason == Reason::Overrun),
    );
    assert!(cx.debug_bounds("ext-notice-spin-n").is_none());
    assert!(corner_bodies(&registry, cx).is_empty());
    let entry = saved(root, "spin");
    assert_eq!(entry["enabled"], json!(false));
    assert_eq!(entry["disabled"]["reason"], json!("overrun"));
    assert!(entry["disabled"]["at"].as_u64().unwrap() > 0);
    let logs = view(&registry, "spin", cx).unwrap().logs;
    assert_eq!(
        logs.iter().filter(|l| *l == "started").count(),
        1,
        "{logs:?}"
    );

    enable(&registry, "spin", cx);
    assert_eq!(saved(root, "spin")["disabled"], Value::Null);
    wait(cx, "a fresh runtime", |cx| {
        view(&registry, "spin", cx).is_some_and(|p| p.logs.first().is_some_and(|l| l == "started"))
            && cx.debug_bounds("ext-notice-spin-n").is_some()
    });
}

/// The runaway example disables itself, about 6 s after it starts.
#[gpui::test]
fn the_runaway_example_disables_itself(cx: &mut TestAppContext) {
    let scratch = Scratch::new("host-runaway-example");
    let root = scratch.path();
    install_example(root, "runaway");
    let (registry, cx) = setup(cx, root);
    wait_state(&registry, "runaway", "found", cx, |s| {
        *s == PackageState::Off
    });
    enable(&registry, "runaway", cx);
    let started = Instant::now();
    while !matches!(
        state(&registry, "runaway", cx),
        Some(PackageState::Disabled(_))
    ) {
        assert!(started.elapsed() < 12_000 * MS, "still running");
        draw(cx);
        std::thread::sleep(20 * MS);
    }
    assert_eq!(
        saved(root, "runaway")["disabled"]["reason"],
        json!("overrun")
    );
}

/// Removing deletes the package and its data once its thread ended, and
/// refuses anything but one folder directly inside the extensions folder.
#[gpui::test]
fn remove_deletes_both_folders_and_refuses_other_paths(cx: &mut TestAppContext) {
    let scratch = Scratch::new("host-remove");
    let root = scratch.path();
    let code = "gentle.storage.set('n', 1);";
    let package = install(root, "keep", &manifest("keep", ""), code);
    let outside = root.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    let (registry, cx) = setup(cx, root);
    wait_state(&registry, "keep", "found", cx, |s| *s == PackageState::Off);
    enable(&registry, "keep", cx);
    let data = root.join("user-extension-data/keep");

    for bad in ["", ".", "..", "../outside", "a/b", "a\\b", ".hidden"] {
        let refused = cx.update(|_, cx| registry.update(cx, |r, cx| r.remove(bad, cx)));
        assert!(refused.is_err(), "{bad:?} was accepted");
    }
    assert!(outside.exists() && package.exists());

    let removed = cx.update(|_, cx| registry.update(cx, |r, cx| r.remove("keep", cx)));
    assert_eq!(removed, Ok(()));
    wait(cx, "both folders deleted", |_| {
        !package.exists() && !data.exists()
    });
    assert!(view(&registry, "keep", cx).is_none());
    assert_eq!(saved(root, "keep"), Value::Null);
    assert!(outside.exists());
}

/// A setting is checked against its declaration, saved and sent; the
/// interface language reaches every running extension.
#[gpui::test]
fn settings_and_the_language_reach_the_extension(cx: &mut TestAppContext) {
    let scratch = Scratch::new("host-settings");
    let root = scratch.path();
    let decls = r#", "settings": [
        { "id": "every", "type": "choice", "title": "Every", "choices": [20, 30], "default": 20 }
    ]"#;
    let code = "
        gentle.log('every ' + gentle.settings.every);
        gentle.on('settings', e => gentle.log('now ' + e.values.every));
        gentle.on('language', e => gentle.log('language ' + e.language));";
    install(root, "set", &manifest("set", decls), code);
    let (registry, cx) = setup(cx, root);
    wait_state(&registry, "set", "found", cx, |s| *s == PackageState::Off);
    enable(&registry, "set", cx);
    logged(&registry, "set", "every 20", cx);

    let set = |value: Value, key: &'static str, cx: &mut VisualTestContext| {
        cx.update(|_, cx| registry.update(cx, |r, cx| r.set_setting("set", key, value, cx)))
    };
    assert_eq!(set(json!(30), "every", cx), Ok(()));
    logged(&registry, "set", "now 30", cx);
    assert_eq!(saved(root, "set")["settings"], json!({ "every": 30 }));
    let shown = view(&registry, "set", cx).unwrap().settings;
    assert_eq!(shown[0].value, json!(30));

    assert_eq!(
        set(json!(45), "every", cx),
        Err("every: must be one of 20, 30".to_string())
    );
    assert_eq!(
        set(json!(1), "nope", cx),
        Err("unknown setting \"nope\"".to_string())
    );
    assert_eq!(saved(root, "set")["settings"], json!({ "every": 30 }));

    cx.update(|_, cx| language::use_for_test("es", cx));
    logged(&registry, "set", "language es", cx);
}

/// Escape closes the center notice, which took the keyboard when it
/// showed; the extension hears `dismissed`.
#[gpui::test]
fn escape_closes_the_center_notice(cx: &mut TestAppContext) {
    let scratch = Scratch::new("host-center");
    let root = scratch.path();
    let code = "
        gentle.notify({ id: 'big', title: 'Center', placement: 'center' });
        gentle.on('dismissed', e => gentle.log('dismissed ' + e.notice));";
    install(root, "mid", &manifest("mid", ""), code);
    let (registry, cx) = setup(cx, root);
    wait_state(&registry, "mid", "found", cx, |s| *s == PackageState::Off);
    enable(&registry, "mid", cx);
    wait(cx, "the center notice", |cx| {
        cx.debug_bounds("ext-notice-mid-big").is_some()
    });
    draw(cx);
    cx.simulate_keystrokes("escape");
    wait(cx, "the notice closed", |cx| {
        cx.debug_bounds("ext-notice-mid-big").is_none()
    });
    logged(&registry, "mid", "dismissed big", cx);
}

/// What the person does on a notice names the publication they acted on: an
/// event for one the extension replaced meanwhile never reaches it, a click
/// on a card already replaced leaves the new notice alone, and acting on the
/// new one arrives.
#[gpui::test]
fn events_name_the_publication_of_the_notice_acted_on(cx: &mut TestAppContext) {
    let scratch = Scratch::new("host-revisions");
    let root = scratch.path();
    let commands = r#", "commands": [
        { "id": "replace", "title": "Replace" }, { "id": "mark", "title": "Mark" }
    ]"#;
    let code = "
        const post = body => ['n', 'm'].forEach(id => gentle.notify({
            id, title: id, body, actions: [{ id: 'ok', label: 'OK' }] }));
        let marks = 0;
        gentle.on('command', e => e.id === 'mark' ? gentle.log('mark ' + ++marks) : post('new'));
        gentle.on('action', e => gentle.log('action ' + e.notice));
        gentle.on('dismissed', e => gentle.log('dismissed ' + e.notice));
        post('old');";
    install(root, "rev", &manifest("rev", commands), code);
    let (registry, cx) = setup(cx, root);
    wait_state(&registry, "rev", "found", cx, |s| *s == PackageState::Off);
    enable(&registry, "rev", cx);
    wait(cx, "the notices", |cx| {
        corner_bodies(&registry, cx) == ["old", "old"]
    });
    let (n, m) = (NoticeKey::new("rev", "n"), NoticeKey::new("rev", "m"));
    let revisions = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            let notices = &registry.read(cx).notices;
            [&n, &m].map(|key| notices.revision(key).unwrap())
        })
    };
    let act = |[n_revision, m_revision]: [u64; 2], cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            registry.update(cx, |r, cx| {
                r.choose(&n, n_revision, "ok", cx);
                r.dismiss(&m, m_revision, cx);
            });
            super::run_command("rev", "mark", cx);
        });
    };

    // Acted on while the command that replaces both waits ahead.
    let old = revisions(cx);
    cx.update(|_, cx| super::run_command("rev", "replace", cx));
    act(old, cx);
    logged(&registry, "rev", "mark 1", cx);
    wait(cx, "the new notices", |cx| {
        corner_bodies(&registry, cx) == ["new", "new"]
    });
    assert_eq!(view(&registry, "rev", cx).unwrap().logs, ["mark 1"]);

    // Acted on a card drawn before its replacement came.
    assert_ne!(revisions(cx), old);
    act(old, cx);
    logged(&registry, "rev", "mark 2", cx);
    assert_eq!(corner_bodies(&registry, cx), ["new", "new"]);
    assert_eq!(
        view(&registry, "rev", cx).unwrap().logs,
        ["mark 1", "mark 2"]
    );

    // The new ones, through their cards.
    draw(cx);
    for (button, line) in [
        ("ext-notice-rev-n-action-ok", "action n"),
        ("ext-notice-rev-m-close", "dismissed m"),
    ] {
        let button = cx.debug_bounds(button).unwrap();
        cx.simulate_click(button.center(), Modifiers::none());
        logged(&registry, "rev", line, cx);
    }
    assert!(corner_bodies(&registry, cx).is_empty());
}

const PLAYER: &str = "
    gentle.canvas.draw((g, t) => { g.rect(0, 0, 10, 10, '#fff'); gentle.log('drew ' + g.moving); });
    gentle.on('command', () => gentle.overlay.play(MS));";

fn draws(registry: &Entity<Registry>, id: &str, cx: &mut VisualTestContext) -> usize {
    view(registry, id, cx).map_or(0, |p| {
        p.logs.iter().filter(|l| l.starts_with("drew")).count()
    })
}

/// One overlay plays at a time: another extension's waits, and plays once
/// the first ends.
#[gpui::test]
fn only_one_overlay_plays_at_a_time(cx: &mut TestAppContext) {
    let scratch = Scratch::new("host-overlays");
    let root = scratch.path();
    let commands = r#", "commands": [{ "id": "play", "title": "Play" }]"#;
    install(
        root,
        "first",
        &manifest("first", commands),
        &PLAYER.replace("MS", "400"),
    );
    install(
        root,
        "second",
        &manifest("second", commands),
        &PLAYER.replace("MS", "400"),
    );
    let (registry, cx) = setup(cx, root);
    wait_state(&registry, "second", "found", cx, |s| {
        *s == PackageState::Off
    });
    enable(&registry, "first", cx);
    enable(&registry, "second", cx);

    cx.update(|_, cx| super::run_command("first", "play", cx));
    wait(cx, "the first plays", |cx| {
        cx.update(|_, cx| registry.read(cx).playing().map(|(id, _)| id.to_string()))
            == Some("first".to_string())
    });
    cx.update(|_, cx| super::run_command("second", "play", cx));
    wait(cx, "the first draws", |cx| {
        draws(&registry, "first", cx) > 0
    });
    std::thread::sleep(100 * MS);
    draw(cx);
    assert_eq!(
        cx.update(|_, cx| registry.read(cx).playing().map(|(id, _)| id.to_string())),
        Some("first".to_string())
    );
    assert_eq!(draws(&registry, "second", cx), 0, "the second waits");

    // The first ends after its 400 ms (real time, as the pump measures it).
    // The pump's timer runs on the test clock: move it past the end too.
    std::thread::sleep(400 * MS);
    cx.executor().advance_clock(500 * MS);
    wait(cx, "the second plays and draws", |cx| {
        cx.update(|_, cx| registry.read(cx).playing().map(|(id, _)| id.to_string()))
            == Some("second".to_string())
            && draws(&registry, "second", cx) > 0
    });
}

/// While the window isn't focused the canvas draws one still frame and
/// then no more.
#[gpui::test]
fn the_overlay_rests_while_the_window_is_not_focused(cx: &mut TestAppContext) {
    let scratch = Scratch::new("host-rest");
    let root = scratch.path();
    let commands = r#", "commands": [{ "id": "play", "title": "Play" }]"#;
    install(
        root,
        "rest",
        &manifest("rest", commands),
        &PLAYER.replace("MS", "60000"),
    );
    let (registry, cx) = setup(cx, root);
    wait_state(&registry, "rest", "found", cx, |s| *s == PackageState::Off);
    enable(&registry, "rest", cx);
    cx.update(|_, cx| super::run_command("rest", "play", cx));
    wait(cx, "frames while focused", |cx| {
        view(&registry, "rest", cx)
            .is_some_and(|p| p.logs.iter().filter(|l| *l == "drew true").count() >= 3)
    });

    cx.deactivate_window();
    logged(&registry, "rest", "drew false", cx);
    let still = draws(&registry, "rest", cx);
    std::thread::sleep(300 * MS);
    draw(cx);
    assert_eq!(
        draws(&registry, "rest", cx),
        still,
        "no frames while it rests"
    );
}

/// A notice's timeout counts from when it shows; running out closes it as
/// `dismissed`.
#[gpui::test]
fn a_notice_closes_itself_after_its_timeout(cx: &mut TestAppContext) {
    let scratch = Scratch::new("host-timeout");
    let root = scratch.path();
    let code = "
        gentle.notify({ id: 'brief', title: 'Brief', timeoutMs: 100 });
        gentle.on('dismissed', e => gentle.log('dismissed ' + e.notice));";
    install(root, "brief", &manifest("brief", ""), code);
    let (registry, cx) = setup(cx, root);
    wait_state(&registry, "brief", "found", cx, |s| *s == PackageState::Off);
    enable(&registry, "brief", cx);
    wait(cx, "the notice", |cx| {
        cx.debug_bounds("ext-notice-brief-brief").is_some()
    });
    // The pump's timer runs on the test clock; the timeout on the real one.
    std::thread::sleep(150 * MS);
    cx.executor().advance_clock(200 * MS);
    wait(cx, "the notice timed out", |cx| {
        cx.debug_bounds("ext-notice-brief-brief").is_none()
    });
    logged(&registry, "brief", "dismissed brief", cx);
}
