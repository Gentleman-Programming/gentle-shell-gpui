use gpui_kit::TestAppContext;
use pi_rpc::remote::dictation::{
    CatalogEntry, DictationSettings, DictationStatus, DownloadStatus, EngineState,
};
use pi_rpc::remote::relay as wire;
use serde_json::{Value, json};

use super::get;
use crate::features::remote;

/// This machine's server says `message`; whether the app took it (as
/// dictation's or as Remote access's).
fn hear(message: Value, cx: &mut TestAppContext) -> bool {
    cx.update(|cx| remote::heard_from_this_machine(&message, cx))
}

fn status(installed: &[&str], download: Option<&str>) -> DictationStatus {
    DictationStatus {
        settings: DictationSettings {
            model: Some("whisper-base-q5_k_m".into()),
            ..DictationSettings::default()
        },
        state: EngineState::Loaded,
        installed: installed.iter().map(|id| id.to_string()).collect(),
        download: download.map(|target| DownloadStatus {
            target: target.into(),
            done: 1,
            total: 2,
        }),
        ..DictationStatus::default()
    }
}

fn devices_error(cx: &mut TestAppContext) -> Option<String> {
    cx.update(|cx| remote::get(cx)?.devices_error().map(str::to_string))
}

fn dictation_error(cx: &mut TestAppContext) -> Option<String> {
    cx.update(|cx| get(cx)?.error().map(str::to_string))
}

#[gpui::test]
fn every_dictation_message_is_the_whole_state_and_the_catalog_is_kept(cx: &mut TestAppContext) {
    cx.update(|cx| remote::load(None, None, false, cx));
    assert!(hear(wire::dictation_status(&status(&[], None)), cx));
    let entry = CatalogEntry {
        id: "whisper-base-q5_k_m".into(),
        label: "Whisper base".into(),
        bytes: 63_786_048,
        wer_centi: 519,
        languages: vec!["en".into()],
        license: "mit".into(),
    };
    assert!(hear(
        wire::dictation_catalog(std::slice::from_ref(&entry)),
        cx
    ));
    // A later push replaces what was known, field for field.
    let next = DictationStatus {
        state: EngineState::Failed("the GPU ran out of memory".into()),
        ..status(&["whisper-base-q5_k_m"], None)
    };
    assert!(hear(wire::dictation_status(&next), cx));
    cx.update(|cx| {
        let dictation = get(cx).unwrap();
        assert_eq!(dictation.status(), Some(&next));
        assert_eq!(dictation.catalog(), [entry]);
    });
    // The server went: nothing is known of it until it answers again.
    cx.update(remote::this_machine_lost);
    cx.update(|cx| assert_eq!(get(cx).unwrap().status(), None));
}

#[gpui::test]
fn a_refusal_of_a_dictation_request_never_shows_under_paired_devices(cx: &mut TestAppContext) {
    cx.update(|cx| remote::load(None, None, false, cx));
    let refused = json!({
        "type": "error",
        "id": "dictation:delete",
        "message": "Whisper base is loaded; unload it first",
    });
    assert!(hear(refused, cx));
    assert_eq!(
        dictation_error(cx).as_deref(),
        Some("Whisper base is loaded; unload it first")
    );
    assert_eq!(devices_error(cx), None);
    // With nothing of dictation under way, an error without an id is still
    // Remote access's.
    assert!(hear(
        json!({"type": "error", "message": "could not revoke"}),
        cx
    ));
    assert_eq!(devices_error(cx).as_deref(), Some("could not revoke"));
    assert_eq!(
        dictation_error(cx).as_deref(),
        Some("Whisper base is loaded; unload it first")
    );
}

#[gpui::test]
fn a_failed_download_without_an_id_is_dictation_s_while_one_runs(cx: &mut TestAppContext) {
    cx.update(|cx| remote::load(None, None, false, cx));
    assert!(hear(
        wire::dictation_status(&status(&[], Some("whisper-small-q5_k_m"))),
        cx
    ));
    assert!(hear(
        json!({"type": "error", "message": "could not download Whisper small: timed out"}),
        cx
    ));
    assert_eq!(
        dictation_error(cx).as_deref(),
        Some("could not download Whisper small: timed out")
    );
    assert_eq!(devices_error(cx), None);
}

