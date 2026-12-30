//! The vault passphrase prompt in a real tab: a masked field only for this
//! tab's own `unlock_vault` and the nonce the session announced for it;
//! anything else claiming the marker is answered `cancelled` and never
//! shown. The tab's backend is a stand-in that writes every line it reads to
//! a file, so what the tab answered is read back from there.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::{Entity, Focusable as _, TestAppContext, VisualTestContext};
use pi_rpc::desktop_rpc::{PROMPT_COMMAND, SCHEMA, WIDGET_KEY};
use pi_rpc::{Incoming, PiProcess, Record, UiMethod, UiRequest, parse_record};
use serde_json::{Value, json};

use super::SessionView;
use super::state::{BackendStatus, Link};

const NONCE: &str = "0123456789abcdef0123456789abcdef";
const SECRET: &str = "correct horse battery staple";

fn widget(record: Value) -> UiRequest {
    UiRequest {
        id: "ui-1".into(),
        timeout: None,
        method: UiMethod::SetWidget {
            key: WIDGET_KEY.into(),
            lines: Some(vec![record.to_string()]),
            placement: None,
        },
    }
}

fn response(request_id: &str, data: Value) -> UiRequest {
    widget(json!({
        "schema": SCHEMA, "kind": "response", "requestId": request_id, "ok": true, "data": data,
    }))
}

/// A dialog request as the session writes it.
fn dialog(record: Value) -> UiRequest {
    let mut record = record;
    record["type"] = json!("extension_ui_request");
    match parse_record(record.to_string().as_bytes()).unwrap() {
        Record::Ui(request) => request,
        other => panic!("not a UI request: {other:?}"),
    }
}

fn prompt(id: &str, title: &str) -> UiRequest {
    dialog(json!({"id": id, "method": "input", "title": title,
        "placeholder": "Engram vault passphrase"}))
}

fn marked(nonce: &str) -> String {
    format!("{}{nonce}", pi_rpc::VAULT_PASSPHRASE_TITLE)
}

/// A backend that writes every line it reads to `log` and says nothing.
fn recorder(log: &Path) -> Arc<PiProcess> {
    #[cfg(windows)]
    let (program, args) = (
        "powershell",
        vec![
            "-NoProfile".to_string(),
            "-NonInteractive".into(),
            "-Command".into(),
            // One writer that lets the test read the file meanwhile: a
            // write per line (`Add-Content`) fails while it is being read.
            format!(
                "$f = [System.IO.FileStream]::new('{}', 'Append', 'Write', 'ReadWrite'); \
                 $w = [System.IO.StreamWriter]::new($f); $w.AutoFlush = $true; \
                 $input | ForEach-Object {{ $w.WriteLine($_) }}",
                log.display()
            ),
        ],
    );
    #[cfg(not(windows))]
    let (program, args) = (
        "/bin/sh",
        vec![
            "-c".to_string(),
            r#"while IFS= read -r line; do printf '%s\n' "$line" >> "$1"; done"#.into(),
            "sh".into(),
            log.to_string_lossy().into_owned(),
        ],
    );
    let spec = pi_rpc::LaunchSpec {
        program: program.into(),
        args,
        cwd: log.parent().unwrap().to_path_buf(),
        env: Vec::new(),
        launcher: program.into(),
        bundled: None,
    };
    PiProcess::spawn(&spec).expect("spawn the recorder").0
}

/// What the backend read, as JSON.
fn written(log: &Path) -> Vec<Value> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

/// The dialog answers the backend read once `count` of them arrived.
fn answers(log: &Path, count: usize) -> Vec<Value> {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let answers: Vec<Value> = written(log)
            .into_iter()
            .filter(|line| line["type"] == "extension_ui_response")
            .collect();
        if answers.len() >= count {
            return answers;
        }
        assert!(Instant::now() < deadline, "the backend read {answers:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

struct Tab<'a> {
    view: Entity<SessionView>,
    cx: &'a mut VisualTestContext,
    log: PathBuf,
    process: Arc<PiProcess>,
    seq: u64,
}

impl Drop for Tab<'_> {
    fn drop(&mut self) {
        self.process.shutdown(Duration::ZERO);
        let _ = std::fs::remove_dir_all(self.log.parent().unwrap());
    }
}

