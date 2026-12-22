//! `gentle-shell-server bot …`: this machine's private bots from a
//! terminal, for its owner or an agent they ask. It joins the running
//! server through its local endpoint, as `list` does (it never starts one),
//! and sends the relay requests Gentle Shell Desktop sends, each checked by
//! the relay's own validation first and only where the server's `hello`
//! offers it. It grants nothing the owner can't already do from the app.
//! Output is one line per item, or with `--json` the server's answer as one
//! JSON value.

use std::io::Read as _;
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, anyhow, bail};
use pi_rpc::remote::Connection;
use pi_rpc::remote::relay::{self, BotAssignment, BotDailyActivation, BotReply, DeviceMessage};
use pi_rpc::remote::schedule::BotSchedule;
use serde_json::{Value, json};

use crate::paths::Paths;
use crate::{activations, local, service};

/// How long the server may take to answer; a start launches an agent.
const DEADLINE: Duration = Duration::from_secs(60);

const USAGE: &str = "usage: gentle-shell-server bot \
    list|create|delete|assign|assignments|start|status|daily|schedule|event …; see \
    gentle-shell-server help";
const LIST: &str = "usage: gentle-shell-server bot list [--json]";
const CREATE: &str = "usage: gentle-shell-server bot create --name <name> --cwd <folder> \
    (--instructions <text> | --instructions-file <path|->) [--json]";
const DELETE: &str = "usage: gentle-shell-server bot delete <bot id> --yes [--json]";
const ASSIGN: &str = "usage: gentle-shell-server bot assign <bot id> \
    (--text <text> | --text-file <path|->) [--submission-id <id>] [--start] [--json]";
const ASSIGNMENTS: &str = "usage: gentle-shell-server bot assignments <bot id> [--json]";
const START: &str = "usage: gentle-shell-server bot start <bot id> <assignment id> [--json]";
const STATUS: &str = "usage: gentle-shell-server bot status <bot id> <assignment id> [--json]";
const DAILY: &str = "usage: gentle-shell-server bot daily <bot id> \
    [(--text <text> | --text-file <path|->) [--time HH:MM] [--days 0-6,…] | --off] [--json]";
const SCHEDULE: &str =
    "usage: gentle-shell-server bot schedule list|set|remove …; see gentle-shell-server help";
const SCHEDULE_LIST: &str = "usage: gentle-shell-server bot schedule list <bot id> [--json]";
const SCHEDULE_SET: &str = "usage: gentle-shell-server bot schedule set <bot id> --key <key> \
    (--text <text> | --text-file <path|->) (--rule <json> | --rule-file <path|-> \
    | --every <N>m|<N>h [--from HH:MM --to HH:MM] [--days 0-6,…] \
    | --at HH:MM,… [--days 0-6,…] \
    | --every-days <N> --start YYYY-MM-DD --at HH:MM,… \
    | --weekly <N> --days 0-6,… --start YYYY-MM-DD --at HH:MM,… \
    | --monthly <1-31|last|first-mon…last-sat> [--months <N> --start YYYY-MM-DD] --at HH:MM,… \
    | --random <N> --from HH:MM --to HH:MM [--days 0-6,…]) [--json]";
const SCHEDULE_REMOVE: &str =
    "usage: gentle-shell-server bot schedule remove <bot id> <key> [--json]";
const EVENT: &str = "usage: gentle-shell-server bot event <bot id> --work-key <key> \
    --occurrence-id <id> (--text <text> | --text-file <path|->) [--json]";

/// The random bytes of a submission id `assign` makes, as `cli-<hex>`.
const SUBMISSION_ID_BYTES: usize = 16;

/// What the app's confirmation says before a deletion.
const DELETE_WHY: &str = "deleting a bot removes it, its assignments, replies and scheduled \
    work (its conversations and saved sessions are kept); run it again with --yes";

pub fn bot(paths: &Paths, args: &[String]) -> Result<()> {
    let Some((command, rest)) = args.split_first() else {
        bail!(USAGE);
    };
    match command.as_str() {
        "list" => list(paths, &Args::parse(rest, 0, &[], &[], LIST)?),
        "create" => create(paths, &Args::parse(rest, 0, &CREATE_VALUES, &[], CREATE)?),
        "delete" => delete(paths, &Args::parse(rest, 1, &[], &["--yes"], DELETE)?),
        "assign" => assign(
            paths,
            &Args::parse(rest, 1, &ASSIGN_VALUES, &["--start"], ASSIGN)?,
        ),
        "assignments" => assignments(paths, &Args::parse(rest, 1, &[], &[], ASSIGNMENTS)?),
        "start" => run(paths, &Args::parse(rest, 2, &[], &[], START)?, true),
        "status" => run(paths, &Args::parse(rest, 2, &[], &[], STATUS)?, false),
        "daily" => daily(
            paths,
            &Args::parse(rest, 1, &DAILY_VALUES, &["--off"], DAILY)?,
        ),
        "schedule" => schedule(paths, rest),
        "event" => event(paths, &Args::parse(rest, 1, &EVENT_VALUES, &[], EVENT)?),
        _ => bail!(USAGE),
    }
}

fn schedule(paths: &Paths, args: &[String]) -> Result<()> {
    let Some((command, rest)) = args.split_first() else {
        bail!(SCHEDULE);
    };
    match command.as_str() {
        "list" => schedule_list(paths, &Args::parse(rest, 1, &[], &[], SCHEDULE_LIST)?),
        "set" => schedule_set(
            paths,
            &Args::parse(rest, 1, &SCHEDULE_VALUES, &[], SCHEDULE_SET)?,
        ),
        "remove" => schedule_remove(paths, &Args::parse(rest, 2, &[], &[], SCHEDULE_REMOVE)?),
        _ => bail!(SCHEDULE),
    }
}

