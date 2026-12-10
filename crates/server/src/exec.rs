//! `exec`: one program run on this machine for its owner
//! (`pi_rpc::remote::relay::Exec`), directly, never through a shell (but
//! for a Windows `.cmd` or `.bat`, which Rust runs through `cmd.exe`), in
//! the folder asked, found on the login PATH agents start with, for a
//! bounded time and with bounded output. `gentle-shell` itself is found as
//! agents find it (`pi_rpc::resolve_backend`: `$GENTLE_SHELL_BIN`, an
//! install in its own folder, then the PATH), so `gentle-shell install …`
//! reaches the install this machine's agents run. The caller runs it on a
//! thread of its own: it blocks until the program ends or its time is up.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use pi_rpc::remote::relay::{self as wire, EXEC_OUTPUT_LIMIT, Exec, ExecOutput};

/// How often a running program is checked for its end and its time.
const POLL: Duration = Duration::from_millis(20);

/// How long a program's output may still come once it ended: a process it
/// left running holds its pipes open, and isn't waited for (what it held
/// back makes the answer `truncated`).
const DRAIN_GRACE: Duration = Duration::from_millis(200);

/// How long a program asked to stop (its time is up, or whoever asked left)
/// has to exit on its own before it is killed: a `git commit` stopped
/// mid-way removes its `index.lock` instead of leaving it behind.
const STOP_GRACE: Duration = Duration::from_secs(2);

/// Run `exec` and say how it ended; why not, in plain words, when its
/// folder isn't one, its program isn't found or can't start, it ran past
/// its time, or `gone` says whoever asked left (it is stopped then, with
/// every process it started that stayed in its process group, asked first
/// and killed after [`STOP_GRACE`], or on Windows its job, killed).
pub fn run(exec: &Exec, gone: impl Fn() -> bool) -> Result<ExecOutput, String> {
    run_with(exec, gone, |cwd| {
        pi_rpc::resolve_backend(cwd).map_err(|error| format!("{error:#}"))
    })
}

/// [`run`], with `launcher` resolving `gentle-shell` for a folder.
fn run_with(
    exec: &Exec,
    gone: impl Fn() -> bool,
    launcher: impl Fn(&Path) -> Result<pi_rpc::LaunchSpec, String>,
) -> Result<ExecOutput, String> {
    let cwd = wire::resolve_folder(&exec.cwd, None)?;
    let program = &exec.argv[0];
    let mut command = if program == LAUNCHER {
        // As the install runs it, with no host to answer it.
        launcher(&cwd)?.print_command(&exec.argv[1..])
    } else {
        let found = find(program, &cwd).ok_or_else(|| format!("program not found: {program}"))?;
        let mut command = pi_rpc::command(&found);
        command
            .args(&exec.argv[1..])
            .env("PATH", pi_rpc::child_path());
        command
    };
    command
        .current_dir(&cwd)
        .envs(exec.env.iter().map(|(name, value)| (name, value)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Its own process group, so stopping it reaches what it started.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        command.process_group(0);
    }
    let mut child = command
        .spawn()
        .map_err(|error| format!("could not start {program}: {error}"))?;
    pi_rpc::contain(&child);
    let stdout = capture(child.stdout.take());
    let stderr = capture(child.stderr.take());
    let deadline = Instant::now() + exec.timeout();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if gone() => {
                pi_rpc::stop_tree(&mut child, STOP_GRACE);
                return Err(format!("{program} was stopped: its client left"));
            }
            Ok(None) if Instant::now() < deadline => std::thread::sleep(POLL),
            Ok(None) => {
                pi_rpc::stop_tree(&mut child, STOP_GRACE);
                return Err(format!(
                    "{program} took longer than {} ms and was stopped",
                    exec.timeout().as_millis()
                ));
            }
            Err(error) => {
                pi_rpc::kill_tree(&mut child);
                return Err(format!("could not wait for {program}: {error}"));
            }
        }
    };
    let drained = Instant::now() + DRAIN_GRACE;
    while !(stdout.lock().unwrap().done && stderr.lock().unwrap().done) && Instant::now() < drained
    {
        std::thread::sleep(POLL);
    }
    let (stdout, stdout_cut) = text(&stdout);
    let (stderr, stderr_cut) = text(&stderr);
    Ok(ExecOutput {
        code: status.code(),
        stdout,
        stderr,
        truncated: stdout_cut || stderr_cut,
    })
}

/// The program name found as agents find it, not on the PATH alone.
const LAUNCHER: &str = "gentle-shell";

/// `program` as found: a name on the login PATH, or a path (from `cwd` when
/// relative) to a program there.
fn find(program: &str, cwd: &Path) -> Option<PathBuf> {
    let path = Path::new(program);
    if path.components().count() > 1 || path.is_absolute() {
        pi_rpc::find_program(cwd.join(path).to_str()?)
    } else {
        pi_rpc::find_program(program)
    }
}

/// What a pipe gave: its first [`EXEC_OUTPUT_LIMIT`] bytes, whether that
/// isn't all of it (there was more, or reading it failed), and whether it
/// ended.
#[derive(Default)]
struct Captured {
    bytes: Vec<u8>,
    cut: bool,
    done: bool,
}