/// A tab whose channel offers the vault, which it read as locked, on a
/// recorder backend.
fn tab(cx: &mut TestAppContext) -> Tab<'_> {
    cx.executor().allow_parking();
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    static STARTED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = STARTED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("gs-vault-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let log = dir.join("read.jsonl");
    let process = recorder(&log);
    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut view = SessionView::new(std::env::temp_dir(), None, window, cx, false);
        view.backend.started = true;
        view.usage.context_test_ready = true;
        view.usage.context_stats_received = true;
        view
    });
    let link = process.clone();
    view.update(cx, |view, _| {
        view.backend.status = BackendStatus::Ready(Link::Local(link));
        let desktop = &mut view.desktop;
        let probe = desktop.ready(true).sends.remove(0);
        let snapshot = desktop
            .ui(&response(
                probe.request.request_id(),
                json!({
                    "schema": SCHEMA, "command": PROMPT_COMMAND, "widget": WIDGET_KEY,
                    "methods": ["capabilities", "get_snapshot", "get_vault_state",
                        "unlock_vault", "set_vault_grant", "lock_vault"],
                    "events": ["vault_state_changed", "vault_passphrase_requested"],
                }),
            ))
            .sends
            .remove(0);
        desktop.ui(&response(
            snapshot.request.request_id(),
            json!({"schema": SCHEMA, "sequence": 1, "state": {}}),
        ));
        let read = desktop.vault_pump().sends.remove(0);
        desktop.vault_apply_decoded(pi_rpc::desktop_rpc::decode_widget(&response(
            read.request.request_id(),
            json!({"exists": true, "unlocked": false, "entries": []}),
        )));
        assert!(desktop.vault().state().is_some());
    });
    Tab {
        view,
        cx,
        log,
        process,
        seq: 1,
    }
}

impl Tab<'_> {
    /// This tab asks to unlock: `unlock_vault` goes on the wire.
    fn unlock(&mut self) {
        self.view.update(self.cx, |view, _| {
            assert!(view.desktop.vault_mut().unlock());
            let sent = view.desktop.vault_pump().sends;
            assert_eq!(sent.len(), 1);
            assert_eq!(
                sent[0].request.method(),
                pi_rpc::desktop_rpc::DesktopMethod::UnlockVault
            );
        });
    }

    /// This tab asks to unlock as the card does: sent, its timer armed.
    fn unlock_sent(&mut self) {
        self.view.update(self.cx, |view, cx| view.unlock_vault(cx));
        self.cx.run_until_parked();
        assert!(self.unlocking());
    }

    fn unlocking(&mut self) -> bool {
        self.view
            .read_with(self.cx, |view, _| view.desktop.vault().unlocking())
    }

    /// Let `time` pass.
    fn advance(&mut self, time: Duration) {
        self.cx.executor().advance_clock(time);
        self.cx.run_until_parked();
    }

    fn feed(&mut self, request: UiRequest) {
        self.feed_incoming(Incoming::Ui(request));
    }

    fn feed_incoming(&mut self, incoming: Incoming) {
        self.view.update_in(self.cx, |view, window, cx| {
            view.handle_batch(vec![incoming], window, cx);
        });
        self.cx.run_until_parked();
    }

    fn answer(&mut self, answer: pi_rpc::UiAnswer) {
        self.view.update_in(self.cx, |view, window, cx| {
            view.answer_dialog(answer, window, cx);
        });
        self.cx.run_until_parked();
    }

    /// The session announces `nonce`.
    fn announce(&mut self, nonce: &str) {
        self.seq += 1;
        let event = widget(json!({
            "schema": SCHEMA, "kind": "event", "seq": self.seq,
            "event": "vault_passphrase_requested", "data": {"nonce": nonce},
        }));
        self.feed(event);
    }

    fn field_shown(&mut self) -> bool {
        self.cx.run_until_parked();
        self.cx.debug_bounds("vault-passphrase-field").is_some()
    }

    fn dialogs(&mut self) -> usize {
        self.view
            .read_with(self.cx, |view, _| view.extension.dialogs.len())
    }

    fn typed(&mut self) -> String {
        self.view.read_with(self.cx, |view, cx| {
            view.vault_passphrase.read(cx).value().to_string()
        })
    }

    fn type_secret(&mut self) {
        self.view.update_in(self.cx, |view, window, cx| {
            view.vault_passphrase
                .update(cx, |state, cx| state.set_value(SECRET, window, cx));
        });
    }
}