const CREATE_VALUES: [&str; 4] = ["--name", "--cwd", "--instructions", "--instructions-file"];
const ASSIGN_VALUES: [&str; 3] = ["--text", "--text-file", "--submission-id"];
const DAILY_VALUES: [&str; 4] = ["--text", "--text-file", "--time", "--days"];
const EVENT_VALUES: [&str; 4] = ["--work-key", "--occurrence-id", "--text", "--text-file"];
const SCHEDULE_VALUES: [&str; 16] = [
    "--key",
    "--text",
    "--text-file",
    "--rule",
    "--rule-file",
    "--every",
    "--at",
    "--every-days",
    "--weekly",
    "--monthly",
    "--random",
    "--from",
    "--to",
    "--days",
    "--start",
    "--months",
];

/// The rule sources of `schedule set`: exactly one is given.
const RULE_SOURCES: [&str; 7] = [
    "--rule",
    "--rule-file",
    "--every",
    "--every-days",
    "--weekly",
    "--monthly",
    "--random",
];

/// Each rule shortcut, the options it needs and those it may take. `--at`
/// alone is a rule of its own (`times`); beside another, it is its times.
const SHORTCUTS: [(&str, &[&str], &[&str]); 6] = [
    ("--every", &[], &["--from", "--to", "--days"]),
    ("--at", &[], &["--days"]),
    ("--every-days", &["--start", "--at"], &[]),
    ("--weekly", &["--days", "--start", "--at"], &[]),
    ("--monthly", &["--at"], &["--months", "--start"]),
    ("--random", &["--from", "--to"], &["--days"]),
];
const SHORTCUT_OPTIONS: [&str; 6] = ["--at", "--from", "--to", "--days", "--start", "--months"];

/// How `--monthly` names the nth weekday of a month, and the weekdays.
const NTH: [(&str, i64); 5] = [
    ("first", 1),
    ("second", 2),
    ("third", 3),
    ("fourth", 4),
    ("last", -1),
];
const WEEKDAYS: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];

/// A subcommand's arguments: its positional ones, options with a value,
/// and switches (`--json` for every one).
struct Args {
    positional: Vec<String>,
    values: Vec<(&'static str, String)>,
    switches: Vec<&'static str>,
}

impl Args {
    fn parse(
        args: &[String],
        positional: usize,
        valued: &[&'static str],
        switches: &[&'static str],
        usage: &str,
    ) -> Result<Self> {
        let mut parsed = Self {
            positional: Vec::new(),
            values: Vec::new(),
            switches: Vec::new(),
        };
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            if let Some(name) = valued.iter().find(|name| **name == arg) {
                let value = args.next().ok_or_else(|| anyhow!("{usage}"))?;
                if parsed.value(name).is_some() {
                    bail!("{usage}");
                }
                parsed.values.push((name, value.clone()));
            } else if let Some(name) = switches.iter().chain(&["--json"]).find(|n| **n == arg) {
                parsed.switches.push(name);
            } else if arg.starts_with('-') || parsed.positional.len() == positional {
                bail!("{usage}");
            } else {
                parsed.positional.push(arg.clone());
            }
        }
        if parsed.positional.len() != positional {
            bail!("{usage}");
        }
        Ok(parsed)
    }

    fn value(&self, name: &str) -> Option<&str> {
        let found = self.values.iter().find(|(given, _)| *given == name);
        found.map(|(_, value)| value.as_str())
    }

    fn has(&self, name: &str) -> bool {
        self.switches.contains(&name)
    }

    /// The text of `--<inline>`, or of the file (`-`: stdin) `--<file>` names.
    fn text(&self, inline: &str, file: &str, usage: &str) -> Result<Option<String>> {
        match (self.value(inline), self.value(file)) {
            (Some(_), Some(_)) => bail!("{usage}"),
            (Some(text), None) => Ok(Some(text.to_string())),
            (None, Some("-")) => {
                let mut text = String::new();
                std::io::stdin()
                    .read_to_string(&mut text)
                    .context("could not read stdin")?;
                Ok(Some(text))
            }
            (None, Some(path)) => std::fs::read_to_string(path)
                .with_context(|| format!("could not read {path}"))
                .map(Some),
            (None, None) => Ok(None),
        }
    }
}

/// The owner's connection to the running server.
struct Owner {
    connection: Connection,
    hello: Value,
    /// What the server sends, in order, from one reader thread.
    answers: mpsc::Receiver<Value>,
    requests: u32,
}

/// A final answer: the server's refusal, or a request the relay's
/// validation refuses. Trying the same again can't change it.
#[derive(Debug)]
struct Refusal(String);

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refusal {}

fn refused(error: &anyhow::Error) -> bool {
    error.downcast_ref::<Refusal>().is_some()
}

/// Refuse what a server's `hello` doesn't offer with `flag`.
fn offered(hello: &Value, flag: &str, what: &str) -> Result<()> {
    if hello[flag] == true {
        return Ok(());
    }
    bail!(
        "the server running here can't {what} (its hello has no {flag}); restart it to run \
         this version: `gentle-shell-server stop`, then `gentle-shell-server start`"
    )
}

impl Owner {
    fn join(paths: &Paths) -> Result<Self> {
        let socket = local::connect(paths).map_err(|error| {
            anyhow!("no server runs here ({error:#}); `gentle-shell-server start` starts one")
        })?;
        let (connection, hello) = service::greeted(socket)?;
        let incoming = connection.incoming();
        let (sent, answers) = mpsc::channel();
        std::thread::spawn(move || {
            while let Ok(message) = incoming.recv_blocking() {
                if sent.send(message).is_err() {
                    return;
                }
            }
        });
        Ok(Self {
            connection,
            hello,
            answers,
            requests: 0,
        })
    }

