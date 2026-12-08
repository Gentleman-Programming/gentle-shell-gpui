//! The dictation worker's real entry, as the server starts it:
//! `gentle-shell-server dictation-worker …`. Whatever stops it before it
//! can serve (arguments it can't read, no model, no engine) is told on
//! stdout as one protocol error line, and it exits 1. No engine is needed.

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

use serde_json::{Value, json};

const SERVER: &str = env!("CARGO_BIN_EXE_gentle-shell-server");

/// How long the worker may take to give up.
const DEADLINE: Duration = Duration::from_secs(30);

/// What `dictation-worker <args>` printed on stdout, one JSON value per
/// line, what it printed on stderr, and its exit code.
fn worker(args: &[&str]) -> (Vec<Value>, String, Option<i32>) {
    let child = Command::new(SERVER)
        .arg("dictation-worker")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || sender.send(child.wait_with_output()));
    let output = receiver
        .recv_timeout(DEADLINE)
        .unwrap_or_else(|_| panic!("the worker did not end within {DEADLINE:?}"))
        .unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    let lines = stdout
        .lines()
        .map(|line| {
            serde_json::from_str(line).unwrap_or_else(|_| panic!("{line:?} is not a JSON line"))
        })
        .collect();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    (lines, stderr, output.status.code())
}

/// A fresh folder under the system temp dir, removed on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "gss-dictation-worker-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn error(message: &str) -> Value {
    json!({"type": "error", "id": null, "message": message})
}

#[test]
fn arguments_it_cannot_read_are_one_error_line_and_exit_1() {
    for (args, message) in [
        (vec!["--native"], "--native needs a value".to_string()),
        (
            vec!["--native", "/n", "--model", "/m", "--threads", "-1"],
            "--threads must be a number from 0 to 65535".to_string(),
        ),
        (
            vec!["--native", "/n"],
            "usage: gentle-shell-server dictation-worker --native <dir> --model <file> \
             [--device <json>] [--threads <n>]"
                .to_string(),
        ),
    ] {
        let (lines, stderr, code) = worker(&args);
        assert_eq!(lines, vec![error(&message)], "{args:?}");
        assert_eq!(code, Some(1), "{args:?}");
        assert_eq!(
            stderr,
            format!("gentle-shell-server: {message}\n"),
            "{args:?}"
        );
    }
}

#[test]
fn a_missing_model_is_one_error_line_and_exit_1() {
    let scratch = Scratch::new("no-model");
    let model = scratch.0.join("missing.gguf");
    let (lines, stderr, code) = worker(&[
        "--native",
        scratch.0.to_str().unwrap(),
        "--model",
        model.to_str().unwrap(),
    ]);
    let message = format!("no model at {}", model.display());
    assert_eq!(lines, vec![error(&message)]);
    assert_eq!(code, Some(1));
    assert_eq!(stderr, format!("gentle-shell-server: {message}\n"));
}

#[test]
fn a_missing_engine_is_one_error_line_and_exit_1() {
    let scratch = Scratch::new("no-engine");
    let model = scratch.0.join("model.gguf");
    std::fs::write(&model, b"GGUF").unwrap();
    let native = scratch.0.join("native");
    let (lines, _, code) = worker(&[
        "--native",
        native.to_str().unwrap(),
        "--model",
        model.to_str().unwrap(),
    ]);
    let [line] = lines.as_slice() else {
        panic!("not one line: {lines:?}");
    };
    assert_eq!(line["type"], "error");
    assert_eq!(line["id"], Value::Null);
    let message = line["message"].as_str().unwrap();
    assert!(
        message.starts_with(&format!("no transcribe.cpp bundle at {}", native.display())),
        "{message}"
    );
    assert_eq!(code, Some(1));
}
