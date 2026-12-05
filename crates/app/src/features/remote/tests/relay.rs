//! The session relay through the network: paired devices over 127.0.0.1
//! and agent tabs whose backend is a stand-in script.

use std::time::{Duration, Instant};

use gpui_kit::{AppContext as _, Entity, Focusable as _, TestAppContext, VisualTestContext};
use pi_rpc::remote::{Connection, Identity, PairingLink};
use serde_json::{Value, json};

use super::super::{get, new_pairing, set};
use super::{Scratch, free_port, on, shown_link, wait_until};
use crate::features::session::SessionView;

/// A stand-in for `gentle-shell --mode rpc`: it appends each command to
/// the file its first argument names and answers it with success and the
/// command's `tag`. `ticks` also writes five numbered events, `flood` 50
/// of 64 KiB, `ask` a confirm dialog whose id is the tag, `ask_timed` one
/// that expires after 200 ms, `abort_run` the aborted run's
/// `agent_settled`, and `name` renames the session to the tag. `prompt`
/// is answered as a run that started, or as handled when its message is
/// `handled`.
const STAND_IN: &str = r#"pad=$(head -c 65536 /dev/zero | tr '\0' x)
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$1"
  case "$line" in *extension_ui_response*) continue ;; esac
  id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  tag=$(printf '%s' "$line" | sed -n 's/.*"tag":"\([^"]*\)".*/\1/p')
  data="{\"tag\":\"$tag\"}"
  case "$line" in
    *'"type":"get_messages"'*) data='{"messages":[{"role":"user","content":"hello"}]}' ;;
    *'"type":"get_state"'*) data='{"isStreaming":false}' ;;
    *'"type":"ticks"'*) for n in 1 2 3 4 5; do printf '{"type":"tick","n":%s}\n' $n; done ;;
    *'"type":"flood"'*) n=0; while [ $n -lt 50 ]; do printf '{"type":"flood","n":%s,"pad":"%s"}\n' $n "$pad"; n=$((n+1)); done ;;
    *'"type":"ask"'*) printf '{"type":"extension_ui_request","id":"%s","method":"confirm","title":"Go?","message":"Sure?"}\n' "$tag" ;;
    *'"type":"ask_timed"'*) printf '{"type":"extension_ui_request","id":"%s","method":"confirm","title":"Go?","message":"Sure?","timeout":200}\n' "$tag" ;;
    *'"type":"name"'*) printf '{"type":"session_info_changed","name":"%s"}\n' "$tag" ;;
    *'"type":"abort_run"'*) printf '{"type":"agent_settled","aborted":true}\n' ;;
    *'"message":"handled"'*) data='{"disposition":"handled"}' ;;
    *'"type":"prompt"'*) data='{"disposition":"started"}' ;;
  esac
  printf '{"type":"response","id":"%s","command":"x","success":true,"data":%s}\n' "$id" "$data"
done"#;

/// The host switched on, and an agent tab in `<scratch>/agent` running
/// the stand-in, which logs to `<scratch>/agent.log`.
pub(super) fn hosting<'a>(
    scratch: &Scratch,
    cx: &'a mut TestAppContext,
) -> (Entity<SessionView>, &'a mut VisualTestContext) {
    // The host's and the backend's threads wake the app's tasks.
    cx.executor().allow_parking();
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    scratch.start(cx);
    let port = free_port();
    cx.update(|cx| set(on(port), cx));
    let (dir, spec) = stand_in(scratch, "agent");
    let mut built = None;
    // The app's root, which a tab's toasts need.
    let (_root, cx) = cx.add_window_view(|window, cx| {
        let tab = cx.new(|cx| {
            let mut view = SessionView::new(dir, None, window, cx, false);
            view.start_stand_in(&spec, window, cx);
            view
        });
        built = Some(tab.clone());
        gpui_kit::base::Root::new(tab, window, cx)
    });
    (built.expect("the tab was built"), cx)
}

/// Another agent tab in `<scratch>/<name>`, running the stand-in.
pub(super) fn agent(
    scratch: &Scratch,
    name: &str,
    cx: &mut VisualTestContext,
) -> Entity<SessionView> {
    let (dir, spec) = stand_in(scratch, name);
    cx.update(|window, cx| {
        cx.new(|cx| {
            let mut view = SessionView::new(dir, None, window, cx, false);
            view.start_stand_in(&spec, window, cx);
            view
        })
    })
}

/// The folder `<scratch>/<name>` and the stand-in to run there.
fn stand_in(scratch: &Scratch, name: &str) -> (std::path::PathBuf, pi_rpc::LaunchSpec) {
    let dir = scratch.0.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    let spec = pi_rpc::LaunchSpec {
        program: "/bin/sh".into(),
        args: vec![
            "-c".into(),
            STAND_IN.into(),
            "sh".into(),
            scratch
                .0
                .join(format!("{name}.log"))
                .to_string_lossy()
                .into_owned(),
        ],
        cwd: dir.clone(),
        env: Vec::new(),
        launcher: "/bin/sh".into(),
        bundled: None,
    };
    (dir, spec)
}