#[gpui::test]
fn the_announced_nonce_shows_a_masked_field_that_answers_once_and_empties(cx: &mut TestAppContext) {
    let mut tab = tab(cx);
    let (sink, tapped) = async_channel::bounded(64);
    tab.process.tap(sink);
    tab.unlock();
    tab.announce(NONCE);
    tab.feed(prompt("v1", &marked(NONCE)));
    assert!(tab.field_shown(), "the masked field");
    assert!(
        tab.cx.debug_bounds("dialog-submit").is_none(),
        "not the plain text field"
    );
    let masked = tab.view.read_with(tab.cx, |view, cx| {
        view.vault_passphrase.read(cx).is_copyable()
    });
    assert!(!masked, "a masked field never copies");
    tab.type_secret();
    tab.view.update_in(tab.cx, |view, window, cx| {
        view.submit_vault_passphrase(window, cx);
        // A second submit has nothing left to answer.
        view.submit_vault_passphrase(window, cx);
    });
    tab.cx.run_until_parked();
    assert_eq!(tab.typed(), "", "the field is emptied once sent");
    assert_eq!(tab.dialogs(), 0);
    assert!(!tab.field_shown());
    let answered = answers(&tab.log, 1);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        written(&tab.log)
            .iter()
            .filter(|line| line["type"] == "extension_ui_response")
            .count(),
        1,
        "answered once"
    );
    assert_eq!(answered[0]["id"], "v1");
    assert_eq!(answered[0]["value"], SECRET);
    // Nothing tapping the agent saw the answer.
    while let Ok(record) = tapped.try_recv() {
        assert!(!record.to_string().contains(SECRET), "{record}");
    }
}

#[gpui::test]
fn cancelling_the_prompt_answers_cancelled_and_empties_the_field(cx: &mut TestAppContext) {
    let mut tab = tab(cx);
    tab.unlock();
    tab.announce(NONCE);
    tab.feed(prompt("v1", &marked(NONCE)));
    assert!(tab.field_shown());
    tab.type_secret();
    tab.view.update_in(tab.cx, |view, window, cx| {
        view.answer_dialog(pi_rpc::UiAnswer::Cancelled, window, cx);
    });
    tab.cx.run_until_parked();
    assert_eq!(tab.typed(), "");
    assert!(!tab.field_shown());
    let answered = answers(&tab.log, 1);
    assert_eq!(
        answered[0],
        json!({"type": "extension_ui_response", "id": "v1", "cancelled": true})
    );
}

#[gpui::test]
fn every_prompt_that_is_not_this_tabs_own_is_cancelled_unseen(cx: &mut TestAppContext) {
    let mut tab = tab(cx);
    // No unlock pending: even a matching, announced nonce is refused.
    tab.announce(NONCE);
    tab.feed(prompt("no-unlock", &marked(NONCE)));
    tab.unlock();
    tab.announce(NONCE);
    // The marker without a nonce, a nonce nobody announced, and the marker
    // on another kind of dialog.
    tab.feed(prompt("no-nonce", "gentle-shell.vault-passphrase/v1"));
    tab.feed(prompt("wrong", &marked("ffffffffffffffffffffffffffffffff")));
    tab.feed(dialog(json!({"id": "confirm", "method": "confirm",
        "title": marked(NONCE), "message": "Allow?"})));
    tab.feed(dialog(
        json!({"id": "editor", "method": "editor", "title": marked(NONCE)}),
    ));
    assert!(!tab.field_shown() && tab.dialogs() == 0);
    // The real one still shows, once; the same nonce again is refused.
    tab.feed(prompt("v1", &marked(NONCE)));
    assert!(tab.field_shown());
    tab.type_secret();
    tab.feed(prompt("reused", &marked(NONCE)));
    assert_eq!(tab.dialogs(), 1, "only the first prompt");
    let answered = answers(&tab.log, 6);
    let ids: Vec<&str> = answered.iter().map(|a| a["id"].as_str().unwrap()).collect();
    assert_eq!(
        ids,
        [
            "no-unlock",
            "no-nonce",
            "wrong",
            "confirm",
            "editor",
            "reused"
        ]
    );
    for answer in &answered {
        assert_eq!(answer["cancelled"], true, "{answer}");
        assert!(answer.get("value").is_none(), "{answer}");
    }
    assert!(
        !written(&tab.log)
            .iter()
            .any(|line| line.to_string().contains(SECRET))
    );
}

