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
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use pi_rpc::remote::relay::{self, BotAssignment, BotDailyActivation, BotReply, DeviceMessage};
use pi_rpc::remote::{Connection, plain};
use serde_json::{Value, json};

use crate::paths::Paths;
use crate::{local, service};

/// How long the server may take to answer; a start launches an agent.
const DEADLINE: Duration = Duration::from_secs(60);

const USAGE: &str = "usage: gentle-shell-server bot \
    list|create|delete|assign|assignments|start|status|daily …; see gentle-shell-server help";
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
        _ => bail!(USAGE),
    }
}

const CREATE_VALUES: [&str; 4] = ["--name", "--cwd", "--instructions", "--instructions-file"];
const ASSIGN_VALUES: [&str; 3] = ["--text", "--text-file", "--submission-id"];
const DAILY_VALUES: [&str; 4] = ["--text", "--text-file", "--time", "--days"];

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
    requests: u32,
}

impl Owner {
    fn join(paths: &Paths) -> Result<Self> {
        let socket = local::connect(paths).map_err(|error| {
            anyhow!("no server runs here ({error:#}); `gentle-shell-server start` starts one")
        })?;
        let (connection, hello) = service::greeted(socket)?;
        Ok(Self {
            connection,
            hello,
            requests: 0,
        })
    }

    /// Refuse what the server's `hello` doesn't offer with `flag`.
    fn offers(&self, flag: &str, what: &str) -> Result<()> {
        if self.hello[flag] == true {
            return Ok(());
        }
        bail!(
            "the server running here can't {what} (its hello has no {flag}); restart it to run \
             this version: `gentle-shell-server stop`, then `gentle-shell-server start`"
        )
    }

    fn id(&mut self) -> String {
        self.requests += 1;
        format!("cli-{}", self.requests)
    }

    /// Send `request`, once the relay's validation takes it, and wait for
    /// its answer of type `kind`; a refusal is the error.
    fn ask(&self, request: &Value, kind: &str) -> Result<Value> {
        DeviceMessage::parse(request).map_err(|why| anyhow!(why))?;
        self.connection.send(request)?;
        loop {
            let answer = plain::first_message(&self.connection, DEADLINE)
                .ok_or_else(|| anyhow!("the server did not answer {}", request["type"]))?;
            if answer["id"] != request["id"] {
                continue;
            }
            if answer["type"] == "error" {
                bail!(
                    "{}",
                    answer["message"]
                        .as_str()
                        .unwrap_or("the server gave no reason")
                );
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
    let instructions = args
        .text("--instructions", "--instructions-file", CREATE)?
        .ok_or_else(|| anyhow!(CREATE))?;
    if !Path::new(cwd).is_absolute() {
        bail!("--cwd must be an absolute folder; got {cwd:?}");
    }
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
    let start = args.has("--start");
    let mut owner = Owner::join(paths)?;
    owner.offers("botAssignments", "take private bot assignments")?;
    if start {
        owner.offers("botAssignmentRuns", "start private bot assignments")?;
    }
    // A new id per new work; the same one again on a retry never records
    // it twice.
    let (submission, made) = match args.value("--submission-id") {
        Some(given) => (given.to_string(), false),
        None => (format!("cli-{}", &local::token()?[..32]), true),
    };
    let request = json!({"type": "bot_assignment_submit", "id": owner.id(), "botId": bot,
        "submissionId": submission, "text": text});
    DeviceMessage::parse(&request).map_err(|why| anyhow!(why))?;
    let submitted = owner
        .ask(&request, "bot_assignment_submitted")
        .with_context(|| {
            if made {
                format!("submission {submission} (retry with --submission-id {submission})")
            } else {
                format!("submission {submission}")
            }
        })?;
    let assignment = serde_json::from_value::<BotAssignment>(submitted["assignment"].clone())
        .ok()
        .filter(|record| record.valid_for(bot) && record.submission_id == submission)
        .ok_or_else(|| anyhow!("the server sent an invalid assignment"))?;
    let run = if start {
        let request = json!({"type": "bot_assignment_start", "id": owner.id(), "botId": bot,
            "assignmentId": assignment.id});
        Some(owner.ask(&request, "bot_assignment_run")?)
    } else {
        None
    };
    match (args.has("--json"), run) {
        (true, None) => print_json(&submitted),
        (true, Some(run)) => print_json(&json!([submitted, run])),
        (false, run) => {
            println!(
                "queued assignment {} (submission {submission})",
                assignment.id
            );
            if let Some(run) = run {
                println!("{}", run_line(&run));
            }
        }
    }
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
    let text = |key: &str| run[key].as_str().unwrap_or_default().to_string();
    let mut line = format!("{}  {}", text("assignmentId"), text("state"));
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
    let text = args.text("--text", "--text-file", DAILY)?;
    let (time, days) = (args.value("--time"), args.value("--days"));
    let off = args.has("--off");
    if (off && (text.is_some() || time.is_some() || days.is_some()))
        || (text.is_none() && (time.is_some() || days.is_some()))
    {
        bail!(DAILY);
    }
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
