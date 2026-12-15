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
/// line, what it printed on stderr, and its exit code. One still running
/// at [`DEADLINE`] is killed and reaped before the test fails.
fn worker<A: AsRef<std::ffi::OsStr>>(args: &[A]) -> (Vec<Value>, String, Option<i32>) {
    use std::io::Read as _;
    let mut child = Command::new(SERVER)
        .arg("dictation-worker")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let drain = |mut pipe: Box<dyn std::io::Read + Send>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = pipe.read_to_end(&mut bytes);
            bytes
        })
    };
    // Its input ends at once, as `wait_with_output` would end it.
    drop(child.stdin.take());
    let stdout = drain(Box::new(child.stdout.take().unwrap()));
    let stderr = drain(Box::new(child.stderr.take().unwrap()));
    let until = std::time::Instant::now() + DEADLINE;
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if std::time::Instant::now() >= until {
            let _ = child.kill();
            let _ = child.wait();
            panic!("the worker did not end within {DEADLINE:?}");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let output = std::process::Output {
        status,
        stdout: stdout.join().unwrap(),
        stderr: stderr.join().unwrap(),
    };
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

/// A folder whose name isn't UTF-8 (a server state folder may be one on
/// Unix) reaches the worker as it is: a missing model there is still one
/// error line and exit 1, its path told as it reads.
#[cfg(unix)]
#[test]
fn a_path_that_is_not_utf8_reaches_the_worker_as_it_is() {
    use std::os::unix::ffi::OsStrExt as _;
    let scratch = Scratch::new("not-utf8");
    let dir = scratch.0.join(std::ffi::OsStr::from_bytes(b"caf\xe9"));
    let model = dir.join("missing.gguf");
    let (lines, _, code) = worker(&[
        std::ffi::OsStr::new("--native"),
        dir.as_os_str(),
        std::ffi::OsStr::new("--model"),
        model.as_os_str(),
    ]);
    assert_eq!(
        lines,
        vec![error(&format!("no model at {}", model.display()))]
    );
    assert_eq!(code, Some(1));
}

/// A real worker (`GSS_TRANSCRIBE_NATIVE`, `GSS_TRANSCRIBE_MODEL`) on its
/// pipes, read up to its `loaded`: the child, its stdin, its replies so
/// far, the rest of its stdout, and its stderr as it arrives.
#[cfg(target_os = "linux")]
struct RealWorker {
    child: std::process::Child,
    stdin: std::process::ChildStdin,
    replies: Vec<Value>,
    stdout: std::io::BufReader<std::process::ChildStdout>,
    stderr: std::sync::mpsc::Receiver<String>,
}

#[cfg(target_os = "linux")]
impl RealWorker {
    /// `None` when the engine and model aren't given.
    fn start() -> Option<Self> {
        use std::io::BufRead as _;
        let (Some(native), Some(model)) = (
            std::env::var_os("GSS_TRANSCRIBE_NATIVE"),
            std::env::var_os("GSS_TRANSCRIBE_MODEL"),
        ) else {
            eprintln!("skipped: GSS_TRANSCRIBE_NATIVE and GSS_TRANSCRIBE_MODEL are not set");
            return None;
        };
        let mut child = Command::new(SERVER)
            .arg("dictation-worker")
            .arg("--native")
            .arg(native)
            .arg("--model")
            .arg(model)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let mut stdout = std::io::BufReader::new(child.stdout.take().unwrap());
        let mut errors = std::io::BufReader::new(child.stderr.take().unwrap());
        let (sender, stderr) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut line = String::new();
            while errors.read_line(&mut line).unwrap_or(0) > 0 {
                let _ = sender.send(std::mem::take(&mut line));
            }
        });
        let mut replies = Vec::new();
        loop {
            let reply = next_reply(&mut stdout).expect("the worker ended before loading");
            let loaded = reply["type"] == "loaded";
            replies.push(reply);
            if loaded {
                break;
            }
        }
        Some(Self {
            child,
            stdin,
            replies,
            stdout,
            stderr,
        })
    }

    fn send(&mut self, bytes: &[u8]) {
        use std::io::Write as _;
        self.stdin.write_all(bytes).unwrap();
        self.stdin.flush().unwrap();
    }

    fn next(&mut self) -> Option<Value> {
        next_reply(&mut self.stdout)
    }
}