#[gpui::test]
fn the_unlock_reply_spends_an_unused_nonce(cx: &mut TestAppContext) {
    let mut tab = tab(cx);
    tab.unlock();
    tab.announce(NONCE);
    let id = tab.view.update(tab.cx, |view, _| {
        view.desktop.session().pending().unwrap().0.to_string()
    });
    tab.feed(widget(json!({
        "schema": SCHEMA, "kind": "response", "requestId": id, "ok": false,
        "error": {"code": "vault_cancelled", "message": "cancelled"},
    })));
    tab.feed(prompt("late", &marked(NONCE)));
    assert!(!tab.field_shown());
    assert_eq!(answers(&tab.log, 1)[0]["cancelled"], true);
}

#[gpui::test]
fn an_unmarked_input_keeps_its_plain_field(cx: &mut TestAppContext) {
    let mut tab = tab(cx);
    tab.feed(prompt("name", "Name the branch"));
    assert_eq!(tab.dialogs(), 1);
    assert!(!tab.field_shown());
    assert!(tab.cx.debug_bounds("dialog-submit").is_some());
}

/// Longer than the unlock's own timeout.
const PAST_TIMEOUT: Duration = Duration::from_secs(31);

#[gpui::test]
fn an_agent_dialog_queued_first_keeps_the_prompt_waiting_behind_it(cx: &mut TestAppContext) {
    let mut tab = tab(cx);
    tab.unlock();
    tab.feed(dialog(
        json!({"id": "go", "method": "confirm", "title": "Go?", "message": "Sure?"}),
    ));
    tab.announce(NONCE);
    tab.feed(prompt("v1", &marked(NONCE)));
    assert_eq!(tab.dialogs(), 2);
    assert!(!tab.field_shown(), "the agent's dialog is in front");
    tab.answer(pi_rpc::UiAnswer::Confirmed(true));
    assert!(tab.field_shown());
    tab.type_secret();
    tab.view.update_in(tab.cx, |view, window, cx| {
        view.submit_vault_passphrase(window, cx);
    });
    let answered = answers(&tab.log, 2);
    assert_eq!(answered[0]["id"], "go");
    assert!(!answered[0].to_string().contains(SECRET));
    assert_eq!(answered[1]["id"], "v1");
    assert_eq!(answered[1]["value"], SECRET);
}

#[gpui::test]
fn a_title_with_anything_after_the_nonce_is_refused(cx: &mut TestAppContext) {
    let mut tab = tab(cx);
    tab.unlock();
    tab.announce(NONCE);
    tab.feed(prompt("space", &format!("{} ", marked(NONCE))));
    tab.feed(prompt("tail", &format!("{}x", marked(NONCE))));
    tab.feed(prompt("line", &format!("{}\n", marked(NONCE))));
    assert!(!tab.field_shown() && tab.dialogs() == 0);
    let answered = answers(&tab.log, 3);
    for answer in &answered {
        assert_eq!(answer["cancelled"], true, "{answer}");
    }
    // The nonce was not spent on them.
    tab.feed(prompt("v1", &marked(NONCE)));
    assert!(tab.field_shown());
}

#[gpui::test]
fn a_tab_of_a_session_on_another_machine_answers_the_prompt_cancelled(cx: &mut TestAppContext) {
    let mut tab = tab(cx);
    tab.unlock();
    tab.announce(NONCE);
    tab.view.update(tab.cx, |view, _| {
        view.remote = Some(crate::features::remote::SessionRef {
            machine: "SHA256:test".into(),
            machine_name: "elsewhere".into(),
            session: "s1".into(),
            title: "s1".into(),
        });
    });
    tab.feed(prompt("v1", &marked(NONCE)));
    assert!(!tab.field_shown() && tab.dialogs() == 0);
    assert_eq!(
        answers(&tab.log, 1)[0],
        json!({"type": "extension_ui_response", "id": "v1", "cancelled": true})
    );
}