    fn offers(&self, flag: &str, what: &str) -> Result<()> {
        offered(&self.hello, flag, what)
    }

    fn id(&mut self) -> String {
        self.requests += 1;
        format!("cli-{}", self.requests)
    }

    /// Send `request`, once the relay's validation takes it, and wait for
    /// its answer of type `kind`, all within [`DEADLINE`]; a refusal is a
    /// [`Refusal`].
    fn ask(&self, request: &Value, kind: &str) -> Result<Value> {
        DeviceMessage::parse(request).map_err(Refusal)?;
        self.connection.send(request)?;
        let until = Instant::now() + DEADLINE;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            let answer = match self.answers.recv_timeout(left) {
                Ok(answer) => answer,
                Err(mpsc::RecvTimeoutError::Timeout) => bail!(
                    "the server did not answer {} within {DEADLINE:?}",
                    request["type"]
                ),
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    bail!("the server closed the connection")
                }
            };
            if answer["id"] != request["id"] {
                continue;
            }
            if answer["type"] == "error" {
                let why = answer["message"].as_str();
                return Err(Refusal(why.unwrap_or("the server gave no reason").into()).into());
            }
            let echoes = ["botId", "assignmentId"].iter().all(|key| {
                answer
                    .get(key)
                    .is_none_or(|value| request.get(key).is_none_or(|asked| asked == value))
            });
            if answer["type"] != kind || !echoes {
                bail!(
                    "the server sent an unexpected answer to {}",
                    request["type"]
                );
            }
            return Ok(answer);
        }
    }
}

/// `answer`, as `--json` prints it.
fn print_json(answer: &Value) {
    println!("{answer}");
}

/// `text`'s first line, with `…` when there is more.
fn first_line(text: &str) -> String {
    let mut lines = text.trim().lines();
    let first = lines.next().unwrap_or_default().to_string();
    if lines.next().is_some() {
        format!("{first} …")
    } else {
        first
    }
}

fn list(paths: &Paths, args: &Args) -> Result<()> {
    let mut owner = Owner::join(paths)?;
    owner.offers("botDefinitions", "list private bots")?;
    let id = owner.id();
    let answer = owner.ask(&relay::bot_list(&id), "bots")?;
    let Some(Ok(BotReply::List(bots))) = relay::parse_bot_reply(&answer, &id) else {
        bail!("the server sent an invalid bot list");
    };
    if args.has("--json") {
        print_json(&answer);
        return Ok(());
    }
    if bots.is_empty() {
        println!("no bots");
    }
    for bot in bots {
        println!("{}  {}  {}", bot.id, bot.spec.name, bot.spec.cwd);
    }
    Ok(())
}

fn create(paths: &Paths, args: &Args) -> Result<()> {
    let (Some(name), Some(cwd)) = (args.value("--name"), args.value("--cwd")) else {
        bail!(CREATE);
    };
    // The server checks that it exists, on its own machine.
    if !Path::new(cwd).is_absolute() {
        bail!("--cwd must be an absolute folder; got {cwd:?}");
    }
    let instructions = args
        .text("--instructions", "--instructions-file", CREATE)?
        .ok_or_else(|| anyhow!(CREATE))?;
    let spec = relay::BotSpec::parse(&json!({"name": name, "instructions": instructions,
        "cwd": cwd}))
    .map_err(|why| anyhow!(why))?;
    let mut owner = Owner::join(paths)?;
    owner.offers("botDefinitions", "create private bots")?;
    let id = owner.id();
    let answer = owner.ask(&relay::bot_create(&id, &spec), "bot_created")?;
    let Some(Ok(BotReply::Created(bot))) = relay::parse_bot_reply(&answer, &id) else {
        bail!("the server sent an invalid bot definition");
    };
    if args.has("--json") {
        print_json(&answer);
    } else {
        println!("created bot {}", bot.id);
    }
    Ok(())
}

fn delete(paths: &Paths, args: &Args) -> Result<()> {
    if !args.has("--yes") {
        bail!(DELETE_WHY);
    }
    let bot = &args.positional[0];
    let mut owner = Owner::join(paths)?;
    owner.offers("botDelete", "delete private bots")?;
    let request = json!({"type": "bot_delete", "id": owner.id(), "botId": bot});
    let answer = owner.ask(&request, "bot_deleted")?;
    if args.has("--json") {
        print_json(&answer);
    } else {
        println!("deleted bot {bot}");
    }
    Ok(())
}

