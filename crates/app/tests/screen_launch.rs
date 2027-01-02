//! `gentle-screen launch` answers and lets go of its caller's pipes even
//! while the app it started keeps running: the agent's tool reads the
//! answer until the pipes close, so a launched app holding a copy of them
//! hangs the tool (and its Stop) until that app exits.

use std::io::Read as _;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// A long-lived command with no window, so `launch` times out after its
/// one-second wait while the process stays alive.
fn long_lived() -> Vec<&'static str> {
    if cfg!(windows) {
        vec!["ping", "-n", "20", "127.0.0.1"]
    } else {
        vec!["sleep", "20"]
    }
}

/// The pid in "<program> started (pid N) but showed no window of its own …".
fn started_pid(answer: &str) -> Option<u32> {
    let rest = &answer[answer.find("(pid ")? + 5..];
    rest[..rest.find(')')?].parse().ok()
}

#[test]
fn launch_answers_without_waiting_for_the_launched_app() {
    let data = std::env::temp_dir().join(format!("gsg-screen-launch-{}", std::process::id()));
    let op = serde_json::json!({ "op": "launch", "command": long_lived(), "wait": 1 });
    let mut screen = Command::new(env!("CARGO_BIN_EXE_gentle-shell-gpui"))
        .args(["--screen", "--json", &op.to_string()])
        .env("GENTLE_SHELL_GPUI_DATA_DIR", &data)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start gentle-screen");
    let mut stdout = screen.stdout.take().unwrap();
    let mut stderr = screen.stderr.take().unwrap();

    // Read both pipes to the end, as the tool does, off the test thread.
    let (done, answered) = mpsc::channel();
    std::thread::spawn(move || {
        let (mut out, mut err) = (String::new(), String::new());
        let _ = stdout.read_to_string(&mut out);
        let _ = stderr.read_to_string(&mut err);
        let _ = done.send((out, err));
    });
    let status = screen.wait().expect("gentle-screen exits");
    let result = answered.recv_timeout(Duration::from_secs(8));

    // Stop the launched process whatever happened.
    if let Some(pid) = result.as_ref().ok().and_then(|(out, _)| started_pid(out)) {
        let quit = serde_json::json!({ "op": "quit", "pid": pid }).to_string();
        let _ = Command::new(env!("CARGO_BIN_EXE_gentle-shell-gpui"))
            .args(["--screen", "--json", &quit])
            .env("GENTLE_SHELL_GPUI_DATA_DIR", &data)
            .output();
    }
    let _ = std::fs::remove_dir_all(&data);

    let (out, err) = result.expect(
        "gentle-screen exited but its stdout/stderr stayed open: the launched app inherited them",
    );
    assert_eq!(status.code(), Some(124), "stdout: {out}\nstderr: {err}");
    let answer: serde_json::Value = serde_json::from_str(out.trim()).expect("a JSON answer");
    assert_eq!(answer["error"]["kind"], "timeout", "{answer}");
    assert!(started_pid(&out).is_some(), "{answer}");
    assert_eq!(err, "");
}

/// One op's answer, with the app's folder at `data`.
fn screen(data: &std::path::Path, op: serde_json::Value) -> serde_json::Value {
    let out = Command::new(env!("CARGO_BIN_EXE_gentle-shell-gpui"))
        .args(["--screen", "--json", &op.to_string()])
        .env("GENTLE_SHELL_GPUI_DATA_DIR", data)
        .output()
        .expect("run gentle-screen");
    serde_json::from_slice(&out.stdout).expect("a JSON answer")
}

#[test]
fn an_app_that_stays_open_after_quit_can_be_quit_again() {
    let data = std::env::temp_dir().join(format!("gsg-screen-quit-{}", std::process::id()));
    // `quit` only asks: `ping` has no window to close, this `sleep` ignores
    // the signal. Both end by themselves.
    let command = if cfg!(windows) {
        long_lived()
    } else {
        vec!["sh", "-c", "trap '' TERM; sleep 20"]
    };
    let launch = serde_json::json!({ "op": "launch", "command": command, "wait": 1 });
    let pid = started_pid(&screen(&data, launch).to_string()).expect("the app started");
    let quit = serde_json::json!({ "op": "quit", "pid": pid });
    let answers = [screen(&data, quit.clone()), screen(&data, quit)];
    let _ = std::fs::remove_dir_all(&data);
    for answer in answers {
        assert_eq!(answer["ok"]["quit"], pid, "{answer}");
    }
}

#[test]
fn a_launch_that_cannot_be_saved_says_so() {
    // A file where the app's folder goes.
    let data = std::env::temp_dir().join(format!("gsg-screen-unsaved-{}", std::process::id()));
    std::fs::write(&data, "").unwrap();
    let launch = serde_json::json!({ "op": "launch", "command": long_lived(), "wait": 1 });
    let answer = screen(&data, launch);
    let _ = std::fs::remove_file(&data);
    assert_eq!(answer["error"]["kind"], "failed", "{answer}");
    assert!(started_pid(&answer.to_string()).is_some(), "{answer}");
}