#[gpui::test]
fn an_unlock_whose_prompt_was_answered_times_out_if_the_session_never_replies(
    cx: &mut TestAppContext,
) {
    let mut tab = tab(cx);
    tab.unlock_sent();
    tab.announce(NONCE);
    tab.feed(prompt("v1", &marked(NONCE)));
    tab.type_secret();
    tab.answer(pi_rpc::UiAnswer::Cancelled);
    assert!(tab.unlocking(), "still waiting for the session's reply");
    tab.advance(PAST_TIMEOUT);
    assert!(!tab.unlocking(), "the unlock stayed pending");
}

#[gpui::test]
fn the_prompt_expiring_forgets_the_typed_text_and_the_unlock_then_times_out(
    cx: &mut TestAppContext,
) {
    let mut tab = tab(cx);
    tab.unlock_sent();
    tab.announce(NONCE);
    tab.feed(dialog(
        json!({"id": "v1", "method": "input", "title": marked(NONCE),
        "timeout": 1000}),
    ));
    assert!(tab.field_shown());
    tab.type_secret();
    tab.advance(Duration::from_millis(1100));
    assert_eq!(tab.dialogs(), 0);
    assert_eq!(tab.typed(), "");
    tab.advance(PAST_TIMEOUT);
    assert!(!tab.unlocking());
}

#[gpui::test]
fn the_backend_exiting_forgets_the_typed_text_and_the_unlock(cx: &mut TestAppContext) {
    let mut tab = tab(cx);
    tab.unlock_sent();
    tab.announce(NONCE);
    tab.feed(prompt("v1", &marked(NONCE)));
    tab.type_secret();
    tab.feed_incoming(Incoming::Exited(Some(0)));
    assert_eq!(tab.typed(), "");
    assert_eq!(tab.dialogs(), 0);
    assert!(!tab.unlocking());
}

#[gpui::test]
fn a_prompt_after_the_unlock_timed_out_is_cancelled_unseen(cx: &mut TestAppContext) {
    let mut tab = tab(cx);
    tab.unlock_sent();
    tab.announce(NONCE);
    tab.advance(PAST_TIMEOUT);
    assert!(!tab.unlocking());
    tab.feed(prompt("late", &marked(NONCE)));
    assert!(!tab.field_shown() && tab.dialogs() == 0);
    assert_eq!(answers(&tab.log, 1)[0]["cancelled"], true);
}

/// The Command center reads and answers a tab's questions too: it names the
/// vault prompt without its marker, offers no field for it, and nothing it
/// sends answers it.
#[gpui::test]
fn the_prompt_is_a_question_only_its_own_tab_answers(cx: &mut TestAppContext) {
    let mut tab = tab(cx);
    tab.unlock();
    tab.announce(NONCE);
    tab.feed(prompt("v1", &marked(NONCE)));
    let question = tab
        .view
        .read_with(tab.cx, |view, _| view.question())
        .expect("a question");
    assert_eq!(
        question.kind,
        super::command_center::QuestionKind::OpenSession
    );
    assert!(
        !question.title.contains(pi_rpc::VAULT_PASSPHRASE_MARKER),
        "{}",
        question.title
    );
    let taken = tab.view.update_in(tab.cx, |view, window, cx| {
        let answer = pi_rpc::UiAnswer::Value(SECRET.into());
        view.answer_question("v1", answer, window, cx)
    });
    assert!(!taken);
    assert_eq!(tab.dialogs(), 1, "it still waits in its tab");
    tab.view.update_in(tab.cx, |view, window, cx| {
        let target = view.keyboard_target(cx);
        assert!(target == view.vault_passphrase.read(cx).focus_handle(cx));
        window.focus(&target, cx);
    });
    // Answered from its own field, the keyboard goes back to the composer.
    tab.answer(pi_rpc::UiAnswer::Cancelled);
    tab.view.update_in(tab.cx, |view, window, cx| {
        assert!(view.composer.read(cx).focus_handle(cx).is_focused(window));
    });
}
