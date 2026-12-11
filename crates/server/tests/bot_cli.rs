//! `gentle-shell-server bot …` as the machine's owner (or an agent they
//! asked) runs it: through the server's local endpoint, with the relay
//! requests Gentle Shell Desktop sends. No agent is started.
#![cfg(unix)]

use std::io::{BufRead as _, BufReader, Write as _};
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use pi_rpc::remote::relay;
use serde_json::{Value, json};

const SERVER: &str = env!("CARGO_BIN_EXE_gentle-shell-server");

/// A temporary state folder, home and project; the server is stopped and
/// the folder removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        // Short: the socket path must fit in sun_path.
        let dir = std::env::temp_dir().join(format!("gss-bc-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("project")).unwrap();
        std::fs::create_dir_all(dir.join("home")).unwrap();
        Self(dir)
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(SERVER);
        command
            .args(args)
            .env("GENTLE_SHELL_SERVER_DIR", self.0.join("state"))
            .env("HOME", self.0.join("home"))
            .stdin(Stdio::null());
        for key in relay::LAUNCH_ENV {
            command.env_remove(key);
        }
        command
    }

    /// Exit code, stdout and stderr of `args`, with `input` on stdin.
    fn run_with(&self, args: &[&str], input: Option<&str>) -> (i32, String, String) {
        let mut command = self.command(args);
        if input.is_some() {
            command.stdin(Stdio::piped());
        }
        let mut child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        if let Some(input) = input {
            let mut stdin = child.stdin.take().unwrap();
            stdin.write_all(input.as_bytes()).unwrap();
        }
        let output = child.wait_with_output().unwrap();
        (
            output.status.code().unwrap_or(-1),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    }

    fn run(&self, args: &[&str]) -> (i32, String, String) {
        self.run_with(args, None)
    }

    /// stdout of `args`, which must succeed without a word on stderr.
    fn ok(&self, args: &[&str]) -> String {
        let (code, stdout, stderr) = self.run(args);
        assert_eq!((code, stderr.as_str()), (0, ""), "{args:?}: {stdout}");
        stdout
    }

    /// The one JSON value `args` prints.
    fn json(&self, args: &[&str]) -> Value {
        let stdout = self.ok(args);
        assert_eq!(stdout.lines().count(), 1, "{stdout}");
        assert!(stdout.ends_with('\n'), "{stdout}");
        serde_json::from_str(&stdout).unwrap()
    }

    /// `args` fails with exactly `error` on stderr and nothing on stdout.
    fn refused(&self, args: &[&str], error: &str) {
        assert_eq!(
            self.run(args),
            (1, String::new(), format!("gentle-shell-server: {error}\n")),
            "{args:?}"
        );
    }

    /// Exit code and stderr of `args` while its stdin stays open: a
    /// command that reads it never ends, and fails the test.
    fn run_without_reading_stdin(&self, args: &[&str]) -> (i32, String) {
        let mut child = self
            .command(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let _open = child.stdin.take();
        let until = Instant::now() + Duration::from_secs(20);
        while child.try_wait().unwrap().is_none() {
            if Instant::now() > until {
                let _ = child.kill();
                panic!("{args:?} waited for stdin");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let output = child.wait_with_output().unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        (output.status.code().unwrap_or(-1), stderr)
    }

    fn start(&self) {
        self.ok(&["start"]);
    }

    fn project(&self) -> String {
        dunce::canonicalize(self.0.join("project"))
            .unwrap()
            .to_str()
            .unwrap()
            .to_string()
    }

    /// A bot made through the CLI; its id.
    fn bot(&self) -> String {
        self.bot_in(&self.project())
    }

    /// A bot working in `project`; its id.
    fn bot_in(&self, project: &str) -> String {
        let created = self.json(&[
            "bot",
            "create",
            "--name",
            "Notes",
            "--cwd",
            project,
            "--instructions",
            "Summarize notes.",
            "--json",
        ]);
        created["bot"]["id"].as_str().unwrap().to_string()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = self.command(&["stop"]).output();
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_bot_command_fails_clearly_when_no_server_runs_and_starts_none() {
    let scratch = Scratch::new("none");
    scratch.refused(
        &["bot", "list"],
        "no server runs here (No such file or directory (os error 2)); \
         `gentle-shell-server start` starts one",
    );
    assert!(scratch.ok(&["status"]).starts_with("not running"));
}

#[test]
fn bot_list_is_empty_on_a_fresh_server_and_shows_what_create_made() {
    let scratch = Scratch::new("list");
    scratch.start();
    assert_eq!(scratch.ok(&["bot", "list"]), "no bots\n");
    assert_eq!(
        scratch.json(&["bot", "list", "--json"]),
        json!({"type": "bots", "id": "cli-1", "bots": []})
    );

    let project = scratch.project();
    let created = scratch.json(&[
        "bot",
        "create",
        "--name",
        "Notes",
        "--cwd",
        &project,
        "--instructions",
        "Summarize notes.",
        "--json",
    ]);
    let first = created["bot"]["id"].as_str().unwrap().to_string();
    let notes = json!({"id": first, "name": "Notes", "instructions": "Summarize notes.",
        "cwd": project});
    assert_eq!(
        created,
        json!({"type": "bot_created", "id": "cli-1", "bot": notes})
    );

    // Instructions from stdin, human output.
    let (code, stdout, stderr) = scratch.run_with(
        &[
            "bot",
            "create",
            "--name",
            "Inbox",
            "--cwd",
            &project,
            "--instructions-file",
            "-",
        ],
        Some("Triage the inbox.\nKeep links.\n"),
    );
    assert_eq!((code, stderr.as_str()), (0, ""));
    let second = stdout
        .strip_prefix("created bot ")
        .and_then(|rest| rest.strip_suffix('\n'))
        .unwrap_or_else(|| panic!("{stdout}"))
        .to_string();
    assert!(relay::saved_id(&second), "{stdout}");

    assert_eq!(
        scratch.ok(&["bot", "list"]),
        format!("{first}  Notes  {project}\n{second}  Inbox  {project}\n")
    );
    let inbox = json!({"id": second, "name": "Inbox",
        "instructions": "Triage the inbox.\nKeep links.\n", "cwd": project});
    assert_eq!(
        scratch.json(&["bot", "list", "--json"]),
        json!({"type": "bots", "id": "cli-1", "bots": [notes, inbox]})
    );
}

#[test]
fn bot_create_refuses_a_relative_folder_or_an_empty_name_and_stores_nothing() {
    let scratch = Scratch::new("bad");
    scratch.start();
    let project = scratch.project();
    let create = |name: &str, cwd: &str| {
        let args = [
            "bot",
            "create",
            "--name",
            name,
            "--cwd",
            cwd,
            "--instructions",
            "Summarize notes.",
        ];
        args.map(str::to_string)
    };
    let args = create("Notes", "project");
    scratch.refused(
        &args.each_ref().map(String::as_str),
        "--cwd must be an absolute folder; got \"project\"",
    );
    let args = create("", &project);
    scratch.refused(
        &args.each_ref().map(String::as_str),
        "name must be nonblank text of up to 128 bytes without control characters",
    );
    assert_eq!(scratch.ok(&["bot", "list"]), "no bots\n");
}

#[test]
fn bot_assign_records_a_submission_once_and_lists_and_reads_it() {
    let scratch = Scratch::new("assign");
    scratch.start();
    let bot = scratch.bot();
    let assign = [
        "bot",
        "assign",
        &bot,
        "--text",
        "Check the inbox.",
        "--submission-id",
        "retry-1",
        "--json",
    ];
    let submitted = scratch.json(&assign);
    // A retry with the same id gets the same assignment back.
    assert_eq!(scratch.json(&assign), submitted);
    let assignment = submitted["assignment"].clone();
    let id = assignment["id"].as_str().unwrap().to_string();
    assert_eq!(
        submitted,
        json!({"type": "bot_assignment_submitted", "id": "cli-1", "assignment": {
            "id": id, "botId": bot, "submissionId": "retry-1", "text": "Check the inbox.",
            "state": "queued"}})
    );
    assert_eq!(
        scratch.ok(&[
            "bot",
            "assign",
            &bot,
            "--text",
            "Check the inbox.",
            "--submission-id",
            "retry-1"
        ]),
        format!("queued assignment {id} (submission retry-1)\n")
    );

    // A server's refusal is final: its reason, and no retry hint.
    scratch.refused(
        &["bot", "assign", "0123456789abcdef", "--text", "Check."],
        "private bot not found",
    );

    let run = json!({"state": "queued", "sessionId": null, "sessionAvailable": false});
    assert_eq!(
        scratch.json(&["bot", "assignments", &bot, "--json"]),
        json!({"type": "bot_assignments", "id": "cli-1", "botId": bot,
            "assignments": [assignment], "runs": {id.as_str(): run}})
    );
    assert_eq!(
        scratch.ok(&["bot", "assignments", &bot]),
        format!("{id}  queued  Check the inbox.\n")
    );
    assert_eq!(
        scratch.ok(&["bot", "status", &bot, &id]),
        format!("{id}  queued\n")
    );
    let mut status = run;
    status["type"] = json!("bot_assignment_run");
    status["id"] = json!("cli-1");
    status["botId"] = json!(bot);
    status["assignmentId"] = json!(id);
    assert_eq!(
        scratch.json(&["bot", "status", &bot, &id, "--json"]),
        status
    );
}

#[test]
fn bot_daily_sets_reads_and_turns_off_the_rule() {
    let scratch = Scratch::new("daily");
    scratch.start();
    let bot = scratch.bot();
    assert_eq!(scratch.ok(&["bot", "daily", &bot]), "no daily rule\n");
    scratch.refused(
        &["bot", "daily", &bot, "--text", "Check.", "--days", "1"],
        "days needs a time",
    );

    let rule = json!({"workKey": "daily", "text": "Check the inbox.", "time": "09:30",
        "days": [1, 2, 3]});
    assert_eq!(
        scratch.json(&[
            "bot",
            "daily",
            &bot,
            "--text",
            "Check the inbox.",
            "--time",
            "09:30",
            "--days",
            "1,2,3",
            "--json"
        ]),
        json!({"type": "bot_activation_daily", "id": "cli-2", "botId": bot, "daily": rule})
    );
    let said = "daily at 09:30 on days 1,2,3: Check the inbox.\n";
    assert_eq!(scratch.ok(&["bot", "daily", &bot]), said);
    let mut read = scratch.json(&["bot", "daily", &bot, "--json"]);
    let clock = read.as_object_mut().unwrap().remove("clock").unwrap();
    assert!(clock["time"].is_string() && clock["utcOffsetMinutes"].is_i64());
    assert_eq!(
        read,
        json!({"type": "bot_activation_daily", "id": "cli-1", "botId": bot, "daily": rule})
    );

    assert_eq!(
        scratch.ok(&["bot", "daily", &bot, "--text", "Check again."]),
        "daily at 00:00 UTC every day: Check again.\n"
    );
    let file = scratch.0.join("rule.txt");
    std::fs::write(&file, "Read the rule file.\nThen the rest.\n").unwrap();
    let file = file.to_str().unwrap();
    assert_eq!(
        scratch.ok(&["bot", "daily", &bot, "--text-file", file, "--time", "07:00"]),
        "daily at 07:00 every day: Read the rule file. …\n"
    );
    // A call that can't be right is refused before stdin is read.
    let usage = "usage: gentle-shell-server bot daily <bot id> [(--text <text> | --text-file \
                 <path|->) [--time HH:MM] [--days 0-6,…] | --off] [--json]";
    assert_eq!(
        scratch.run_without_reading_stdin(&["bot", "daily", &bot, "--off", "--text-file", "-"]),
        (1, format!("gentle-shell-server: {usage}\n"))
    );
    assert_eq!(
        scratch.ok(&["bot", "daily", &bot, "--off"]),
        "daily rule off\n"
    );
    assert_eq!(scratch.ok(&["bot", "daily", &bot]), "no daily rule\n");
}

#[test]
fn bot_delete_asks_for_yes_then_removes_the_bot() {
    let scratch = Scratch::new("delete");
    scratch.start();
    let bot = scratch.bot();
    let project = scratch.project();
    scratch.refused(
        &["bot", "delete", &bot],
        "deleting a bot removes it, its assignments, replies and scheduled work (its \
         conversations and saved sessions are kept); run it again with --yes",
    );
    assert_eq!(
        scratch.ok(&["bot", "list"]),
        format!("{bot}  Notes  {project}\n")
    );
    assert_eq!(
        scratch.json(&["bot", "delete", &bot, "--yes", "--json"]),
        json!({"type": "bot_deleted", "id": "cli-1", "botId": bot})
    );
    assert_eq!(scratch.ok(&["bot", "list"]), "no bots\n");
    let other = scratch.bot();
    assert_eq!(
        scratch.ok(&["bot", "delete", &other, "--yes"]),
        format!("deleted bot {other}\n")
    );
    assert_eq!(scratch.ok(&["bot", "list"]), "no bots\n");
}

/// Work recorded before its start failed is named, so the retry the error
/// suggests finds it instead of recording it again.
#[test]
fn bot_assign_start_failure_names_the_submission_and_a_retry_records_it_once() {
    let scratch = Scratch::new("gone");
    scratch.start();
    let folder = scratch.0.join("gone");
    std::fs::create_dir_all(&folder).unwrap();
    let cwd = dunce::canonicalize(&folder).unwrap();
    let bot = scratch.bot_in(cwd.to_str().unwrap());
    std::fs::remove_dir(&folder).unwrap();

    let (code, stdout, stderr) =
        scratch.run(&["bot", "assign", &bot, "--text", "Once.", "--start"]);
    let listed = scratch.json(&["bot", "assignments", &bot, "--json"]);
    let records = listed["assignments"].as_array().unwrap().clone();
    assert_eq!(records.len(), 1, "{listed}");
    let id = records[0]["id"].as_str().unwrap().to_string();
    let submission = records[0]["submissionId"].as_str().unwrap().to_string();
    let error = format!(
        "gentle-shell-server: assignment {id} (submission {submission}) is recorded but did not \
         start; start it with `gentle-shell-server bot start {bot} {id}`, or run this again with \
         --submission-id {submission} --start: the bot workspace is unavailable\n"
    );
    assert_eq!(
        (code, stdout, stderr),
        (
            1,
            format!("queued assignment {id} (submission {submission})\n"),
            error.clone()
        )
    );
    assert_eq!(
        scratch.ok(&["bot", "status", &bot, &id]),
        format!("{id}  notDelivered  the bot workspace is unavailable\n")
    );

    // The retry, as the error says, with --json: the submission on stdout.
    let (code, stdout, stderr) = scratch.run(&[
        "bot",
        "assign",
        &bot,
        "--text",
        "Once.",
        "--submission-id",
        &submission,
        "--start",
        "--json",
    ]);
    assert_eq!((code, stderr), (1, error));
    assert_eq!(stdout.lines().count(), 1, "{stdout}");
    assert_eq!(
        serde_json::from_str::<Value>(&stdout).unwrap(),
        json!({"type": "bot_assignment_submitted", "id": "cli-1", "assignment": records[0]})
    );
    let listed = scratch.json(&["bot", "assignments", &bot, "--json"]);
    assert_eq!(listed["assignments"], json!(records));
    // A replay of work whose start was tried says how it stands, not queued.
    assert_eq!(
        scratch.ok(&[
            "bot",
            "assign",
            &bot,
            "--text",
            "Once.",
            "--submission-id",
            &submission
        ]),
        format!(
            "assignment {id} (submission {submission}): notDelivered  the bot workspace is \
             unavailable\n"
        )
    );
}

/// A stand-in for the server on `scratch`'s endpoint, for `connections`
/// connections one after another: it greets each with `hello`, answers
/// each request with what `answer` gives, and closes the connection when it
/// gives nothing. A connection that doesn't come within 20 seconds fails
/// the test when it joins the stand-in.
fn stand_in(
    scratch: &Scratch,
    connections: usize,
    hello: Value,
    answer: impl Fn(&Value) -> Option<Value> + Send + 'static,
) -> std::thread::JoinHandle<()> {
    let state = scratch.0.join("state");
    std::fs::create_dir_all(&state).unwrap();
    let listener = UnixListener::bind(state.join("server.sock")).unwrap();
    listener.set_nonblocking(true).unwrap();
    std::thread::spawn(move || {
        for _ in 0..connections {
            let until = Instant::now() + Duration::from_secs(20);
            let stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(Instant::now() < until, "the command never connected");
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => panic!("{error}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
            let mut out = stream;
            let greeting: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
            assert_eq!(greeting["type"], "hello");
            writeln!(out, "{hello}").unwrap();
            for line in lines {
                let request: Value = serde_json::from_str(&line.unwrap()).unwrap();
                match answer(&request) {
                    Some(answer) => writeln!(out, "{answer}").unwrap(),
                    None => break,
                }
            }
        }
    })
}

const STAND_IN_BOT: &str = "0123456789abcdef";
const STAND_IN_ASSIGNMENT: &str = "fedcba9876543210";

/// A server that records a submission, then closes the connection on the
/// next request (a start or a status read).
fn records_then_closes(scratch: &Scratch) -> std::thread::JoinHandle<()> {
    let hello = json!({"type": "hello", "version": 1, "botAssignments": true,
        "botAssignmentRuns": true});
    stand_in(scratch, 1, hello, |request| {
        (request["type"] == "bot_assignment_submit").then(|| {
            json!({"type": "bot_assignment_submitted", "id": request["id"], "assignment": {
                "id": STAND_IN_ASSIGNMENT, "botId": STAND_IN_BOT,
                "submissionId": request["submissionId"], "text": request["text"],
                "state": "queued"}})
        })
    })
}

/// A start whose answer never comes may have happened: the error says to
/// check before starting again, not that it did not start.
#[test]
fn bot_assign_start_without_an_answer_says_the_work_may_have_started() {
    let scratch = Scratch::new("maybe");
    let server = records_then_closes(&scratch);
    let (code, stdout, stderr) = scratch.run(&[
        "bot",
        "assign",
        STAND_IN_BOT,
        "--text",
        "Once.",
        "--submission-id",
        "s1",
        "--start",
    ]);
    server.join().unwrap();
    let recorded = format!("assignment {STAND_IN_ASSIGNMENT} (submission s1)");
    assert_eq!(
        (code, stdout, stderr),
        (
            1,
            format!("queued {recorded}\n"),
            format!(
                "gentle-shell-server: {recorded} is recorded and may have started; check with \
                 `gentle-shell-server bot status {STAND_IN_BOT} {STAND_IN_ASSIGNMENT}` before \
                 starting it again: the server closed the connection\n"
            )
        )
    );
}

/// Work the server confirmed is recorded, whether or not its run can be
/// read afterwards: it is named and the command succeeds.
#[test]
fn bot_assign_succeeds_when_only_the_run_read_after_it_fails() {
    let scratch = Scratch::new("unread");
    let server = records_then_closes(&scratch);
    let (code, stdout, stderr) = scratch.run(&[
        "bot",
        "assign",
        STAND_IN_BOT,
        "--text",
        "Once.",
        "--submission-id",
        "s1",
    ]);
    server.join().unwrap();
    let recorded = format!("assignment {STAND_IN_ASSIGNMENT} (submission s1)");
    assert_eq!(
        (code, stdout, stderr),
        (
            0,
            format!("queued {recorded}\n"),
            format!(
                "gentle-shell-server: {recorded} is recorded, but its run can't be read: the \
                 server closed the connection\n"
            )
        )
    );
}

/// Unix seconds now.
fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

/// The machine's local time at `at`, from the C library.
fn local_tm(at: i64) -> libc::tm {
    let time = at as libc::time_t;
    // SAFETY: `localtime_r` only writes the `tm` it is given.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    assert!(!unsafe { libc::localtime_r(&time, &mut tm) }.is_null());
    tm
}

/// `YYYY-MM-DD HH:MM` on the machine's clock.
fn local_text(at: i64) -> String {
    let tm = local_tm(at);
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min
    )
}

/// The minute of the machine's day `hours` from now: a schedule at it is
/// hours away from coming due, so nothing runs while a test does.
fn local_minute(hours: i64) -> i64 {
    let tm = local_tm(unix_now() + hours * 3600);
    i64::from(tm.tm_hour * 60 + tm.tm_min)
}

fn clock_text(minute: i64) -> String {
    format!("{:02}:{:02}", minute / 60, minute % 60)
}

/// Local times `hours` from now, ascending, joined with commas.
fn times_away(hours: &[i64]) -> String {
    let mut minutes: Vec<i64> = hours.iter().map(|h| local_minute(*h)).collect();
    minutes.sort_unstable();
    let times: Vec<String> = minutes.into_iter().map(clock_text).collect();
    times.join(",")
}

/// A two-hour window within a day, 6 to 8 hours before or after now.
fn window_away() -> (String, String) {
    [-7, 7]
        .into_iter()
        .map(|hours| local_minute(hours) - 60)
        .find(|from| (0..=24 * 60 - 1 - 120).contains(from))
        .map(|from| (clock_text(from), clock_text(from + 120)))
        .expect("one of two windows 12 hours apart misses midnight")
}

const SCHEDULE_SET: &str = "usage: gentle-shell-server bot schedule set <bot id> --key <key> \
    (--text <text> | --text-file <path|->) (--rule <json> | --rule-file <path|-> \
    | --every <N>m|<N>h [--from HH:MM --to HH:MM] [--days 0-6,…] \
    | --at HH:MM,… [--days 0-6,…] \
    | --every-days <N> --start YYYY-MM-DD --at HH:MM,… \
    | --weekly <N> --days 0-6,… --start YYYY-MM-DD --at HH:MM,… \
    | --monthly <1-31|last|first-mon…last-sat> [--months <N> --start YYYY-MM-DD] --at HH:MM,… \
    | --random <N> --from HH:MM --to HH:MM [--days 0-6,…]) [--json]";

/// Each shortcut stores the rule it stands for, `--rule` stores its JSON,
/// and a ninth schedule is refused.
#[test]
fn bot_schedule_set_stores_each_shortcuts_rule_and_list_reads_them_back() {
    let scratch = Scratch::new("shortcuts");
    scratch.start();
    let bot = scratch.bot();
    let (from, to) = window_away();
    let at = times_away(&[5]);
    let twice = times_away(&[5, 9]);
    let raw = json!({"kind": "monthly", "on": {"day": 15}, "times": [at]}).to_string();
    let cases: Vec<(&str, Vec<&str>, Value)> = vec![
        (
            "often",
            vec![
                "--every",
                "2h",
                "--from",
                &from,
                "--to",
                &to,
                "--days",
                "1,2,3,4,5",
            ],
            json!({"kind": "interval", "every": 120, "window": {"from": from, "to": to},
                "days": [1, 2, 3, 4, 5]}),
        ),
        (
            "twice",
            vec!["--at", &twice, "--days", "0,6"],
            json!({"kind": "times", "times": twice.split(',').collect::<Vec<_>>(),
                "days": [0, 6]}),
        ),
        (
            "fortnight",
            vec!["--every-days", "15", "--start", "2024-01-01", "--at", &at],
            json!({"kind": "every_days", "every": 15, "from": "2024-01-01", "times": [at]}),
        ),
        (
            "biweekly",
            vec![
                "--weekly",
                "2",
                "--days",
                "1,4",
                "--start",
                "2024-01-01",
                "--at",
                &at,
            ],
            json!({"kind": "weekly", "every": 2, "days": [1, 4], "times": [at],
                "from": "2024-01-01"}),
        ),
        (
            "first-monday",
            vec![
                "--monthly",
                "first-mon",
                "--months",
                "2",
                "--start",
                "2024-01-01",
                "--at",
                &at,
            ],
            json!({"kind": "monthly", "on": {"nth": 1, "weekday": 1}, "times": [at],
                "every": 2, "from": "2024-01-01"}),
        ),
        (
            "month-end",
            vec!["--monthly", "last", "--at", &at],
            json!({"kind": "monthly", "on": "last", "times": [at]}),
        ),
        (
            "random",
            vec!["--random", "3", "--from", &from, "--to", &to, "--days", "2"],
            json!({"kind": "random", "window": {"from": from, "to": to}, "count": 3,
                "days": [2]}),
        ),
        (
            "raw",
            vec!["--rule", &raw],
            serde_json::from_str(&raw).unwrap(),
        ),
    ];
    let mut stored = Vec::new();
    for (key, rule_args, rule) in &cases {
        let mut args = vec![
            "bot", "schedule", "set", &bot, "--key", key, "--text", "Check.",
        ];
        args.extend(rule_args);
        args.push("--json");
        let answer = scratch.json(&args);
        assert_eq!(answer["type"], "bot_schedule", "{answer}");
        assert_eq!(answer["botId"], json!(bot));
        let schedule = json!({"key": key, "text": "Check.", "rule": rule});
        let shown = &answer["schedule"];
        assert_eq!(
            json!({"key": shown["key"], "text": shown["text"], "rule": shown["rule"]}),
            schedule
        );
        stored.push(schedule);
    }
    // A ninth, valid on its own (the month's last Friday), is the server's to refuse.
    let ninth = [
        "bot",
        "schedule",
        "set",
        &bot,
        "--key",
        "ninth",
        "--text",
        "Check.",
        "--monthly",
        "last-fri",
        "--at",
        &at,
    ];
    scratch.refused(
        &ninth,
        "schedules must be a list of up to 8, each with its own key",
    );
    let listed = scratch.json(&["bot", "schedule", "list", &bot, "--json"]);
    assert_eq!(listed["type"], "bot_schedules");
    assert!(listed["clock"]["time"].is_string(), "{listed}");
    let read: Vec<Value> = listed["schedules"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            assert_eq!(s["next"].as_array().unwrap().len(), 3, "{s}");
            assert_eq!((&s["skipped"], &s["error"]), (&json!([]), &Value::Null));
            json!({"key": s["key"], "text": s["text"], "rule": s["rule"]})
        })
        .collect();
    assert_eq!(read, stored);
}

/// What can't be a schedule is refused before anything is sent, with the
/// rule's own reason; two rule sources, before stdin is read.
#[test]
fn bot_schedule_set_refuses_invalid_rules_and_conflicting_sources_and_stores_nothing() {
    let scratch = Scratch::new("refused");
    scratch.start();
    let bot = scratch.bot();
    let set = |rest: &[&str]| -> Vec<String> {
        let mut args = vec!["bot", "schedule", "set", &bot, "--key", "k"];
        args.extend(rest);
        args.into_iter().map(str::to_string).collect()
    };
    let refused = |rest: &[&str], error: &str| {
        let args = set(rest);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        scratch.refused(&args, error);
    };
    refused(
        &["--text", "Go.", "--every", "4m"],
        "every must be 5 to 10080 minutes",
    );
    refused(
        &["--text", "Go.", "--rule", r#"{"kind":"cron","every":5}"#],
        "rule kind must be interval, times, every_days, weekly, monthly or random",
    );
    refused(
        &["--text", "Go.", "--at", "9:00"],
        "times must be 1 to 24 HH:MM times, ascending",
    );
    refused(
        &[
            "--text",
            "Go.",
            "--weekly",
            "1",
            "--days",
            "3,1",
            "--start",
            "2024-01-01",
            "--at",
            "09:00",
        ],
        "days must be weekdays from 0 (Sunday) to 6, ascending, at least one",
    );
    refused(
        &[
            "--text",
            "Go.",
            "--monthly",
            "last",
            "--start",
            "2024-01-01",
            "--at",
            "09:00",
        ],
        "monthly rule must contain on and times, and optionally every with from",
    );
    refused(
        &["--text", "Go.", "--every", "30"],
        "--every takes minutes or hours, like 30m or 2h; got \"30\"",
    );
    refused(
        &["--text", "Go.", "--monthly", "1st", "--at", "09:00"],
        "--monthly takes a day of the month (1-31), last, or first, second, third, fourth or \
         last and a weekday, like first-mon or last-fri; got \"1st\"",
    );
    let args = [
        "bot", "schedule", "set", &bot, "--key", "a b", "--text", "Go.", "--at", "09:00",
    ];
    scratch.refused(
        &args,
        "key must be 1 to 64 ASCII letters, digits, dots, underscores or hyphens",
    );
    let (code, stdout, stderr) = scratch.run(
        &set(&["--text", "Go.", "--rule", "every day"])
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
    );
    assert_eq!((code, stdout.as_str()), (1, ""));
    assert!(
        stderr.starts_with("gentle-shell-server: the rule must be JSON ("),
        "{stderr}"
    );
    // Two rule sources, a shortcut's missing or foreign option, or stdin
    // for both: refused before stdin is read.
    for rest in [
        &["--text", "Go.", "--rule-file", "-", "--every", "30m"][..],
        &["--text-file", "-", "--rule-file", "-"],
        &["--text-file", "-", "--every", "30m", "--at", "09:00"],
        &["--text-file", "-", "--every-days", "2", "--at", "09:00"],
        &["--text-file", "-", "--rule", "{}", "--days", "1"],
        &["--text-file", "-", "--random", "2", "--from", "09:00"],
        &["--text-file", "-"],
        &["--rule-file", "-", "--at", "09:00"],
    ] {
        let args = set(rest);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        assert_eq!(
            scratch.run_without_reading_stdin(&args),
            (1, format!("gentle-shell-server: {SCHEDULE_SET}\n")),
            "{rest:?}"
        );
    }
    // The rule from stdin, once nothing else wants it.
    let (code, _, stderr) = scratch.run_with(
        &set(&["--text", "Go.", "--rule-file", "-"])
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        Some(r#"{"kind":"interval","every":3}"#),
    );
    assert_eq!(
        (code, stderr.as_str()),
        (1, "gentle-shell-server: every must be 5 to 10080 minutes\n")
    );
    assert_eq!(
        scratch.ok(&["bot", "schedule", "list", &bot]),
        "no schedules\n"
    );
}

/// One line per schedule: key, rule, next runs on this machine's clock,
/// the text's first line; removal by key.
#[test]
fn bot_schedule_list_shows_each_schedule_on_a_line_and_remove_takes_it_out() {
    let scratch = Scratch::new("schedules");
    scratch.start();
    let bot = scratch.bot();
    let twice = times_away(&[5, 9]);
    let (from, to) = window_away();
    let set_morning = scratch.ok(&[
        "bot",
        "schedule",
        "set",
        &bot,
        "--key",
        "morning",
        "--text",
        "Review the notes.\nThen the inbox.",
        "--at",
        &twice,
    ]);
    let set_often = scratch.ok(&[
        "bot", "schedule", "set", &bot, "--key", "often", "--text", "Check.", "--every", "2h",
        "--from", &from, "--to", &to, "--days", "1,2",
    ]);
    let listed = scratch.json(&["bot", "schedule", "list", &bot, "--json"]);
    let next = |i: usize| -> String {
        let next = listed["schedules"][i]["next"].as_array().unwrap();
        let times: Vec<String> = next
            .iter()
            .map(|o| local_text(o["at"].as_i64().unwrap()))
            .collect();
        times.join(", ")
    };
    let morning = format!(
        "morning  at {twice}  next {}  Review the notes. …\n",
        next(0)
    );
    let often = format!(
        "often  every 2h {from}-{to} on days 1,2  next {}  Check.\n",
        next(1)
    );
    assert_eq!((set_morning, set_often), (morning.clone(), often.clone()));
    assert_eq!(
        scratch.ok(&["bot", "schedule", "list", &bot]),
        format!("{morning}{often}")
    );

    assert_eq!(
        scratch.ok(&["bot", "schedule", "remove", &bot, "often"]),
        "removed schedule often\n"
    );
    scratch.refused(
        &["bot", "schedule", "remove", &bot, "often"],
        "private bot schedule not found",
    );
    assert_eq!(scratch.ok(&["bot", "schedule", "list", &bot]), morning);
    assert_eq!(
        scratch.json(&["bot", "schedule", "remove", &bot, "morning", "--json"]),
        json!({"type": "bot_schedule_removed", "id": "cli-1", "botId": bot, "key": "morning"})
    );
    assert_eq!(
        scratch.ok(&["bot", "schedule", "list", &bot]),
        "no schedules\n"
    );
    scratch.refused(
        &["bot", "schedule", "list"],
        "usage: gentle-shell-server bot schedule list <bot id> [--json]",
    );
}

/// A schedule this version can't read (a newer server's rule): `--json`
/// prints the server's answer as it is; the human list shows the others,
/// names it, and fails; a set the server saved succeeds with a note.
#[test]
fn a_schedule_this_version_cannot_read_is_printed_as_json_and_named_otherwise() {
    let scratch = Scratch::new("newer");
    // 2026-12-11 09:00 UTC.
    let at = 1_796_979_600;
    let known = json!({"key": "morning", "text": "Review.",
        "rule": {"kind": "times", "times": ["09:00"]},
        "next": [{"at": at, "id": format!("at-{}", at / 60)}], "skipped": [], "error": null});
    let newer = json!({"key": "later", "text": "Later.",
        "rule": {"kind": "cron", "expression": "0 9 * * *"},
        "next": [], "skipped": [], "error": null});
    let listed = json!({"type": "bot_schedules", "botId": STAND_IN_BOT,
        "schedules": [known, newer.clone()], "clock": {"time": "08:00", "utcOffsetMinutes": 0}});
    let saved = json!({"type": "bot_schedule", "botId": STAND_IN_BOT, "schedule": newer});
    let hello = json!({"type": "hello", "version": 1, "botSchedules": true});
    let answers = (listed.clone(), saved);
    let server = stand_in(&scratch, 3, hello, move |request| {
        let mut answer = match request["type"].as_str() {
            Some("bot_schedule_list") => answers.0.clone(),
            Some("bot_schedule_set") => answers.1.clone(),
            _ => return None,
        };
        answer["id"] = request["id"].clone();
        Some(answer)
    });
    let mut expected = listed;
    expected["id"] = json!("cli-1");
    assert_eq!(
        scratch.json(&["bot", "schedule", "list", STAND_IN_BOT, "--json"]),
        expected
    );
    assert_eq!(
        scratch.run(&["bot", "schedule", "list", STAND_IN_BOT]),
        (
            1,
            format!(
                "morning  at 09:00  next {}  Review.\nlater  can't be shown here; --json prints \
                 it\n",
                local_text(at)
            ),
            "gentle-shell-server: schedule later: the server sent an invalid schedule: rule \
             kind must be interval, times, every_days, weekly, monthly or random\n\
             gentle-shell-server: 1 of 2 schedules can't be shown here (a newer server's \
             rule?); --json prints them as the server sent them\n"
                .to_string()
        )
    );
    assert_eq!(
        scratch.run(&[
            "bot",
            "schedule",
            "set",
            STAND_IN_BOT,
            "--key",
            "later",
            "--text",
            "Later.",
            "--at",
            "09:00"
        ]),
        (
            0,
            "saved schedule later\n".to_string(),
            "gentle-shell-server: the schedule is saved, but it can't be shown here; --json \
             prints it (the server sent an invalid schedule: rule kind must be interval, \
             times, every_days, weekly, monthly or random)\n"
                .to_string()
        )
    );
    server.join().unwrap();
}

/// A server whose `hello` lacks `botSchedules` gets no schedule request:
/// each command says to restart it.
#[test]
fn bot_schedule_commands_need_a_server_that_offers_schedules() {
    let scratch = Scratch::new("older");
    let hello = json!({"type": "hello", "version": 1, "botDefinitions": true,
        "botActivations": true});
    let server = stand_in(&scratch, 3, hello, |request| panic!("sent {request}"));
    let restart = |what: &str| {
        format!(
            "the server running here can't {what} (its hello has no botSchedules); restart it \
             to run this version: `gentle-shell-server stop`, then `gentle-shell-server start`"
        )
    };
    scratch.refused(
        &["bot", "schedule", "list", STAND_IN_BOT],
        &restart("list private bot schedules"),
    );
    scratch.refused(
        &[
            "bot",
            "schedule",
            "set",
            STAND_IN_BOT,
            "--key",
            "k",
            "--text",
            "Go.",
            "--at",
            "09:00",
        ],
        &restart("keep private bot schedules"),
    );
    scratch.refused(
        &["bot", "schedule", "remove", STAND_IN_BOT, "k"],
        &restart("remove private bot schedules"),
    );
    server.join().unwrap();
}

#[test]
fn bot_event_admits_an_occurrence_once_and_starts_it() {
    let scratch = Scratch::new("event");
    scratch.start();
    // A workspace that is gone: the start fails, so no agent is launched.
    let folder = scratch.0.join("gone");
    std::fs::create_dir_all(&folder).unwrap();
    let cwd = dunce::canonicalize(&folder).unwrap();
    let bot = scratch.bot_in(cwd.to_str().unwrap());
    std::fs::remove_dir(&folder).unwrap();

    let event = |text: &str, json: bool| {
        let mut args = vec![
            "bot",
            "event",
            &bot,
            "--work-key",
            "upstream",
            "--occurrence-id",
            "rev-0123abcd",
            "--text",
            text,
        ];
        if json {
            args.push("--json");
        }
        scratch.run(&args)
    };
    let (code, stdout, stderr) = event("Review the change.", true);
    assert_eq!((code, stderr.as_str()), (0, ""), "{stdout}");
    let queued: Value = serde_json::from_str(&stdout).unwrap();
    let id = queued["assignment"]["id"].as_str().unwrap().to_string();
    assert_eq!(
        queued,
        json!({"type": "bot_activation_queued", "id": "cli-1", "assignment": {
            "id": id, "botId": bot, "submissionId": "activation:upstream:rev-0123abcd",
            "text": "Review the change.", "state": "queued"}})
    );
    // The server started it once, before answering: here, the workspace is
    // gone.
    assert_eq!(
        scratch.ok(&["bot", "status", &bot, &id]),
        format!("{id}  notDelivered  the bot workspace is unavailable\n")
    );

    // The same occurrence again, even with other text, is the same work,
    // and says how its run stands.
    let replayed = format!(
        "assignment {id} (submission activation:upstream:rev-0123abcd): notDelivered  the bot \
         workspace is unavailable\n"
    );
    assert_eq!(event("Other text.", false), (0, replayed, String::new()));
    let listed = scratch.json(&["bot", "assignments", &bot, "--json"]);
    assert_eq!(listed["assignments"], json!([queued["assignment"]]));

    // A key the relay refuses is refused before it is sent: nothing recorded.
    scratch.refused(
        &[
            "bot",
            "event",
            &bot,
            "--work-key",
            "up stream",
            "--occurrence-id",
            "rev-1",
            "--text",
            "Review.",
        ],
        "workKey must be 1 to 64 ASCII letters, digits, dots, underscores or hyphens",
    );
    scratch.refused(
        &[
            "bot",
            "event",
            &bot,
            "--work-key",
            "upstream",
            "--text",
            "Review.",
        ],
        "usage: gentle-shell-server bot event <bot id> --work-key <key> --occurrence-id <id> \
         (--text <text> | --text-file <path|->) [--json]",
    );
    let listed = scratch.json(&["bot", "assignments", &bot, "--json"]);
    assert_eq!(listed["assignments"], json!([queued["assignment"]]));
}

/// The session list the bot commands sit beside answers as before.
#[test]
fn list_still_names_the_sessions_as_before() {
    let scratch = Scratch::new("sessions");
    scratch.start();
    assert_eq!(scratch.ok(&["list"]), "no sessions\n");
    assert_eq!(scratch.ok(&["list", "--json"]), "[]\n");
    scratch.refused(
        &["list", "--bots"],
        "usage: gentle-shell-server list [--json]",
    );
}