fn assign(paths: &Paths, args: &Args) -> Result<()> {
    let bot = &args.positional[0];
    let text = (args.text("--text", "--text-file", ASSIGN)?).ok_or_else(|| anyhow!(ASSIGN))?;
    let (start, json_out) = (args.has("--start"), args.has("--json"));
    let mut owner = Owner::join(paths)?;
    owner.offers("botAssignments", "take private bot assignments")?;
    if start {
        owner.offers("botAssignmentRuns", "start private bot assignments")?;
    }
    // A new id per new work; the same one again on a retry never records
    // it twice.
    let submission = match args.value("--submission-id") {
        Some(given) => given.to_string(),
        None => format!("cli-{}", local::random_hex(SUBMISSION_ID_BYTES)?),
    };
    let request = json!({"type": "bot_assignment_submit", "id": owner.id(), "botId": bot,
        "submissionId": submission, "text": text});
    // Checked here, before `ask`, so that an invalid request fails as
    // itself: nothing was sent, and a retry hint would mislead.
    DeviceMessage::parse(&request).map_err(|why| anyhow!(why))?;
    let submitted = owner
        .ask(&request, "bot_assignment_submitted")
        .map_err(|error| {
            // A refusal recorded nothing; any other failure may have.
            if refused(&error) {
                error
            } else {
                error.context(format!(
                    "submission {submission} may be recorded; run this again with \
                     --submission-id {submission} to record it once"
                ))
            }
        })?;
    // The work is recorded from here on: every way out names it.
    let assignment = serde_json::from_value::<BotAssignment>(submitted["assignment"].clone())
        .ok()
        .filter(|record| record.valid_for(bot) && record.submission_id == submission)
        .ok_or_else(|| {
            anyhow!("the server sent an invalid assignment").context(format!(
                "submission {submission} is recorded; run this again with --submission-id \
                 {submission} to read it back"
            ))
        })?;
    let recorded = format!("assignment {} (submission {submission})", assignment.id);
    if !start {
        if json_out {
            print_json(&submitted);
            return Ok(());
        }
        say_recorded(&mut owner, bot, &assignment.id, &recorded);
        return Ok(());
    }
    // Named before the start, which may fail.
    if !json_out {
        println!("queued {recorded}");
    }
    let request = json!({"type": "bot_assignment_start", "id": owner.id(), "botId": bot,
        "assignmentId": assignment.id});
    let run = owner.ask(&request, "bot_assignment_run").map_err(|error| {
        if json_out {
            print_json(&submitted);
        }
        // A refusal started nothing; without an answer, it may have started.
        let id = &assignment.id;
        let next = if refused(&error) {
            format!(
                "{recorded} is recorded but did not start; start it with `gentle-shell-server \
                 bot start {bot} {id}`, or run this again with --submission-id {submission} \
                 --start"
            )
        } else {
            format!(
                "{recorded} is recorded and may have started; check with `gentle-shell-server \
                 bot status {bot} {id}` before starting it again"
            )
        };
        error.context(next)
    })?;
    if json_out {
        print_json(&json!([submitted, run]));
    } else {
        println!("{}", run_line(&run));
    }
    Ok(())
}

/// `queued <recorded>`, or, for work that already ran (a replay), how its
/// run stands, where the server offers runs. Only a note when that read
/// fails: the work is recorded.
fn say_recorded(owner: &mut Owner, bot: &str, assignment: &str, recorded: &str) {
    let run = if owner.hello["botAssignmentRuns"] == true {
        let request = json!({"type": "bot_assignment_status", "id": owner.id(),
            "botId": bot, "assignmentId": assignment});
        owner
            .ask(&request, "bot_assignment_run")
            .inspect_err(|error| {
                eprintln!(
                    "gentle-shell-server: {recorded} is recorded, but its run can't be read: \
                     {error:#}"
                );
            })
            .ok()
    } else {
        None
    };
    match run.filter(|run| run["state"] != "queued") {
        None => println!("queued {recorded}"),
        Some(run) => println!("{recorded}: {}", run_state(&run)),
    }
}

/// Work that something on this machine noticed (a watcher, a hook): one
/// occurrence of a bot's work, recorded once under `activation:<key>:<id>`
/// however often it is sent, and started by the server the first time.
fn event(paths: &Paths, args: &Args) -> Result<()> {
    let bot = &args.positional[0];
    let (Some(work_key), Some(occurrence)) =
        (args.value("--work-key"), args.value("--occurrence-id"))
    else {
        bail!(EVENT);
    };
    let text = (args.text("--text", "--text-file", EVENT)?).ok_or_else(|| anyhow!(EVENT))?;
    let mut owner = Owner::join(paths)?;
    owner.offers("botActivations", "admit private bot activation events")?;
    let request = json!({"type": "bot_activation_event", "id": owner.id(), "botId": bot,
        "workKey": work_key, "occurrenceId": occurrence, "text": text});
    // Checked before `ask`, as in `assign`: nothing sent, no retry hint.
    DeviceMessage::parse(&request).map_err(|why| anyhow!(why))?;
    let submission = format!("activation:{work_key}:{occurrence}");
    let queued = owner
        .ask(&request, "bot_activation_queued")
        .map_err(|error| {
            if refused(&error) {
                error
            } else {
                error.context(format!(
                    "{submission} may be recorded; run this again with the same --work-key and \
                     --occurrence-id to record it once"
                ))
            }
        })?;
    let assignment = serde_json::from_value::<BotAssignment>(queued["assignment"].clone())
        .ok()
        .filter(|record| record.valid_for(bot) && record.submission_id == submission)
        .ok_or_else(|| {
            anyhow!("the server sent an invalid assignment").context(format!(
                "{submission} is recorded; run this again with the same --work-key and \
                 --occurrence-id to read it back"
            ))
        })?;
    if args.has("--json") {
        print_json(&queued);
        return Ok(());
    }
    let recorded = format!("assignment {} (submission {submission})", assignment.id);
    say_recorded(&mut owner, bot, &assignment.id, &recorded);
    Ok(())
}

fn assignments(paths: &Paths, args: &Args) -> Result<()> {
    let bot = &args.positional[0];
    let mut owner = Owner::join(paths)?;
    owner.offers("botAssignments", "list private bot assignments")?;
    let request = json!({"type": "bot_assignment_list", "id": owner.id(), "botId": bot});
    let answer = owner.ask(&request, "bot_assignments")?;
    let records = serde_json::from_value::<Vec<BotAssignment>>(answer["assignments"].clone())
        .ok()
        .filter(|records| records.iter().all(|record| record.valid_for(bot)))
        .ok_or_else(|| anyhow!("the server sent an invalid assignment list"))?;
    if args.has("--json") {
        print_json(&answer);
        return Ok(());
    }
    if records.is_empty() {
        println!("no assignments");
    }
    for record in records {
        // A server without runs lists each as recorded: queued.
        let state = answer["runs"][&record.id]["state"]
            .as_str()
            .unwrap_or("queued");
        println!("{}  {state}  {}", record.id, first_line(&record.text));
    }
    Ok(())
}