/// The commands the stand-in in `<scratch>/<name>` read, of type `kind`.
pub(super) fn read(scratch: &Scratch, name: &str, kind: &str) -> Vec<Value> {
    std::fs::read_to_string(scratch.0.join(format!("{name}.log")))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|command| command["type"] == kind)
        .collect()
}

/// A device paired with the host under `name`.
fn device(scratch: &Scratch, name: &str, cx: &mut VisualTestContext) -> Connection {
    let before = cx.update(|_, cx| get(cx).unwrap().connections());
    cx.update(|_, cx| new_pairing(cx));
    let link = PairingLink::parse(&shown_link(cx)).unwrap();
    let identity = Identity::load_or_create(&scratch.0.join(name)).unwrap();
    let connection = pi_rpc::remote::pair(&link, name, &identity).unwrap();
    wait_until(cx, |remote| remote.connections() == before + 1);
    connection
}

/// The next message the host sends `device`, running the app meanwhile.
fn next(device: &Connection, cx: &mut VisualTestContext) -> Value {
    let incoming = device.incoming();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Ok(message) = incoming.try_recv() {
            return message;
        }
        assert!(!incoming.is_closed(), "the host closed the connection");
        assert!(Instant::now() < deadline, "the host sent nothing");
        // A relay waiting for a device checks its backlog on a timer.
        cx.executor().advance_clock(Duration::from_millis(20));
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// The next message other than a session list, which must be of `kind`.
fn expect(device: &Connection, kind: &str, cx: &mut VisualTestContext) -> Value {
    loop {
        let message = next(device, cx);
        if message["type"] != "sessions" || kind == "sessions" {
            assert_eq!(message["type"], kind, "{message}");
            return message;
        }
    }
}

/// Close the tab `view`: the app releases it on its next update.
pub(super) fn close(view: Entity<SessionView>, cx: &mut VisualTestContext) {
    drop(view);
    cx.update(|_, _| {});
}

pub(super) fn id(view: &Entity<SessionView>) -> String {
    super::super::relay::session_id(view.entity_id())
}

fn attach(device: &Connection, view: &Entity<SessionView>, cx: &mut VisualTestContext) -> Value {
    device
        .send(&json!({"type": "attach", "session": id(view)}))
        .unwrap();
    expect(device, "snapshot", cx)
}

/// The window sends `command` to the tab's backend and gets its answer.
pub(super) fn window_request(
    view: &Entity<SessionView>,
    command: Value,
    cx: &mut VisualTestContext,
) -> Value {
    let process = view.read_with(cx, |view, _| view.process()).unwrap();
    let answer = process.request(command);
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut answer = std::pin::pin!(answer);
    loop {
        cx.run_until_parked();
        if let Some(response) = smol::future::block_on(smol::future::poll_once(&mut answer)) {
            return response.unwrap().data;
        }
        assert!(Instant::now() < deadline, "the backend never answered");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn titles(message: &Value) -> Vec<(String, String)> {
    message["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            let text = |key: &str| s[key].as_str().unwrap().to_string();
            (text("id"), text("title"))
        })
        .collect()
}

/// Esc in the window, as the person would: the question shown is
/// dismissed (cancelled).
pub(super) fn dismiss_in_window(view: &Entity<SessionView>, cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        cx.bind_keys([gpui_kit::KeyBinding::new(
            "escape",
            crate::features::session::Abort,
            Some(crate::features::session::CONTEXT),
        )]);
        view.focus_handle(cx).focus(window, cx);
    });
    cx.simulate_keystrokes("escape");
}

#[gpui_kit::test]
fn a_device_lists_the_sessions_and_hears_them_open_close_and_rename(cx: &mut TestAppContext) {
    let scratch = Scratch::new("relay-list");
    let (view, cx) = hosting(&scratch, cx);
    let phone = device(&scratch, "phone", cx);

    phone.send(&json!({"type": "list"})).unwrap();
    let first = (id(&view), "agent".to_string());
    assert_eq!(
        titles(&expect(&phone, "sessions", cx)),
        std::slice::from_ref(&first)
    );

    let second = agent(&scratch, "second", cx);
    let both = [first.clone(), (id(&second), "second".to_string())];
    assert_eq!(titles(&expect(&phone, "sessions", cx)), both);

    window_request(&view, json!({"type": "name", "tag": "Renamed"}), cx);
    let renamed = [(id(&view), "Renamed".into()), both[1].clone()];
    assert_eq!(titles(&expect(&phone, "sessions", cx)), renamed);

    close(second, cx);
    assert_eq!(
        titles(&expect(&phone, "sessions", cx)),
        [renamed[0].clone()]
    );
}

