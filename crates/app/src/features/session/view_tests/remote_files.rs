//! Files dropped on a remote tab: their bytes go to the machine running the
//! session through `save_file`, and the host path comes back to attach.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use pi_rpc::remote::relay;
use serde_json::{Value, json};

use super::super::SessionView;
use super::super::attachments::{self, RemoteError};
use super::remote_profiles::Played;
use super::*;

const HOST_PATH: &str = "/srv/gentle/uploads/7/abc/report.pdf";

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "gs-remote-drop-{tag}-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn remote_tab(
    cwd: PathBuf,
    cx: &mut TestAppContext,
) -> (Entity<SessionView>, &mut VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    let mut built = None;
    let (_root, cx) = cx.add_window_view(|window, cx| {
        let tab = cx.new(|cx| {
            let at = crate::features::remote::SessionRef {
                machine: "ssh://me@studio".into(),
                machine_name: "studio".into(),
                session: "7".into(),
                title: "agent".into(),
            };
            let mut view = SessionView::new_remote(cwd, at, window, cx);
            view.backend.started = true;
            view
        });
        built = Some(tab.clone());
        gpui_kit::base::Root::new(tab, window, cx)
    });
    (built.expect("the remote tab was built"), cx)
}

fn wait_until(
    cx: &mut VisualTestContext,
    what: &str,
    mut done: impl FnMut(&mut VisualTestContext) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done(cx) {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        cx.executor().advance_clock(Duration::from_millis(20));
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn relay_response(message: &Value, command: &str, data: Value, error: Option<&str>) -> Value {
    let mut record = json!({
        "type": "response",
        "command": command,
        "success": error.is_none(),
        "data": data,
    });
    if let Some(error) = error {
        record["error"] = json!(error);
    }
    relay::response(
        message["session"].as_str().unwrap_or("7"),
        message["id"].as_str().unwrap_or_default(),
        record,
    )
}

fn snapshot_for(message: &Value) -> Value {
    relay::snapshot(
        message["session"].as_str().unwrap_or("7"),
        json!([]),
        json!({}),
        Vec::new(),
    )
}

/// Answer attach with an empty snapshot, a `save_file` with `host_path`, and
/// a prompt as handled.
fn answer_requests(host_path: &str, message: &Value) -> Vec<Value> {
    match message["type"].as_str() {
        Some("attach") => return vec![snapshot_for(message)],
        Some("request") => {}
        _ => return Vec::new(),
    }
    match message["command"]["type"].as_str() {
        Some("save_file") => vec![relay_response(
            message,
            "save_file",
            json!({"path": host_path}),
            None,
        )],
        Some(kind @ ("prompt" | "steer")) => vec![relay_response(
            message,
            kind,
            json!({"disposition": "handled"}),
            None,
        )],
        _ => Vec::new(),
    }
}

fn prompt_request(played: &Played) -> &Value {
    played
        .sent
        .iter()
        .rev()
        .find(|message| message["type"] == "request" && message["command"]["type"] == "prompt")
        .expect("a prompt request reached the host")
}

/// S1, S3, S6, S9: a file dropped on a remote tab is sent as `save_file`
/// with its bytes; the returned absolute host path is attached, marked with
/// the machine, and the prompt names that path, never the local one.
#[gpui::test]
fn dropping_a_file_on_a_remote_tab_uploads_it_and_attaches_the_host_path(cx: &mut TestAppContext) {
    let dir = temp_dir("upload");
    let report = dir.join("report.pdf");
    std::fs::write(&report, b"remote bytes").unwrap();

    let (view, cx) = remote_tab(dir.clone(), cx);
    let mut played = Played::attach(&view, cx);
    view.update_in(cx, |view, window, cx| {
        view.attach_paths(vec![report.clone()], window, cx)
    });
    let done_view = view.clone();
    played.play(
        &view,
        cx,
        &|message| answer_requests(HOST_PATH, message),
        move |_, cx| done_view.read_with(cx, |view, _| view.files.len() == 1),
    );

    let request = played
        .sent
        .iter()
        .find(|message| message["type"] == "request" && message["command"]["type"] == "save_file")
        .expect("the file was uploaded");
    assert_eq!(request["session"], "7");
    assert_eq!(
        request["command"],
        json!({
            "type": "save_file",
            "name": "report.pdf",
            "data": STANDARD.encode(b"remote bytes"),
        })
    );

    let files = view.read_with(cx, |view, _| view.files.clone());
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].name, "report.pdf");
    assert_eq!(files[0].path, PathBuf::from(HOST_PATH));
    assert_eq!(files[0].bytes, 12);
    assert_eq!(files[0].remote.as_deref(), Some("studio"));
    let tip = cx.update(|_, cx| attachments::attachment_tip(&files[0], cx));
    assert_eq!(tip, format!("{HOST_PATH} (12 B) · on studio"));

    let message = view.read_with(cx, |view, _| view.prompt_message("look", &view.files));
    assert_eq!(
        message,
        format!("look\n\nAttached files:\n- {HOST_PATH} (on studio)")
    );
    assert!(
        !message.contains(dir.to_str().unwrap()),
        "the local path was not named: {message:?}"
    );

    type_text(&view, cx, "look");
    press_enter(&view, cx);
    let done_view = view.clone();
    played.play(
        &view,
        cx,
        &|message| answer_requests(HOST_PATH, message),
        move |played, cx| {
            played.sent.iter().any(|message| {
                message["type"] == "request" && message["command"]["type"] == "prompt"
            }) && done_view.read_with(cx, |view, _| view.files.is_empty())
        },
    );
    let prompt = prompt_request(&played);
    assert_eq!(
        prompt["command"]["message"],
        format!("look\n\nAttached files:\n- {HOST_PATH} (on studio)")
    );
    assert!(
        !prompt["command"]["message"]
            .as_str()
            .unwrap()
            .contains(dir.to_str().unwrap()),
        "never the local path to a remote agent"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// S4: a file over 15 MB dropped on a remote tab is refused before any
/// upload: nothing attaches, a warning shows, and the prompt has no local path.
#[gpui::test]
fn an_oversized_file_on_a_remote_tab_attaches_nothing(cx: &mut TestAppContext) {
    let dir = temp_dir("too-large");
    let big = dir.join("huge.bin");
    let file = std::fs::File::create(&big).unwrap();
    file.set_len(15 * 1024 * 1024 + 1).unwrap();
    drop(file);

    let (view, cx) = remote_tab(dir.clone(), cx);
    let mut played = Played::attach(&view, cx);
    view.update_in(cx, |view, window, cx| {
        view.attach_paths(vec![big.clone()], window, cx)
    });
    let done_view = view.clone();
    played.play(
        &view,
        cx,
        &|message| answer_requests(HOST_PATH, message),
        move |_, cx| warnings(cx) >= 1 && done_view.read_with(cx, |view, _| view.files.is_empty()),
    );
    assert_eq!(warnings(cx), 1);
    assert!(
        played.sent.iter().all(|message| {
            !(message["type"] == "request" && message["command"]["type"] == "save_file")
        }),
        "an oversized file is never uploaded"
    );

    type_text(&view, cx, "look");
    press_enter(&view, cx);
    let done_view = view.clone();
    played.play(
        &view,
        cx,
        &|message| answer_requests(HOST_PATH, message),
        move |played, cx| {
            played.sent.iter().any(|message| {
                message["type"] == "request" && message["command"]["type"] == "prompt"
            }) && done_view.read_with(cx, |view, _| view.files.is_empty())
        },
    );
    let prompt = prompt_request(&played);
    assert_eq!(prompt["command"]["message"], "look");
    assert!(
        !prompt["command"]["message"]
            .as_str()
            .unwrap()
            .contains(dir.to_str().unwrap())
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// S5: a host that refuses the upload attaches nothing and warns; the next
/// prompt carries only what was typed, never the local path.
#[gpui::test]
fn a_refused_upload_attaches_nothing_and_never_falls_back(cx: &mut TestAppContext) {
    let dir = temp_dir("refused");
    let report = dir.join("report.pdf");
    std::fs::write(&report, b"%PDF-1.7\n").unwrap();

    let (view, cx) = remote_tab(dir.clone(), cx);
    let mut played = Played::attach(&view, cx);
    let refused = |message: &Value| {
        if message["type"] == "attach" {
            vec![snapshot_for(message)]
        } else if message["type"] == "request" && message["command"]["type"] == "save_file" {
            vec![relay_response(
                message,
                "save_file",
                Value::Null,
                Some("the file is larger than 15 MB"),
            )]
        } else if message["type"] == "request" && message["command"]["type"] == "prompt" {
            vec![relay_response(
                message,
                "prompt",
                json!({"disposition": "handled"}),
                None,
            )]
        } else {
            Vec::new()
        }
    };
    view.update_in(cx, |view, window, cx| {
        view.attach_paths(vec![report.clone()], window, cx)
    });
    let done_view = view.clone();
    played.play(&view, cx, &refused, move |_, cx| {
        warnings(cx) >= 1 && done_view.read_with(cx, |view, _| view.files.is_empty())
    });
    assert_eq!(warnings(cx), 1);
    assert!(
        view.read_with(cx, |view, _| view.files.is_empty()),
        "a refused file leaves nothing attached"
    );

    type_text(&view, cx, "look");
    press_enter(&view, cx);
    let done_view = view.clone();
    played.play(&view, cx, &refused, move |played, cx| {
        played
            .sent
            .iter()
            .any(|message| message["type"] == "request" && message["command"]["type"] == "prompt")
            && done_view.read_with(cx, |view, _| view.files.is_empty())
    });
    let prompt = prompt_request(&played);
    assert_eq!(prompt["command"]["message"], "look");
    assert!(
        !prompt["command"]["message"]
            .as_str()
            .unwrap()
            .contains(dir.to_str().unwrap()),
        "the local path is never sent as a fallback"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// S7: a folder dropped on a remote tab is refused as it is locally, with
/// no upload and no attachment.
#[gpui::test]
fn a_folder_on_a_remote_tab_stays_rejected(cx: &mut TestAppContext) {
    let dir = temp_dir("folder");
    let folder = dir.join("notes");
    std::fs::create_dir_all(&folder).unwrap();

    let (view, cx) = remote_tab(dir.clone(), cx);
    let mut played = Played::attach(&view, cx);
    view.update_in(cx, |view, window, cx| {
        view.attach_paths(vec![folder.clone()], window, cx)
    });
    let done_view = view.clone();
    played.play(
        &view,
        cx,
        &|message| answer_requests(HOST_PATH, message),
        move |_, cx| warnings(cx) >= 1 && done_view.read_with(cx, |view, _| view.files.is_empty()),
    );
    assert!(
        played.sent.iter().all(|message| {
            !(message["type"] == "request" && message["command"]["type"] == "save_file")
        }),
        "a folder is never uploaded"
    );
    assert!(view.read_with(cx, |view, _| view.files.is_empty()));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// S1/S2: a local tab still attaches a dropped file by its local path, with
/// no upload and the same prompt block as before.
#[gpui::test]
fn a_local_tab_still_attaches_the_local_path(cx: &mut TestAppContext) {
    let dir = temp_dir("local");
    let workspace = dir.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let report = dir.join("report.pdf");
    std::fs::write(&report, b"%PDF-1.7\n").unwrap();

    let (view, cx) = tab_in(cx, workspace);
    view.update_in(cx, |view, window, cx| {
        view.attach_paths(vec![report.clone()], window, cx)
    });
    let done_view = view.clone();
    wait_until(cx, "the local attachment", move |cx| {
        done_view.read_with(cx, |view, _| view.files.len() == 1)
    });
    let files = view.read_with(cx, |view, _| view.files.clone());
    assert_eq!(files[0].path, report);
    assert_eq!(files[0].remote, None);
    assert_eq!(
        view.read_with(cx, |view, _| view.prompt_message("look", &view.files)),
        format!("look\n\nAttached files:\n- {}", report.display())
    );
    let tip = cx.update(|_, cx| attachments::attachment_tip(&files[0], cx));
    assert_eq!(tip, format!("{} (9 B)", report.display()));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Localized upload errors: the catalog has the Spanish text, no voseo.
#[gpui::test]
fn remote_upload_errors_are_localized(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::shared::language::use_for_test("es", cx);
        let too_large = RemoteError::TooLarge {
            name: "huge.bin".into(),
        };
        assert_eq!(
            too_large.warning(cx, "studio"),
            "huge.bin no cabe: los archivos subidos a studio pueden pesar hasta 15 MB."
        );
        let failed = RemoteError::Failed {
            name: "report.pdf".into(),
            error: "the file is larger than 15 MB".into(),
        };
        assert_eq!(
            failed.warning(cx, "studio"),
            "No se pudo subir report.pdf a studio: the file is larger than 15 MB."
        );
        let disconnected = RemoteError::NotConnected {
            name: "report.pdf".into(),
        };
        assert_eq!(
            disconnected.warning(cx, "studio"),
            "No se pudo subir report.pdf a studio: no hay conexión con la máquina."
        );
    });
}

/// S4 boundary: exactly 15 MB is accepted and uploaded.
#[gpui::test]
fn exactly_15_mb_on_a_remote_tab_is_uploaded(cx: &mut TestAppContext) {
    let dir = temp_dir("exact-limit");
    let edge = dir.join("edge.bin");
    let file = std::fs::File::create(&edge).unwrap();
    file.set_len(15 * 1024 * 1024).unwrap();
    drop(file);

    let (view, cx) = remote_tab(dir.clone(), cx);
    let mut played = Played::attach(&view, cx);
    view.update_in(cx, |view, window, cx| {
        view.attach_paths(vec![edge.clone()], window, cx)
    });
    let done_view = view.clone();
    played.play(
        &view,
        cx,
        &|message| answer_requests(HOST_PATH, message),
        move |_, cx| done_view.read_with(cx, |view, _| view.files.len() == 1),
    );
    assert_eq!(warnings(cx), 0, "no warning for a file at the limit");
    let files = view.read_with(cx, |view, _| view.files.clone());
    assert_eq!(files[0].bytes, 15 * 1024 * 1024);
    assert_eq!(files[0].path, PathBuf::from(HOST_PATH));
    assert_eq!(files[0].remote.as_deref(), Some("studio"));
    let request = played
        .sent
        .iter()
        .find(|m| m["type"] == "request" && m["command"]["type"] == "save_file")
        .expect("it was uploaded");
    let sent = STANDARD
        .decode(request["command"]["data"].as_str().unwrap())
        .unwrap();
    assert_eq!(sent.len(), 15 * 1024 * 1024);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// S1/S2: the host 15 MB limit does not reach a local tab.
#[gpui::test]
fn a_16_mb_file_on_a_local_tab_still_attaches(cx: &mut TestAppContext) {
    let dir = temp_dir("local-big");
    let workspace = dir.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let big = workspace.join("big.bin");
    let file = std::fs::File::create(&big).unwrap();
    file.set_len(16 * 1024 * 1024).unwrap();
    drop(file);

    let (view, cx) = tab_in(cx, workspace.clone());
    view.update_in(cx, |view, window, cx| {
        view.attach_paths(vec![big.clone()], window, cx)
    });
    let done_view = view.clone();
    wait_until(cx, "the local attachment", move |cx| {
        done_view.read_with(cx, |view, _| view.files.len() == 1)
    });
    let files = view.read_with(cx, |view, _| view.files.clone());
    assert_eq!(files[0].path, big);
    assert_eq!(files[0].remote, None);
    assert_eq!(
        view.read_with(cx, |view, _| view.prompt_message("look", &view.files)),
        "look\n\nAttached files:\n- big.bin"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// S5: a success answering no path attaches nothing and warns.
#[gpui::test]
fn a_save_file_without_a_path_attaches_nothing(cx: &mut TestAppContext) {
    let dir = temp_dir("no-path");
    let report = dir.join("report.pdf");
    std::fs::write(&report, b"%PDF-1.7\n").unwrap();

    let (view, cx) = remote_tab(dir.clone(), cx);
    let mut played = Played::attach(&view, cx);
    view.update_in(cx, |view, window, cx| {
        view.attach_paths(vec![report.clone()], window, cx)
    });
    let done_view = view.clone();
    played.play(
        &view,
        cx,
        &|message| {
            if message["type"] == "request" && message["command"]["type"] == "save_file" {
                vec![relay_response(message, "save_file", json!({}), None)]
            } else {
                answer_requests(HOST_PATH, message)
            }
        },
        move |_, cx| warnings(cx) >= 1 && done_view.read_with(cx, |view, _| view.files.is_empty()),
    );
    assert!(view.read_with(cx, |view, _| view.files.is_empty()));
    assert_eq!(
        view.read_with(cx, |view, _| view.prompt_message("look", &view.files)),
        "look"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// S5: a remote tab with no connection to its machine uploads nothing,
/// attaches nothing, warns, and never names the local path.
#[gpui::test]
fn a_disconnected_remote_tab_attaches_nothing(cx: &mut TestAppContext) {
    let dir = temp_dir("disconnected");
    let report = dir.join("report.pdf");
    std::fs::write(&report, b"%PDF-1.7\n").unwrap();

    let (view, cx) = remote_tab(dir.clone(), cx);
    view.update_in(cx, |view, window, cx| {
        view.attach_paths(vec![report.clone()], window, cx)
    });
    let done_view = view.clone();
    wait_until(cx, "the disconnected warning", move |cx| {
        warnings(cx) >= 1 && done_view.read_with(cx, |view, _| view.files.is_empty())
    });
    assert!(view.read_with(cx, |view, _| view.files.is_empty()));
    let message = view.read_with(cx, |view, _| view.prompt_message("look", &view.files));
    assert_eq!(message, "look");
    assert!(!message.contains(dir.to_str().unwrap()));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// S7/S1: dropping a folder beside a file on a remote tab uploads the
/// file, refuses the folder, and shows one warning.
#[gpui::test]
fn a_folder_beside_a_file_on_a_remote_tab(cx: &mut TestAppContext) {
    let dir = temp_dir("mixed");
    let report = dir.join("report.pdf");
    std::fs::write(&report, b"remote bytes").unwrap();
    let folder = dir.join("notes");
    std::fs::create_dir_all(&folder).unwrap();

    let (view, cx) = remote_tab(dir.clone(), cx);
    let mut played = Played::attach(&view, cx);
    view.update_in(cx, |view, window, cx| {
        view.attach_paths(vec![folder.clone(), report.clone()], window, cx)
    });
    let done_view = view.clone();
    played.play(
        &view,
        cx,
        &|message| answer_requests(HOST_PATH, message),
        move |_, cx| warnings(cx) >= 1 && done_view.read_with(cx, |view, _| view.files.len() == 1),
    );
    assert_eq!(warnings(cx), 1, "one warning for the folder");
    let files = view.read_with(cx, |view, _| view.files.clone());
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path, PathBuf::from(HOST_PATH));
    assert_eq!(files[0].remote.as_deref(), Some("studio"));
    let uploads = played
        .sent
        .iter()
        .filter(|m| m["type"] == "request" && m["command"]["type"] == "save_file")
        .count();
    assert_eq!(uploads, 1, "only the file was uploaded");
    std::fs::remove_dir_all(&dir).unwrap();
}