/// `start` or `status`: one assignment's run.
fn run(paths: &Paths, args: &Args, start: bool) -> Result<()> {
    let [bot, assignment] = [&args.positional[0], &args.positional[1]];
    let mut owner = Owner::join(paths)?;
    owner.offers(
        "botAssignmentRuns",
        if start {
            "start private bot assignments"
        } else {
            "read private bot assignment runs"
        },
    )?;
    let kind = if start {
        "bot_assignment_start"
    } else {
        "bot_assignment_status"
    };
    let request = json!({"type": kind, "id": owner.id(), "botId": bot, "assignmentId": assignment});
    let answer = owner.ask(&request, "bot_assignment_run")?;
    if args.has("--json") {
        print_json(&answer);
    } else {
        println!("{}", run_line(&answer));
    }
    Ok(())
}

/// A run as one line: the assignment, its state, its session and why.
fn run_line(run: &Value) -> String {
    let id = run["assignmentId"].as_str().unwrap_or_default();
    format!("{id}  {}", run_state(run))
}

/// A run's state, its session and why.
fn run_state(run: &Value) -> String {
    let mut line = run["state"].as_str().unwrap_or_default().to_string();
    if let Some(session) = run["sessionId"].as_str() {
        let live = if run["sessionAvailable"] == true {
            ""
        } else {
            " (not running)"
        };
        line.push_str(&format!("  session {session}{live}"));
    }
    for key in ["reason", "unavailableReason"] {
        if let Some(why) = run[key].as_str() {
            line.push_str(&format!("  {why}"));
        }
    }
    line
}

fn daily(paths: &Paths, args: &Args) -> Result<()> {
    let bot = &args.positional[0];
    let (time, days) = (args.value("--time"), args.value("--days"));
    let off = args.has("--off");
    let texted = args.value("--text").is_some() || args.value("--text-file").is_some();
    // Before a text file (or stdin) is read.
    if (off && (texted || time.is_some() || days.is_some()))
        || (!texted && (time.is_some() || days.is_some()))
    {
        bail!(DAILY);
    }
    let text = args.text("--text", "--text-file", DAILY)?;
    let days = days
        .map(|days| {
            days.split(',')
                .map(|day| day.trim().parse::<u8>())
                .collect::<Result<Vec<u8>, _>>()
                .map_err(|_| {
                    anyhow!("--days takes weekdays like 1,2,3 (0 is Sunday); got {days:?}")
                })
        })
        .transpose()?;
    // The relay's own check, before anything is sent; the key is the
    // server's to keep.
    let rule = text
        .map(|text| {
            let rule = BotDailyActivation {
                work_key: "daily".into(),
                text,
                time: time.map(str::to_string),
                days,
            };
            BotDailyActivation::parse(&json!(rule)).map_err(|why| anyhow!(why))
        })
        .transpose()?;
    let mut owner = Owner::join(paths)?;
    owner.offers("botActivations", "keep private bot daily rules")?;
    let read = |owner: &mut Owner| {
        let request = json!({"type": "bot_activation_daily_get", "id": owner.id(), "botId": bot});
        owner.ask(&request, "bot_activation_daily")
    };
    let answer = match (off, rule) {
        (false, None) => read(&mut owner)?,
        (true, _) => {
            let request = json!({"type": "bot_activation_daily_set", "id": owner.id(),
                "botId": bot, "daily": null});
            owner.ask(&request, "bot_activation_daily")?
        }
        (false, Some(rule)) => {
            // As the app does: the key read, or `daily` for a new rule, so
            // the server keeps that rule's schedule where it can.
            let current = read(&mut owner)?;
            let work_key = current["daily"]["workKey"].as_str().unwrap_or("daily");
            let rule = BotDailyActivation {
                work_key: work_key.into(),
                ..rule
            };
            let request = json!({"type": "bot_activation_daily_set", "id": owner.id(),
                "botId": bot, "daily": rule});
            owner.ask(&request, "bot_activation_daily")?
        }
    };
    if args.has("--json") {
        print_json(&answer);
        return Ok(());
    }
    if answer["daily"].is_null() {
        println!(
            "{}",
            if off {
                "daily rule off"
            } else {
                "no daily rule"
            }
        );
        return Ok(());
    }
    let rule = BotDailyActivation::parse(&answer["daily"]).map_err(|why| anyhow!(why))?;
    let at = rule.time.unwrap_or_else(|| "00:00 UTC".into());
    let days = rule.days.map_or_else(
        || "every day".to_string(),
        |days| {
            let days: Vec<String> = days.iter().map(u8::to_string).collect();
            format!("on days {}", days.join(","))
        },
    );
    println!("daily at {at} {days}: {}", first_line(&rule.text));
    Ok(())
}

fn schedule_list(paths: &Paths, args: &Args) -> Result<()> {
    let bot = &args.positional[0];
    let mut owner = Owner::join(paths)?;
    owner.offers("botSchedules", "list private bot schedules")?;
    let request = json!({"type": "bot_schedule_list", "id": owner.id(), "botId": bot});
    // Its type, id and bot checked by `ask`; the schedules as they are,
    // which a newer server may write in a way this version can't read.
    let answer = owner.ask(&request, "bot_schedules")?;
    if args.has("--json") {
        print_json(&answer);
        return Ok(());
    }
    let schedules = answer["schedules"]
        .as_array()
        .ok_or_else(|| anyhow!("the server sent an invalid schedule list"))?;
    if schedules.is_empty() {
        println!("no schedules");
    }
    // Each that can be shown is, and each that can't is named; then the
    // command fails, as the list is not all there.
    let mut unshown = 0;
    for shown in schedules {
        match schedule_lines(shown, &activations::offset_at) {
            Ok(lines) => lines.iter().for_each(|line| println!("{line}")),
            Err(error) => {
                unshown += 1;
                let key = shown["key"].as_str().unwrap_or("?");
                println!("{key}  can't be shown here; --json prints it");
                eprintln!("gentle-shell-server: schedule {key}: {error:#}");
            }
        }
    }
    if unshown > 0 {
        bail!(
            "{unshown} of {} schedules can't be shown here (a newer server's rule?); --json \
             prints them as the server sent them",
            schedules.len()
        );
    }
    Ok(())
}