/// What the page sends reaches this machine's server as the relay's
/// `dictation` shapes, each with an id of its own; a model asked for is
/// waited for until a status lists it as downloaded.
#[cfg(unix)]
#[gpui::test]
fn the_page_s_requests_reach_the_server_with_dictation_ids(cx: &mut TestAppContext) {
    use std::io::BufRead as _;
    use std::time::Duration;

    cx.update(|cx| remote::load(None, None, false, cx));
    let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
    let connection = pi_rpc::remote::Connection::plain(
        pi_rpc::remote::Stream::Unix(ours),
        "this machine".into(),
    )
    .unwrap();
    let (sent, received) = std::sync::mpsc::channel::<Value>();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(theirs).lines() {
            let Ok(line) = line else { break };
            if let Ok(message) = serde_json::from_str(&line) {
                let _ = sent.send(message);
            }
        }
    });
    cx.update(|cx| remote::serve_this_machine(connection, Vec::new(), cx));
    let next = || {
        received
            .recv_timeout(Duration::from_secs(10))
            .expect("a message to the server")
    };

    cx.update(super::refresh);
    assert_eq!(
        next(),
        json!({"type": "dictation", "id": "dictation:status"})
    );
    assert_eq!(
        next(),
        json!({"type": "dictation", "action": "catalog", "id": "dictation:catalog"})
    );
    cx.update(|cx| super::change(json!({"unloadAfter": "10m"}), cx));
    assert_eq!(
        next(),
        json!({"type": "dictation", "settings": {"unloadAfter": "10m"}, "id": "dictation:change"})
    );
    cx.update(super::preload);
    assert_eq!(
        next(),
        json!({"type": "dictation", "action": "preload", "id": "dictation:preload"})
    );
    cx.update(super::unload);
    assert_eq!(
        next(),
        json!({"type": "dictation", "action": "unload", "id": "dictation:unload"})
    );
    cx.update(|cx| super::delete("whisper-base-q5_k_m", cx));
    assert_eq!(
        next(),
        json!({"type": "dictation", "action": "delete", "model": "whisper-base-q5_k_m",
            "id": "dictation:delete"})
    );
    cx.update(super::find_devices);
    assert_eq!(
        next(),
        json!({"type": "dictation", "action": "devices", "id": "dictation:devices"})
    );
    cx.update(|cx| assert!(get(cx).unwrap().devices_asked()));

    cx.update(|cx| super::download("whisper-small-q5_k_m", cx));
    assert_eq!(
        next(),
        json!({"type": "dictation", "action": "download", "model": "whisper-small-q5_k_m",
            "id": "dictation:download"})
    );
    cx.update(|cx| assert!(get(cx).unwrap().requested("whisper-small-q5_k_m")));
    // Still waiting behind the engine's download.
    assert!(hear(
        wire::dictation_status(&status(&[], Some("native"))),
        cx
    ));
    cx.update(|cx| assert!(get(cx).unwrap().requested("whisper-small-q5_k_m")));
    assert!(hear(
        wire::dictation_status(&status(&["whisper-small-q5_k_m"], None)),
        cx
    ));
    cx.update(|cx| assert!(!get(cx).unwrap().requested("whisper-small-q5_k_m")));

    cx.update(|cx| super::download("whisper-base-q5_k_m", cx));
    let _ = next();
    cx.update(super::cancel);
    assert_eq!(
        next(),
        json!({"type": "dictation", "action": "cancel", "id": "dictation:cancel"})
    );
    cx.update(|cx| {
        let dictation = get(cx).unwrap();
        assert!(!dictation.requested("whisper-base-q5_k_m"));
        assert_eq!(dictation.error(), None);
    });
    // What Cancel stopped answers without an id: dictation's, not Remote
    // access's.
    assert!(hear(
        json!({"type": "error", "message": "the download was cancelled"}),
        cx
    ));
    assert_eq!(devices_error(cx), None);
}

/// Not connected, a request says why instead of vanishing.
#[gpui::test]
fn a_request_while_the_server_is_away_says_why(cx: &mut TestAppContext) {
    cx.update(|cx| remote::load(None, None, false, cx));
    cx.update(|cx| super::download("whisper-base-q5_k_m", cx));
    cx.update(|cx| {
        let dictation = get(cx).unwrap();
        assert_eq!(
            dictation.error(),
            Some("this machine's gentle-shell-server isn't connected")
        );
        assert!(!dictation.requested("whisper-base-q5_k_m"));
    });
}