#[gpui_kit::test]
fn attaching_gives_the_snapshot_then_the_events_in_order(cx: &mut TestAppContext) {
    let scratch = Scratch::new("relay-attach");
    let (view, cx) = hosting(&scratch, cx);
    let phone = device(&scratch, "phone", cx);

    let snapshot = attach(&phone, &view, cx);
    assert_eq!(snapshot["session"], id(&view));
    assert_eq!(
        snapshot["messages"],
        json!([{"role": "user", "content": "hello"}])
    );
    assert_eq!(snapshot["state"], json!({"isStreaming": false}));
    assert_eq!(snapshot["questions"], json!([]));

    window_request(&view, json!({"type": "ticks"}), cx);
    for n in 1..=5 {
        let event = expect(&phone, "event", cx);
        assert_eq!(event["session"], id(&view));
        assert_eq!(event["record"], json!({"type": "tick", "n": n}));
    }
}

#[gpui_kit::test]
fn request_ids_never_collide_and_each_response_reaches_its_sender(cx: &mut TestAppContext) {
    let scratch = Scratch::new("relay-ids");
    let (view, cx) = hosting(&scratch, cx);
    let phone = device(&scratch, "phone", cx);
    let tablet = device(&scratch, "tablet", cx);
    attach(&phone, &view, cx);
    attach(&tablet, &view, cx);

    for (device, tag) in [(&phone, "phone"), (&tablet, "tablet")] {
        let request = json!({"type": "request", "session": id(&view), "id": "1",
            "command": {"type": "echo", "tag": tag}});
        device.send(&request).unwrap();
    }
    let window = window_request(&view, json!({"type": "echo", "tag": "window"}), cx);
    assert_eq!(window["tag"], "window");
    for (device, tag) in [(&phone, "phone"), (&tablet, "tablet")] {
        let response = expect(device, "response", cx);
        assert_eq!(
            (&response["session"], &response["id"]),
            (&json!(id(&view)), &json!("1"))
        );
        assert_eq!(response["record"]["id"], "1");
        assert_eq!(response["record"]["data"]["tag"], tag);
    }
    let ids: std::collections::HashSet<String> = read(&scratch, "agent", "echo")
        .iter()
        .map(|command| command["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(ids.len(), 3, "the backend saw {ids:?}");
}

#[gpui_kit::test]
fn the_first_answer_to_a_question_wins_and_everyone_sees_it_resolved(cx: &mut TestAppContext) {
    let scratch = Scratch::new("relay-answer");
    let (view, cx) = hosting(&scratch, cx);
    let phone = device(&scratch, "phone", cx);
    let tablet = device(&scratch, "tablet", cx);
    attach(&phone, &view, cx);

    window_request(&view, json!({"type": "ask", "tag": "q1"}), cx);
    let asked = expect(&phone, "event", cx)["record"].clone();
    assert_eq!(
        (&asked["id"], &asked["method"]),
        (&json!("q1"), &json!("confirm"))
    );
    // A device that attaches later finds the question still open.
    assert_eq!(attach(&tablet, &view, cx)["questions"], json!([asked]));

    let answer = |confirmed| json!({"type": "answer", "session": id(&view), "id": "q1", "confirmed": confirmed});
    phone.send(&answer(true)).unwrap();
    for device in [&phone, &tablet] {
        let resolved = expect(device, "resolved", cx);
        assert_eq!(
            (&resolved["session"], &resolved["id"]),
            (&json!(id(&view)), &json!("q1"))
        );
    }
    tablet.send(&answer(false)).unwrap();
    assert_eq!(expect(&tablet, "error", cx)["id"], "q1");
    assert!(!view.read_with(cx, |view, _| view.needs_you()));

    // The window answers first: the devices see it resolved, and a late
    // device answer is refused.
    window_request(&view, json!({"type": "ask", "tag": "q2"}), cx);
    expect(&phone, "event", cx);
    dismiss_in_window(&view, cx);
    assert_eq!(expect(&phone, "resolved", cx)["id"], "q2");
    phone
        .send(&json!({"type": "answer", "session": id(&view), "id": "q2", "cancelled": true}))
        .unwrap();
    assert_eq!(expect(&phone, "error", cx)["id"], "q2");

    let answers = read(&scratch, "agent", "extension_ui_response");
    assert_eq!(
        answers,
        [
            json!({"type": "extension_ui_response", "id": "q1", "confirmed": true}),
            json!({"type": "extension_ui_response", "id": "q2", "cancelled": true}),
        ]
    );
}

#[gpui_kit::test]
fn a_question_that_expires_is_resolved_for_attached_devices(cx: &mut TestAppContext) {
    let scratch = Scratch::new("relay-expire");
    let (view, cx) = hosting(&scratch, cx);
    let phone = device(&scratch, "phone", cx);
    attach(&phone, &view, cx);

    window_request(&view, json!({"type": "ask_timed", "tag": "q1"}), cx);
    assert_eq!(expect(&phone, "event", cx)["record"]["id"], "q1");
    // `next` moves the app's clock on, so the question's timeout passes.
    let resolved = expect(&phone, "resolved", cx);
    assert_eq!(
        (&resolved["session"], &resolved["id"]),
        (&json!(id(&view)), &json!("q1"))
    );
    assert!(!view.read_with(cx, |view, _| view.needs_you()));
    let tablet = device(&scratch, "tablet", cx);
    assert_eq!(attach(&tablet, &view, cx)["questions"], json!([]));
    // Nothing was written for it: Pi resolved it itself.
    assert!(read(&scratch, "agent", "extension_ui_response").is_empty());
}

#[gpui_kit::test]
fn a_revoked_device_s_queued_requests_never_reach_the_backend(cx: &mut TestAppContext) {
    let scratch = Scratch::new("relay-revoke");
    let (view, cx) = hosting(&scratch, cx);
    let phone = device(&scratch, "phone", cx);
    attach(&phone, &view, cx);
    for n in 0..5 {
        phone
            .send(
                &json!({"type": "request", "session": id(&view), "id": format!("r{n}"),
                "command": {"type": "echo", "tag": "late"}}),
            )
            .unwrap();
    }
    // All five wait for the app, which is not run meanwhile.
    let deadline = Instant::now() + Duration::from_secs(10);
    while cx.update(|_, cx| get(cx).unwrap().relay.waiting()) < 5 {
        assert!(Instant::now() < deadline, "the requests never arrived");
        std::thread::sleep(Duration::from_millis(5));
    }
    let key = Identity::load_or_create(&scratch.0.join("phone"))
        .unwrap()
        .public_key();
    cx.update(|_, cx| super::super::revoke(&key, cx));
    for _ in 0..50 {
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(read(&scratch, "agent", "echo").is_empty());
    assert_eq!(cx.update(|_, cx| get(cx).unwrap().connections()), 0);
}

#[gpui_kit::test]
fn a_malformed_or_unknown_message_gets_an_error_and_changes_nothing(cx: &mut TestAppContext) {
    let scratch = Scratch::new("relay-malformed");
    let (view, cx) = hosting(&scratch, cx);
    let phone = device(&scratch, "phone", cx);
    let session = id(&view);
    // Which fields are refused is the parser's (`pi_rpc::remote::relay`);
    // here, that each refusal is answered and changes nothing.
    let refused = [
        json!({"type": "teleport"}),
        json!({"type": "attach"}),
        json!({"type": "attach", "session": "nope"}),
        json!({"type": "request", "session": session, "id": "1", "command": {"type": "echo"}}),
        json!({"type": "detach", "session": session}),
        json!({"type": "answer", "session": session, "id": "q", "confirmed": true}),
    ];
    for message in &refused {
        phone.send(message).unwrap();
        let error = expect(&phone, "error", cx);
        assert!(
            error["message"].as_str().is_some_and(|m| !m.is_empty()),
            "{error}"
        );
    }
    attach(&phone, &view, cx);
    for message in [
        json!({"type": "request", "session": session, "id": "2",
            "command": {"type": "extension_ui_response", "id": "q", "confirmed": true}}),
        json!({"type": "request", "session": session, "id": "3",
            "command": {"type": "prompt", "message": "/gentle:desktop {}"}}),
        json!({"type": "request", "session": session, "id": "4",
            "command": {"type": "prompt", "message": "/gentle-ui:event {}"}}),
        json!({"type": "answer", "session": session, "id": "q", "confirmed": true}),
    ] {
        phone.send(&message).unwrap();
        expect(&phone, "error", cx);
    }
    // Nothing reached the backend, and the device is still served.
    let commands = read(&scratch, "agent", "echo").len()
        + read(&scratch, "agent", "prompt").len()
        + read(&scratch, "agent", "extension_ui_response").len();
    assert_eq!(commands, 0);
    phone.send(&json!({"type": "list"})).unwrap();
    expect(&phone, "sessions", cx);
}

#[gpui_kit::test]
fn a_device_lists_this_machine_s_folders(cx: &mut TestAppContext) {
    let scratch = Scratch::new("relay-browse");
    let (_view, cx) = hosting(&scratch, cx);
    let phone = device(&scratch, "phone", cx);
    let project = scratch.0.join("project");
    std::fs::create_dir_all(project.join("app/.git")).unwrap();
    phone
        .send(&pi_rpc::remote::relay::browse(
            "b1",
            project.to_str().unwrap(),
        ))
        .unwrap();
    let folder = expect(&phone, "folder", cx);
    assert_eq!(folder["id"], "b1");
    let (_, entries) = pi_rpc::remote::relay::parse_folder(&folder).unwrap();
    assert!(
        entries.iter().any(|e| e.name == "app" && e.dir && e.repo),
        "{folder}"
    );
}

#[gpui_kit::test]
fn a_device_that_stops_reading_is_dropped_without_delaying_another(cx: &mut TestAppContext) {
    let scratch = Scratch::new("relay-slow");
    let (view, cx) = hosting(&scratch, cx);
    let stalled = device(&scratch, "stalled", cx);
    let phone = device(&scratch, "phone", cx);
    attach(&stalled, &view, cx);
    attach(&phone, &view, cx);

    // From here `stalled` takes nothing. Each batch goes out once `phone`
    // has the one before, so `phone` is never far behind, whatever the
    // machine's speed; `stalled` falls further behind with each.
    for _ in 0..16 {
        window_request(&view, json!({"type": "flood"}), cx);
        for n in 0..50 {
            assert_eq!(expect(&phone, "event", cx)["record"]["n"], n);
        }
    }
    let deadline = Instant::now() + Duration::from_secs(20);
    while cx.update(|_, cx| get(cx).unwrap().connections()) != 1 {
        assert!(Instant::now() < deadline, "the stalled device was kept");
        cx.executor().advance_clock(Duration::from_millis(20));
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(2));
    }
    let incoming = stalled.incoming();
    let mut taken = 0;
    while incoming.recv_blocking().is_ok() {
        taken += 1;
    }
    assert!(taken < 16 * 50, "the stalled device got everything");
}

#[gpui_kit::test]
fn a_session_closing_or_the_host_stopping_detaches_its_devices(cx: &mut TestAppContext) {
    let scratch = Scratch::new("relay-detach");
    let (view, cx) = hosting(&scratch, cx);
    let phone = device(&scratch, "phone", cx);
    let second = agent(&scratch, "second", cx);
    attach(&phone, &second, cx);

    let closed = id(&second);
    close(second, cx);
    let detached = expect(&phone, "detached", cx);
    assert_eq!(detached["session"], closed);
    assert!(detached["reason"].as_str().is_some_and(|r| !r.is_empty()));

    attach(&phone, &view, cx);
    let port = cx.update(|_, cx| get(cx).unwrap().setting().port);
    cx.update(|_, cx| {
        set(
            gentle_core::remote_host::RemoteHost {
                enabled: false,
                ..on(port)
            },
            cx,
        )
    });
    // The last message reaches the device before the connection closes.
    let incoming = phone.incoming();
    let mut rest = Vec::new();
    while let Ok(message) = incoming.recv_blocking() {
        rest.push(message);
    }
    let last = rest.last().expect("nothing before the close");
    assert_eq!(
        (&last["type"], &last["session"]),
        (&json!("detached"), &json!(id(&view)))
    );
}

/// With no device attached, the window's own requests, events and dialog
/// answers go through the tab as before.
#[gpui_kit::test]
fn without_devices_the_tab_requests_and_answers_as_before(cx: &mut TestAppContext) {
    let scratch = Scratch::new("relay-none");
    let (view, cx) = hosting(&scratch, cx);
    assert_eq!(
        window_request(&view, json!({"type": "echo", "tag": "w"}), cx)["tag"],
        "w"
    );
    window_request(&view, json!({"type": "name", "tag": "Named"}), cx);
    assert_eq!(view.read_with(cx, |view, _| view.title()), "Named");
    window_request(&view, json!({"type": "ask", "tag": "q1"}), cx);
    assert!(view.read_with(cx, |view, _| view.needs_you()));
    dismiss_in_window(&view, cx);
    cx.run_until_parked();
    assert!(!view.read_with(cx, |view, _| view.needs_you()));
    let deadline = Instant::now() + Duration::from_secs(10);
    while read(&scratch, "agent", "extension_ui_response").is_empty() {
        assert!(
            Instant::now() < deadline,
            "the answer never reached the backend"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        read(&scratch, "agent", "extension_ui_response"),
        [json!({"type": "extension_ui_response", "id": "q1", "cancelled": true})]
    );
}

/// Every message the host sends `device` during `wait`, running the app.
fn drain(device: &Connection, cx: &mut VisualTestContext, wait: Duration) -> Vec<Value> {
    let incoming = device.incoming();
    let deadline = Instant::now() + wait;
    let mut got = Vec::new();
    while Instant::now() < deadline {
        while let Ok(message) = incoming.try_recv() {
            got.push(message);
        }
        cx.executor().advance_clock(Duration::from_millis(20));
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(5));
    }
    while let Ok(message) = incoming.try_recv() {
        got.push(message);
    }
    got
}

/// How many of `messages` say the question `id` was resolved.
fn resolved_count(messages: &[Value], id: &str) -> usize {
    messages
        .iter()
        .filter(|m| m["type"] == "resolved" && m["id"] == id)
        .count()
}

/// The public key of the device paired under `name`.
fn key_of(scratch: &Scratch, name: &str) -> String {
    Identity::load_or_create(&scratch.0.join(name))
        .unwrap()
        .public_key()
}

/// A connection the host authenticated but the app has not taken yet (the
/// UI thread busy), revoked meanwhile, is never served: nothing it sent
/// reaches the backend.
#[gpui_kit::test]
fn a_connection_revoked_before_the_app_takes_it_is_never_served(cx: &mut TestAppContext) {
    let scratch = Scratch::new("relay-revoke-race");
    let (view, cx) = hosting(&scratch, cx);
    let phone = device(&scratch, "phone", cx);
    let link = PairingLink::parse(&shown_link(cx)).unwrap();
    let identity = Identity::load_or_create(&scratch.0.join("phone")).unwrap();
    // The app is not run from here until after the revoke.
    let second = pi_rpc::remote::connect(&link.host, link.port, &link.fingerprint, &identity)
        .expect("the paired device connects again");
    second
        .send(&json!({"type": "attach", "session": id(&view)}))
        .unwrap();
    second
        .send(&json!({"type": "request", "session": id(&view), "id": "r",
            "command": {"type": "echo", "tag": "race"}}))
        .unwrap();
    std::thread::sleep(Duration::from_millis(500));
    let before = read(&scratch, "agent", "get_messages").len();
    cx.update(|_, cx| super::super::revoke(&key_of(&scratch, "phone"), cx));
    for _ in 0..50 {
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(20));
    }
    let echoes = read(&scratch, "agent", "echo");
    let attaches = read(&scratch, "agent", "get_messages").len() - before;
    drop(phone);
    assert!(
        echoes.is_empty() && attaches == 0,
        "after revoke: {} echo and {attaches} attach reached the backend: {echoes:?}",
        echoes.len()
    );
}

/// A revoked device's queued answer and request are not acted on; another
/// device is still served and can still answer.
#[gpui_kit::test]
fn a_revoked_device_s_queued_answer_is_dropped_and_another_still_answers(cx: &mut TestAppContext) {
    let scratch = Scratch::new("relay-revoke-answer");
    let (view, cx) = hosting(&scratch, cx);
    let phone = device(&scratch, "phone", cx);
    let tablet = device(&scratch, "tablet", cx);
    attach(&phone, &view, cx);
    attach(&tablet, &view, cx);
    window_request(&view, json!({"type": "ask", "tag": "q1"}), cx);
    expect(&phone, "event", cx);
    expect(&tablet, "event", cx);
    phone
        .send(&json!({"type": "answer", "session": id(&view), "id": "q1", "confirmed": true}))
        .unwrap();
    phone
        .send(&json!({"type": "request", "session": id(&view), "id": "r",
            "command": {"type": "echo", "tag": "late"}}))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while cx.update(|_, cx| get(cx).unwrap().relay.waiting()) < 2 {
        assert!(Instant::now() < deadline, "never arrived");
        std::thread::sleep(Duration::from_millis(5));
    }
    cx.update(|_, cx| super::super::revoke(&key_of(&scratch, "phone"), cx));
    let rest = drain(&tablet, cx, Duration::from_millis(800));
    assert!(read(&scratch, "agent", "extension_ui_response").is_empty());
    assert!(read(&scratch, "agent", "echo").is_empty());
    assert!(view.read_with(cx, |view, _| view.needs_you()));
    assert_eq!(resolved_count(&rest, "q1"), 0, "{rest:?}");
    assert_eq!(cx.update(|_, cx| get(cx).unwrap().connections()), 1);
    tablet
        .send(&json!({"type": "answer", "session": id(&view), "id": "q1", "confirmed": false}))
        .unwrap();
    assert_eq!(expect(&tablet, "resolved", cx)["id"], "q1");
}

/// Steers and follow-ups, odd spellings and non-text messages are refused
/// and reach nothing; a plain prompt that mentions a command does.
#[gpui_kit::test]
fn refused_commands_reach_no_backend_and_a_plain_prompt_does(cx: &mut TestAppContext) {
    let scratch = Scratch::new("relay-refusals");
    let (view, cx) = hosting(&scratch, cx);
    let phone = device(&scratch, "phone", cx);
    attach(&phone, &view, cx);
    let s = id(&view);
    for (n, (kind, message)) in [
        ("steer", json!("/gentle:desktop {}")),
        ("follow_up", json!("/gentle-ui:event {}")),
        ("prompt", json!("\u{a0}/GENTLE:DESKTOP {}")),
        ("prompt", json!("\u{feff}/Gentle-UI:Event {}")),
        ("prompt", json!("\u{3000}\u{2028}/gentle:desktop:2 {}")),
        ("follow_up", json!("\n\t/gentle-ui:event")),
        ("prompt", json!(42)),
        ("prompt", json!({"text": "hi"})),
        ("steer", json!(null)),
    ]
    .into_iter()
    .enumerate()
    {
        phone
            .send(
                &json!({"type": "request", "session": s, "id": format!("f{n}"),
                "command": {"type": kind, "message": message}}),
            )
            .unwrap();
        let error = expect(&phone, "error", cx);
        assert_eq!(error["id"], format!("f{n}"), "{error}");
    }
    for kind in ["EXTENSION_UI_RESPONSE", "\u{feff}extension_ui_response"] {
        phone
            .send(&json!({"type": "request", "session": s, "id": "x",
                "command": {"type": kind, "id": "q", "cancelled": true}}))
            .unwrap();
        expect(&phone, "error", cx);
    }
    let sent = read(&scratch, "agent", "prompt").len()
        + read(&scratch, "agent", "steer").len()
        + read(&scratch, "agent", "follow_up").len();
    assert_eq!(sent, 0);
    phone
        .send(&json!({"type": "request", "session": s, "id": "ok",
            "command": {"type": "prompt", "message": "please run /gentle:desktop later"}}))
        .unwrap();
    assert_eq!(expect(&phone, "response", cx)["id"], "ok");
    assert_eq!(read(&scratch, "agent", "prompt").len(), 1);
}

/// An expired question is resolved once, never again.
#[gpui_kit::test]
fn an_expired_question_is_resolved_exactly_once(cx: &mut TestAppContext) {
    let scratch = Scratch::new("relay-expire-once");
    let (view, cx) = hosting(&scratch, cx);
    let phone = device(&scratch, "phone", cx);
    attach(&phone, &view, cx);
    window_request(&view, json!({"type": "ask_timed", "tag": "q1"}), cx);
    let got = drain(&phone, cx, Duration::from_millis(1500));
    assert_eq!(resolved_count(&got, "q1"), 1, "{got:?}");
    assert!(!view.read_with(cx, |view, _| view.needs_you()));
}

/// A device that detaches while records flow gets nothing more from that
/// attachment after `detached`; attaching again gives the new snapshot,
/// then only the events written after it, in order.
#[gpui_kit::test]
fn a_device_detached_mid_traffic_gets_nothing_more_and_a_reattach_starts_afresh(
    cx: &mut TestAppContext,
) {
    let scratch = Scratch::new("relay-detach-live");
    let (view, cx) = hosting(&scratch, cx);
    let phone = device(&scratch, "phone", cx);
    attach(&phone, &view, cx);
    // 3.2 MB of events, more than a device may have unread: its forwarder
    // is still sending them when the device detaches.
    window_request(&view, json!({"type": "flood"}), cx);
    assert_eq!(expect(&phone, "event", cx)["record"]["n"], 0);
    let session = id(&view);
    phone
        .send(&json!({"type": "detach", "session": session}))
        .unwrap();
    phone
        .send(&json!({"type": "attach", "session": session}))
        .unwrap();
    let mut n = 1;
    loop {
        let message = next(&phone, cx);
        match message["type"].as_str() {
            Some("sessions") => {}
            Some("event") => {
                assert_eq!(message["record"]["n"], n, "{message}");
                n += 1;
            }
            Some("detached") => break,
            _ => panic!("before detached: {message}"),
        }
    }
    // Nothing of the old attachment comes after it: the snapshot is next.
    assert_eq!(expect(&phone, "snapshot", cx)["session"], session);
    window_request(&view, json!({"type": "ticks"}), cx);
    for n in 1..=5 {
        let event = expect(&phone, "event", cx);
        assert_eq!(event["record"], json!({"type": "tick", "n": n}), "{event}");
    }
    let rest = drain(&phone, cx, Duration::from_millis(500));
    assert!(rest.iter().all(|m| m["type"] == "sessions"), "{rest:?}");
}

/// Every message the host sends `device` until the connection closes,
/// running the app meanwhile.
fn until_closed(device: &Connection, cx: &mut VisualTestContext) -> Vec<Value> {
    let incoming = device.incoming();
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut got = Vec::new();
    loop {
        while let Ok(message) = incoming.try_recv() {
            got.push(message);
        }
        if incoming.is_closed() {
            return got;
        }
        assert!(
            Instant::now() < deadline,
            "the connection stayed open: {got:?}"
        );
        cx.executor().advance_clock(Duration::from_millis(20));
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The app reads the device list again for each connection it takes. When
/// that read fails, the device is told why and its connection closes,
/// nothing it sent served; once the list reads again the device is served,
/// whatever error the screen showed before.
#[gpui_kit::test]
fn a_connection_taken_while_the_device_list_cannot_be_read_is_refused_with_a_reason(
    cx: &mut TestAppContext,
) {
    let scratch = Scratch::new("relay-unreadable");
    let (view, cx) = hosting(&scratch, cx);
    let phone = device(&scratch, "phone", cx);
    let link = PairingLink::parse(&shown_link(cx)).unwrap();
    let identity = Identity::load_or_create(&scratch.0.join("phone")).unwrap();
    let list = scratch.0.join("remote").join("devices.json");
    let saved = std::fs::read(&list).unwrap();
    // Authenticated by the host; the app takes it once the list can't be
    // read.
    let second = pi_rpc::remote::connect(&link.host, link.port, &link.fingerprint, &identity)
        .expect("the paired device connects again");
    second
        .send(&json!({"type": "attach", "session": id(&view)}))
        .unwrap();
    std::thread::sleep(Duration::from_millis(500));
    std::fs::write(&list, b"not a device list").unwrap();
    let before = read(&scratch, "agent", "get_messages").len();
    let got = until_closed(&second, cx);
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0]["type"], "refused", "{got:?}");
    assert!(
        got[0]["reason"].as_str().is_some_and(|r| !r.is_empty()),
        "{got:?}"
    );
    assert_eq!(read(&scratch, "agent", "get_messages").len(), before);
    assert_eq!(cx.update(|_, cx| get(cx).unwrap().connections()), 1);

    std::fs::write(&list, &saved).unwrap();
    cx.update(|_, cx| {
        cx.global_mut::<super::super::Remote>().devices_error = Some("an earlier failure".into());
    });
    let third = pi_rpc::remote::connect(&link.host, link.port, &link.fingerprint, &identity)
        .expect("the paired device connects again");
    wait_until(cx, |remote| remote.connections() == 2);
    third.send(&json!({"type": "list"})).unwrap();
    expect(&third, "sessions", cx);
    drop(phone);
}

/// Revoking a device sends nothing to the backend on its behalf: a run
/// its prompt started is not aborted, and what it had queued (a request and
/// a shell command) is dropped. The window can still stop the run itself.
#[gpui_kit::test]
fn revoking_a_device_sends_nothing_for_it_and_leaves_its_run_to_the_window(
    cx: &mut TestAppContext,
) {
    let scratch = Scratch::new("relay-revoke-run");
    let (view, cx) = hosting(&scratch, cx);
    let phone = device(&scratch, "phone", cx);
    attach(&phone, &view, cx);
    let request = |id: &str, command: Value| json!({"type": "request", "session": self::id(&view), "id": id, "command": command});
    phone
        .send(&request("p", json!({"type": "prompt", "message": "go"})))
        .unwrap();
    let started = expect(&phone, "response", cx);
    assert_eq!(started["id"], "p");
    assert_eq!(started["record"]["data"]["disposition"], "started");
    // Both wait for the app, which is not run meanwhile.
    phone
        .send(&request("e", json!({"type": "echo", "tag": "late"})))
        .unwrap();
    phone
        .send(&request(
            "b",
            json!({"type": "bash", "command": "sleep 100"}),
        ))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while cx.update(|_, cx| get(cx).unwrap().relay.waiting()) < 2 {
        assert!(Instant::now() < deadline, "the requests never arrived");
        std::thread::sleep(Duration::from_millis(5));
    }

    cx.update(|_, cx| super::super::revoke(&key_of(&scratch, "phone"), cx));
    for _ in 0..50 {
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(20));
    }
    for kind in ["abort", "abort_bash", "echo", "bash"] {
        let sent = read(&scratch, "agent", kind);
        assert!(
            sent.is_empty(),
            "after revoke: {kind} reached the backend: {sent:?}"
        );
    }
    assert_eq!(cx.update(|_, cx| get(cx).unwrap().connections()), 0);

    window_request(&view, json!({"type": "abort"}), cx);
    assert_eq!(read(&scratch, "agent", "abort").len(), 1);
}

/// A timed question whose run is aborted is resolved once: its timeout
/// passing afterwards resolves nothing again.
#[gpui_kit::test]
fn a_timed_question_whose_run_is_aborted_is_resolved_once(cx: &mut TestAppContext) {
    let scratch = Scratch::new("relay-abort-expire");
    let (view, cx) = hosting(&scratch, cx);
    let phone = device(&scratch, "phone", cx);
    attach(&phone, &view, cx);
    window_request(&view, json!({"type": "ask_timed", "tag": "q2"}), cx);
    window_request(&view, json!({"type": "abort_run"}), cx);
    let got = drain(&phone, cx, Duration::from_millis(1500));
    assert_eq!(resolved_count(&got, "q2"), 1, "resolved count: {got:?}");
}