/// The next line on a worker's stdout, which must be a JSON reply; `None`
/// at its end.
#[cfg(target_os = "linux")]
fn next_reply(stdout: &mut impl std::io::BufRead) -> Option<Value> {
    let mut line = String::new();
    if stdout.read_line(&mut line).unwrap() == 0 {
        return None;
    }
    Some(
        serde_json::from_str(line.trim_end())
            .unwrap_or_else(|_| panic!("{line:?} on the protocol is not a JSON reply")),
    )
}

/// What fd `fd` of process `pid` is (`pipe:[…]`, a path…).
#[cfg(target_os = "linux")]
fn fd_link(pid: impl std::fmt::Display, fd: impl std::fmt::Display) -> PathBuf {
    std::fs::read_link(format!("/proc/{pid}/fd/{fd}")).unwrap()
}

/// Native code's stdout is the worker's stderr: its fd 1 is what fd 2 is,
/// the protocol goes out on a copy of the pipe the server reads (fd 3 or
/// above), and something written to its fd 1 never reaches the protocol.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "needs GSS_TRANSCRIBE_NATIVE and GSS_TRANSCRIBE_MODEL"]
fn native_stdout_goes_to_stderr_not_the_protocol() {
    use std::io::Write as _;
    use std::os::fd::AsRawFd as _;
    let Some(mut worker) = RealWorker::start() else {
        return;
    };
    let pid = worker.child.id();
    let ours = fd_link("self", worker.stdout.get_ref().as_raw_fd());
    assert!(ours.to_string_lossy().starts_with("pipe:"), "{ours:?}");
    assert_eq!(fd_link(pid, 1), fd_link(pid, 2));
    assert_ne!(fd_link(pid, 1), ours);
    let protocol: Vec<u32> = std::fs::read_dir(format!("/proc/{pid}/fd"))
        .unwrap()
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
        .filter(|fd| fd_link(pid, fd) == ours)
        .collect();
    assert_eq!(protocol.len(), 1, "{protocol:?}");
    assert!(protocol[0] >= 3, "{protocol:?}");

    std::fs::OpenOptions::new()
        .write(true)
        .open(format!("/proc/{pid}/fd/1"))
        .unwrap()
        .write_all(b"MARKER: native code talking\n")
        .unwrap();
    let mut run = b"{\"type\":\"run\",\"id\":1,\"samples\":16000,\"language\":null}\n".to_vec();
    run.extend_from_slice(&[0; 16_000 * 4]);
    run.extend_from_slice(b"{\"type\":\"devices\"}\n");
    worker.send(&run);
    drop(worker.stdin);
    // Every line on the protocol, to its end, is a reply.
    let mut replies = std::mem::take(&mut worker.replies);
    while let Some(reply) = next_reply(&mut worker.stdout) {
        replies.push(reply);
    }
    let kinds: Vec<&str> = replies
        .iter()
        .map(|reply| reply["type"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["devices", "loaded", "text", "devices"]);
    assert_eq!(worker.child.wait().unwrap().code(), Some(0));
    // To its end: the thread that forwards it may not have yet.
    let stderr: String = worker.stderr.iter().collect();
    assert!(stderr.contains("MARKER: native code talking"), "{stderr}");
}

/// A line the worker can't act on is rejected and it reads on; a run
/// header whose sample count can't be read leaves the stream out of step:
/// one fatal error with a null id, and exit 1.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "needs GSS_TRANSCRIBE_NATIVE and GSS_TRANSCRIBE_MODEL"]
fn a_rejected_line_is_survived_and_an_unreadable_run_header_is_fatal() {
    let Some(mut worker) = RealWorker::start() else {
        return;
    };
    worker.send(b"nonsense\n");
    assert_eq!(
        worker.next(),
        Some(json!({"type": "rejected", "id": null, "message": "a request must be a JSON object"}))
    );
    worker.send(b"{\"type\":\"devices\"}\n");
    assert_eq!(worker.next().unwrap()["type"], "devices");
    worker.send(b"{\"type\":\"run\",\"id\":1,\"samples\":1.5}\n");
    assert_eq!(
        worker.next(),
        Some(json!({"type": "error", "id": null, "message": "a run needs its number of samples"}))
    );
    assert_eq!(worker.next(), None);
    assert_eq!(worker.child.wait().unwrap().code(), Some(1));
}