fn schedule_set(paths: &Paths, args: &Args) -> Result<()> {
    let bot = &args.positional[0];
    // Before a text or rule file (or stdin) is read.
    let source = check_set_args(args)?;
    let key = args.value("--key").unwrap_or_default();
    let text = args.text("--text", "--text-file", SCHEDULE_SET)?;
    let rule = rule(args, source)?;
    // The relay's own check, before anything is sent.
    let schedule = BotSchedule::parse(&json!({"key": key, "text": text, "rule": rule}))
        .map_err(|why| anyhow!(why))?;
    let mut owner = Owner::join(paths)?;
    owner.offers("botSchedules", "keep private bot schedules")?;
    let request = json!({"type": "bot_schedule_set", "id": owner.id(), "botId": bot,
        "schedule": schedule});
    let answer = owner.ask(&request, "bot_schedule")?;
    if args.has("--json") {
        print_json(&answer);
        return Ok(());
    }
    // Saved, whether or not this version can show what the server answered.
    match schedule_lines(&answer["schedule"], &activations::offset_at) {
        Ok(lines) => lines.iter().for_each(|line| println!("{line}")),
        Err(error) => {
            println!("saved schedule {key}");
            eprintln!(
                "gentle-shell-server: the schedule is saved, but it can't be shown here; --json \
                 prints it ({error:#})"
            );
        }
    }
    Ok(())
}

fn schedule_remove(paths: &Paths, args: &Args) -> Result<()> {
    let [bot, key] = [&args.positional[0], &args.positional[1]];
    let mut owner = Owner::join(paths)?;
    owner.offers("botSchedules", "remove private bot schedules")?;
    let request =
        json!({"type": "bot_schedule_remove", "id": owner.id(), "botId": bot, "key": key});
    let answer = owner.ask(&request, "bot_schedule_removed")?;
    if args.has("--json") {
        print_json(&answer);
    } else {
        println!("removed schedule {key}");
    }
    Ok(())
}

/// Check every argument of `schedule set` that can be checked before any
/// input is read: a key, one text, exactly one rule source with its
/// shortcut's options complete and nothing else, and stdin at most once.
/// The rule source given.
fn check_set_args(args: &Args) -> Result<&'static str> {
    let given = |name: &str| args.value(name).is_some();
    let sources: Vec<&'static str> = RULE_SOURCES
        .into_iter()
        .filter(|name| given(name))
        .collect();
    let source = match sources[..] {
        [source] => source,
        [] if args.value("--at").is_some() => "--at",
        _ => bail!(SCHEDULE_SET),
    };
    let (needs, takes) = SHORTCUTS
        .iter()
        .find(|(shortcut, ..)| *shortcut == source)
        .map_or((&[][..], &[][..]), |(_, needs, takes)| (*needs, *takes));
    let fits = needs.iter().all(|name| given(name))
        && SHORTCUT_OPTIONS
            .iter()
            .filter(|name| given(name))
            .all(|option| *option == source || needs.contains(option) || takes.contains(option));
    let texts = ["--text", "--text-file"]
        .iter()
        .filter(|name| given(name))
        .count();
    let stdin = ["--text-file", "--rule-file"]
        .iter()
        .filter(|name| args.value(name) == Some("-"))
        .count();
    if !fits || !given("--key") || texts != 1 || stdin > 1 {
        bail!(SCHEDULE_SET);
    }
    Ok(source)
}

/// The rule as the relay's JSON: `--rule`'s, or the one its shortcut
/// stands for. Values go in as given (numbers as numbers), for the rule's
/// own check to refuse what doesn't fit, with its reason.
fn rule(args: &Args, source: &str) -> Result<Value> {
    if let Some(rule) = args.text("--rule", "--rule-file", SCHEDULE_SET)? {
        return serde_json::from_str(&rule)
            .map_err(|error| anyhow!("the rule must be JSON ({error})"));
    }
    let value = |name: &str| args.value(name).unwrap_or_default();
    let number = |text: &str| {
        text.parse::<u64>()
            .map_or_else(|_| json!(text), |n| json!(n))
    };
    let list = |name: &str| value(name).split(',').map(str::trim).collect::<Vec<_>>();
    let times = json!(list("--at"));
    let days = json!(list("--days").into_iter().map(number).collect::<Vec<_>>());
    // The kinds whose days are optional.
    let some_days = |mut rule: Value| {
        if args.value("--days").is_some() {
            rule["days"] = days.clone();
        }
        rule
    };
    let rule = match source {
        "--every" => {
            let mut rule = json!({"kind": "interval", "every": minutes(value(source))?});
            // Its window: both ends, or the one given for the rule to refuse.
            let ends: serde_json::Map<String, Value> = [("from", "--from"), ("to", "--to")]
                .into_iter()
                .filter_map(|(end, name)| Some((end.to_string(), json!(args.value(name)?))))
                .collect();
            if !ends.is_empty() {
                rule["window"] = ends.into();
            }
            some_days(rule)
        }
        "--at" => some_days(json!({"kind": "times", "times": times})),
        "--every-days" => json!({"kind": "every_days", "every": number(value(source)),
            "from": value("--start"), "times": times}),
        "--weekly" => json!({"kind": "weekly", "every": number(value(source)), "days": days,
            "times": times, "from": value("--start")}),
        "--monthly" => {
            let on = month_day(value(source))?;
            let mut rule = json!({"kind": "monthly", "on": on, "times": times});
            // Its cycle: both, or the one given for the rule to refuse.
            if let Some(months) = args.value("--months") {
                rule["every"] = number(months);
            }
            if let Some(start) = args.value("--start") {
                rule["from"] = json!(start);
            }
            rule
        }
        "--random" => {
            let window = json!({"from": value("--from"), "to": value("--to")});
            some_days(json!({"kind": "random", "window": window,
                "count": number(value(source))}))
        }
        other => unreachable!("check_set_args gives a rule source, not {other}"),
    };
    Ok(rule)
}

