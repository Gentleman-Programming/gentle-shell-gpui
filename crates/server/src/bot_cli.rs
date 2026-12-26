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
use serde_json::{Value, json};

use crate::paths::Paths;
use crate::{local, service};

/// How long the server may take to answer; a start launches an agent.
const DEADLINE: Duration = Duration::from_secs(60);

const USAGE: &str = "usage: gentle-shell-server bot \
    list|create|delete|assign|assignments|start|status|daily|event …; see gentle-shell-server help";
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
        "event" => event(paths, &Args::parse(rest, 1, &EVENT_VALUES, &[], EVENT)?),
        _ => bail!(USAGE),
    }
}

const CREATE_VALUES: [&str; 4] = ["--name", "--cwd", "--instructions", "--instructions-file"];
const ASSIGN_VALUES: [&str; 3] = ["--text", "--text-file", "--submission-id"];
const DAILY_VALUES: [&str; 4] = ["--text", "--text-file", "--time", "--days"];
const EVENT_VALUES: [&str; 4] = ["--work-key", "--occurrence-id", "--text", "--text-file"];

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
        return say_recorded(&mut owner, bot, &assignment.id, &recorded);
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
        error.context(format!(
            "{recorded} is recorded but did not start; start it with `gentle-shell-server bot \
             start {bot} {}`, or run this again with --submission-id {submission} --start",
            assignment.id
        ))
    })?;
    if json_out {
        print_json(&json!([submitted, run]));
    } else {
        println!("{}", run_line(&run));
    }
    Ok(())
}

/// `queued <recorded>`, or, for work that already ran (a replay), how its
/// run stands, where the server offers runs.
fn say_recorded(owner: &mut Owner, bot: &str, assignment: &str, recorded: &str) -> Result<()> {
    let run = if owner.hello["botAssignmentRuns"] == true {
        let request = json!({"type": "bot_assignment_status", "id": owner.id(),
            "botId": bot, "assignmentId": assignment});
        let run = owner.ask(&request, "bot_assignment_run");
        Some(run.with_context(|| format!("{recorded} is recorded, but its run can't be read"))?)
    } else {
        None
    };
    match run.filter(|run| run["state"] != "queued") {
        None => println!("queued {recorded}"),
        Some(run) => println!("{recorded}: {}", run_state(&run)),
    }
    Ok(())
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
    say_recorded(&mut owner, bot, &assignment.id, &recorded)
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
}