/// Read `pipe` to its end on a thread of its own, keeping its first
/// [`EXEC_OUTPUT_LIMIT`] bytes; the rest is read and dropped, so the
/// program never waits on a full pipe.
fn capture(pipe: Option<impl std::io::Read + Send + 'static>) -> Arc<Mutex<Captured>> {
    let captured = Arc::new(Mutex::new(Captured::default()));
    let Some(mut pipe) = pipe else {
        captured.lock().unwrap().done = true;
        return captured;
    };
    let filled = captured.clone();
    let spawned = std::thread::Builder::new()
        .name("exec-output".into())
        .spawn(move || {
            let mut buffer = [0u8; 64 * 1024];
            loop {
                let read = match pipe.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(read) => read,
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => {
                        filled.lock().unwrap().cut = true;
                        break;
                    }
                };
                let mut filled = filled.lock().unwrap();
                let room = EXEC_OUTPUT_LIMIT.saturating_sub(filled.bytes.len());
                filled.bytes.extend_from_slice(&buffer[..read.min(room)]);
                filled.cut |= read > room;
            }
            filled.lock().unwrap().done = true;
        });
    if spawned.is_err() {
        captured.lock().unwrap().done = true;
    }
    captured
}

/// What `captured` holds as text (invalid UTF-8 replaced) cut to
/// [`EXEC_OUTPUT_LIMIT`] bytes as sent, and whether that isn't all of it:
/// cut here or while read, or not read to its end.
fn text(captured: &Mutex<Captured>) -> (String, bool) {
    let captured = captured.lock().unwrap();
    let text = String::from_utf8_lossy(&captured.bytes).into_owned();
    let (text, cut) = fit(text, EXEC_OUTPUT_LIMIT);
    (text, cut || captured.cut || !captured.done)
}

/// `text` cut so that it takes at most `budget` bytes in a JSON string,
/// escapes included; whether it was cut.
fn fit(mut text: String, budget: usize) -> (String, bool) {
    let mut used = 0;
    for (at, c) in text.char_indices() {
        used += match c {
            '"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2,
            c if u32::from(c) < 0x20 => 6,
            c => c.len_utf8(),
        };
        if used > budget {
            text.truncate(at);
            return (text, true);
        }
    }
    (text, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `gentle-shell` runs through the launcher resolved for the folder,
    /// with the arguments asked, in that folder; any other name is looked
    /// up on the PATH as before.
    #[cfg(unix)]
    #[test]
    fn gentle_shell_runs_as_agents_find_it() {
        let folder = std::env::temp_dir();
        let exec = |argv: &[&str]| Exec {
            cwd: folder.to_string_lossy().into_owned(),
            argv: argv.iter().map(|a| a.to_string()).collect(),
            env: Default::default(),
            timeout_ms: None,
        };
        let asked = std::sync::Mutex::new(None);
        let launcher = |cwd: &Path| {
            *asked.lock().unwrap() = Some(cwd.to_path_buf());
            Ok(pi_rpc::LaunchSpec {
                program: PathBuf::from("/bin/sh"),
                // What precedes `--mode` comes before the arguments asked.
                args: [
                    "-c",
                    "printf 'launcher %s %s in %s' \"$1\" \"$2\" \"$PWD\"",
                    "sh",
                ]
                .into_iter()
                .chain(["--mode", "rpc"])
                .map(str::to_string)
                .collect(),
                cwd: PathBuf::from("/"),
                env: Vec::new(),
                launcher: PathBuf::from("gentle-shell"),
                bundled: None,
            })
        };
        let out = run_with(
            &exec(&["gentle-shell", "install", "git:x"]),
            || false,
            launcher,
        )
        .unwrap();
        let here = folder.canonicalize().unwrap();
        assert_eq!(out.code, Some(0), "{}", out.stderr);
        assert_eq!(
            std::path::Path::new(out.stdout.rsplit(" in ").next().unwrap())
                .canonicalize()
                .unwrap(),
            here
        );
        assert!(
            out.stdout.starts_with("launcher install git:x in "),
            "{}",
            out.stdout
        );
        // Resolved for the folder asked, as an agent there is.
        let resolved_for = asked.lock().unwrap().clone().unwrap();
        assert_eq!(resolved_for.canonicalize().unwrap(), here);

        // Not the launcher: never resolved, found on the PATH.
        let unused = |_: &Path| -> Result<pi_rpc::LaunchSpec, String> {
            panic!("only gentle-shell is resolved as agents find it")
        };
        let out = run_with(&exec(&["sh", "-c", "printf plain"]), || false, unused).unwrap();
        assert_eq!(out.stdout, "plain");
        let missing = run_with(&exec(&["no-such-program-986"]), || false, unused);
        assert_eq!(
            missing.unwrap_err(),
            "program not found: no-such-program-986"
        );
    }

    /// A launcher that can't be resolved says why, as the agents would.
    #[test]
    fn an_unresolved_launcher_says_why() {
        let exec = Exec {
            cwd: std::env::temp_dir().to_string_lossy().into_owned(),
            argv: vec!["gentle-shell".into(), "install".into()],
            env: Default::default(),
            timeout_ms: None,
        };
        let error = run_with(
            &exec,
            || false,
            |_| Err("gentle-shell was not found".into()),
        );
        assert_eq!(error.unwrap_err(), "gentle-shell was not found");
    }

    #[test]
    fn output_is_cut_by_what_it_takes_as_sent() {
        assert_eq!(fit("abc".into(), 3), ("abc".into(), false));
        assert_eq!(fit("abcd".into(), 3), ("abc".into(), true));
        // A quote or a new line takes two bytes, a control character six.
        assert_eq!(fit("a\"\n".into(), 5), ("a\"\n".into(), false));
        assert_eq!(fit("a\"\n".into(), 4), ("a\"".into(), true));
        assert_eq!(fit("\0\0".into(), 11), ("\0".into(), true));
        // Never in the middle of a character.
        assert_eq!(fit("añ".into(), 2), ("a".into(), true));
        for text in ["a\"\n\0ñ\u{1}", "plain"] {
            let (cut, _) = fit(text.into(), 9);
            assert!(
                serde_json::to_string(&cut).unwrap().len() - 2 <= 9,
                "{cut:?}"
            );
        }
    }
}