/// `--every`'s `30m` or `2h`, in minutes.
fn minutes(every: &str) -> Result<u64> {
    let minutes = if let Some(count) = every.strip_suffix('m') {
        count.parse::<u64>().ok()
    } else if let Some(count) = every.strip_suffix('h') {
        count
            .parse::<u64>()
            .ok()
            .and_then(|hours| hours.checked_mul(60))
    } else {
        None
    };
    minutes.ok_or_else(|| anyhow!("--every takes minutes or hours, like 30m or 2h; got {every:?}"))
}

/// `--monthly`'s day: `15`, `last`, or an nth weekday like `first-mon`.
fn month_day(on: &str) -> Result<Value> {
    if on == "last" {
        return Ok(json!("last"));
    }
    if let Ok(day) = on.parse::<u64>() {
        return Ok(json!({"day": day}));
    }
    let nth = on.split_once('-').and_then(|(nth, weekday)| {
        let nth = NTH.iter().find(|(name, _)| *name == nth)?.1;
        let weekday = WEEKDAYS.iter().position(|name| *name == weekday)?;
        Some(json!({"nth": nth, "weekday": weekday}))
    });
    nth.ok_or_else(|| {
        anyhow!(
            "--monthly takes a day of the month (1-31), last, or first, second, third, fourth \
             or last and a weekday, like first-mon or last-fri; got {on:?}"
        )
    })
}

/// A schedule as its owner reads it: a line with its key, its rule, its
/// next runs on this machine's clock and its text's first line; then one
/// for its skipped runs and one for what stops it, when it has them.
fn schedule_lines(shown: &Value, offset_at: &dyn Fn(i64) -> i64) -> Result<Vec<String>> {
    let invalid = || anyhow!("the server sent an invalid schedule");
    let schedule = BotSchedule::parse(&json!({"key": shown["key"], "text": shown["text"],
            "rule": shown["rule"]}))
    .map_err(|error| anyhow!("the server sent an invalid schedule: {error}"))?;
    let when = |item: &Value| {
        let at = item["at"].as_i64().ok_or_else(invalid)?;
        Ok::<_, anyhow::Error>(local_time(at, offset_at))
    };
    let next = shown["next"].as_array().ok_or_else(invalid)?;
    let next = next.iter().map(when).collect::<Result<Vec<_>>>()?;
    let mut line = format!(
        "{}  {}",
        schedule.key,
        rule_summary(&schedule.rule.to_value())
    );
    if !next.is_empty() {
        line.push_str(&format!("  next {}", next.join(", ")));
    }
    line.push_str(&format!("  {}", first_line(&schedule.text)));
    let mut lines = vec![line];
    let skipped = shown["skipped"].as_array().ok_or_else(invalid)?;
    if let Some(latest) = skipped.last() {
        let why = latest["reason"].as_str().ok_or_else(invalid)?;
        let (count, at) = (skipped.len(), when(latest)?);
        lines.push(format!("  skipped {count}, latest {at}: {why}"));
    }
    let error = &shown["error"];
    if !error.is_null() {
        let why = error["message"].as_str().ok_or_else(invalid)?;
        lines.push(format!("  error since {}: {why}", when(error)?));
    }
    Ok(lines)
}

/// A valid rule as the shortcut that makes it reads, more or less.
fn rule_summary(rule: &Value) -> String {
    let text = |field: &str| rule[field].as_str().unwrap_or_default().to_string();
    let list = |field: &str| {
        let items = rule[field].as_array().into_iter().flatten();
        let items: Vec<String> = items
            .map(|item| {
                item.as_str()
                    .map_or_else(|| item.to_string(), str::to_string)
            })
            .collect();
        items.join(",")
    };
    let end = |end: &str| rule["window"][end].as_str().unwrap_or_default().to_string();
    let window = || format!("{}-{}", end("from"), end("to"));
    let (kind, every) = (rule["kind"].as_str().unwrap_or_default(), &rule["every"]);
    let mut summary = match kind {
        "interval" => {
            let minutes = every.as_u64().unwrap_or_default();
            let mut summary = if minutes % 60 == 0 {
                format!("every {}h", minutes / 60)
            } else {
                format!("every {minutes}m")
            };
            if rule.get("window").is_some() {
                summary.push_str(&format!(" {}", window()));
            }
            summary
        }
        "times" => format!("at {}", list("times")),
        "every_days" => format!(
            "every {every} days from {} at {}",
            text("from"),
            list("times")
        ),
        "weekly" => format!(
            "every {every} weeks on days {} from {} at {}",
            list("days"),
            text("from"),
            list("times")
        ),
        "monthly" => {
            let on = &rule["on"];
            let on = if on.is_string() {
                "the last day".to_string()
            } else if let Some(day) = on["day"].as_u64() {
                format!("day {day}")
            } else {
                let nth = NTH.iter().find(|(_, nth)| on["nth"] == *nth);
                let weekday = on["weekday"]
                    .as_u64()
                    .and_then(|day| WEEKDAYS.get(day as usize));
                format!(
                    "{}-{}",
                    nth.map_or("", |(name, _)| name),
                    weekday.unwrap_or(&"")
                )
            };
            let cycle = if every.is_null() {
                "monthly".to_string()
            } else {
                format!("every {every} months from {}", text("from"))
            };
            format!("{cycle} on {on} at {}", list("times"))
        }
        _ => format!("{} random times {}", rule["count"], window()),
    };
    if kind != "weekly" && rule.get("days").is_some() {
        summary.push_str(&format!(" on days {}", list("days")));
    }
    summary
}

