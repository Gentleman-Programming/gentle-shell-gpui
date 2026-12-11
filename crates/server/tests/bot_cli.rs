//! `gentle-shell-server bot …` as the machine's owner (or an agent they
//! asked) runs it: through the server's local endpoint, with the relay
//! requests Gentle Shell Desktop sends. No agent is started.
#![cfg(unix)]

use std::io::Write as _;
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