/// `YYYY-MM-DD HH:MM` of a unix time, on a clock `offset_at` seconds east
/// of UTC there.
fn local_time(at: i64, offset_at: &dyn Fn(i64) -> i64) -> String {
    let local = at.saturating_add(offset_at(at));
    let minute = local.rem_euclid(86_400) / 60;
    // Howard Hinnant's `civil_from_days`.
    let days = local.div_euclid(86_400) + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}",
        minute / 60,
        minute % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_servers_hello_does_not_offer_is_refused_with_why() {
        let hello = json!({"type": "hello", "version": 1, "botDefinitions": true,
            "botAssignments": "true"});
        assert!(offered(&hello, "botDefinitions", "list private bots").is_ok());
        for flag in ["botAssignments", "botActivations"] {
            assert_eq!(
                offered(&hello, flag, "do it").unwrap_err().to_string(),
                format!(
                    "the server running here can't do it (its hello has no {flag}); restart it \
                     to run this version: `gentle-shell-server stop`, then \
                     `gentle-shell-server start`"
                )
            );
        }
    }

    /// 2026-12-11 00:00 UTC.
    const DAY: i64 = 1_796_947_200;

    #[test]
    fn a_schedule_reads_as_a_line_then_its_skips_and_what_stops_it() {
        let shown = json!({"key": "morning", "text": "Review.\nThen more.",
            "rule": {"kind": "times", "times": ["09:00", "18:30"], "days": [1, 2]},
            "next": [{"at": DAY + 9 * 3600, "id": "a"}, {"at": DAY + 18 * 3600 + 1800, "id": "b"}],
            "skipped": [
                {"id": "c", "at": DAY - 15 * 3600, "reason": "the previous run was still starting"},
                {"id": "d", "at": DAY - 5 * 3600 - 1800, "reason": "the previous run was still working"}],
            "error": {"at": DAY + 60, "message": "could not save private bot assignment"}});
        assert_eq!(
            schedule_lines(&shown, &|_| 0).unwrap(),
            [
                "morning  at 09:00,18:30 on days 1,2  next 2026-12-11 09:00, 2026-12-11 18:30  \
                 Review. …",
                "  skipped 2, latest 2026-12-10 18:30: the previous run was still working",
                "  error since 2026-12-11 00:01: could not save private bot assignment",
            ]
        );
        // On this machine's clock, an hour east; without skips or error.
        let mut quiet = shown.clone();
        quiet["skipped"] = json!([]);
        quiet["error"] = Value::Null;
        assert_eq!(
            schedule_lines(&quiet, &|_| 3600).unwrap(),
            [
                "morning  at 09:00,18:30 on days 1,2  next 2026-12-11 10:00, 2026-12-11 19:30  \
              Review. …"
            ]
        );
        let mut broken = quiet;
        broken["rule"]["kind"] = json!("cron");
        assert_eq!(
            schedule_lines(&broken, &|_| 0).unwrap_err().to_string(),
            "the server sent an invalid schedule: rule kind must be interval, times, \
             every_days, weekly, monthly or random"
        );
        // A leap day, and the day before 1970 ends.
        assert_eq!(
            local_time(1_835_395_200 - 60, &|_| 3600),
            "2028-02-29 00:59"
        );
        assert_eq!(local_time(0, &|_| -60), "1969-12-31 23:59");
    }

    #[test]
    fn each_rule_kind_reads_as_its_shortcut() {
        for (rule, summary) in [
            (json!({"kind": "interval", "every": 45}), "every 45m"),
            (
                json!({"kind": "interval", "every": 120, "window": {"from": "09:00", "to": "17:00"},
                    "days": [1, 5]}),
                "every 2h 09:00-17:00 on days 1,5",
            ),
            (json!({"kind": "times", "times": ["08:00"]}), "at 08:00"),
            (
                json!({"kind": "every_days", "every": 15, "from": "2026-12-01",
                    "times": ["09:00", "21:00"]}),
                "every 15 days from 2026-12-01 at 09:00,21:00",
            ),
            (
                json!({"kind": "weekly", "every": 2, "days": [1, 4], "times": ["10:00"],
                    "from": "2026-12-02"}),
                "every 2 weeks on days 1,4 from 2026-12-02 at 10:00",
            ),
            (
                json!({"kind": "monthly", "on": {"day": 31}, "times": ["09:00"]}),
                "monthly on day 31 at 09:00",
            ),
            (
                json!({"kind": "monthly", "on": "last", "times": ["09:00"], "every": 3,
                    "from": "2026-11-15"}),
                "every 3 months from 2026-11-15 on the last day at 09:00",
            ),
            (
                json!({"kind": "monthly", "on": {"nth": -1, "weekday": 5}, "times": ["17:00"]}),
                "monthly on last-fri at 17:00",
            ),
            (
                json!({"kind": "random", "window": {"from": "09:00", "to": "12:00"}, "count": 3,
                    "days": [2]}),
                "3 random times 09:00-12:00 on days 2",
            ),
        ] {
            assert!(
                pi_rpc::remote::schedule::Rule::parse(&rule).is_ok(),
                "{rule}"
            );
            assert_eq!(rule_summary(&rule), summary);
        }
    }
}
