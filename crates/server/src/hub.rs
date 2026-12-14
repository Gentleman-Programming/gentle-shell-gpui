//! The host's view of every machine in its list, for the phone (`web.rs`).
//!
//! While this server is the host (`role.rs`), the hub keeps one relay
//! connection per machine it can reach: this machine through its own
//! local endpoint, as any program of its owner, and each machine of the
//! list added by its SSH or tailnet address the way the app reaches it
//! (`pi_rpc::remote::ssh`, `pi_rpc::remote::tailnet`). A paired machine is
//! skipped: its key is the app's, not this server's. A list entry whose
//! server turns out to be this one (its `hello` carries this run's
//! `instance`) is this machine, already shown. A connection that fails or
//! drops is tried again, waiting twice as long each time, up to
//! [`LAST_RETRY`].
//!
//! Each machine lists its sessions as its server announces them
//! (`sessions`). One that becomes unreachable keeps the last list it gave
//! and when it was last seen, and none of its sessions shows as working:
//! nobody can tell any more.
//!
//! A phone viewing a session ([`Hub::view`]) is one more client of that
//! machine's server, on a connection of its own, attached to the session:
//! it never starts an agent, and closing it detaches. Up to
//! [`VIEW_BACKLOG`] of its records wait for the phone; one further behind
//! is let go ([`Watching::fell_behind`]) and comes back for a fresh
//! snapshot.
//!
//! The phone's stream of one of this machine's sessions attaches taking
//! secrets: the server hands it that session's `gentle-secret` requests
//! (`secret`, `secret_gone` in `pi_rpc::remote::relay`), which go to that
//! stream alone under an id of its own (`<viewer>/<server's id>`), and its
//! answer ([`Hub::answer_secret`]) goes back on the same connection, naming
//! the phone as who answered (`by`). When another client answered one the
//! stream was shown, the stream hears who (`secret_answered`) before it's
//! gone. The hub refuses an op the phone can't show (the server answers
//! `capabilities` itself). It keeps only which requests its stream was
//! shown, their op and whether they offered the checkbox; neither a
//! request nor an answer is logged or saved. Should the server refuse the
//! stream's offer to take secrets outright, the stream attaches without.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Result, anyhow};
use pi_rpc::remote::relay::{self as wire, Activity, SessionInfo};
use pi_rpc::remote::{Connection, plain};
use serde_json::{Value, json};

use crate::local;
use crate::paths::Paths;

/// This machine's id among the machines.
pub const THIS: &str = "this";

/// The machine list's key for this machine (`gentle_core::remote_machines`).
const THIS_MACHINE: &str = "local://this-machine";

/// The first wait before a machine is tried again, doubled each time.
const FIRST_RETRY: Duration = Duration::from_secs(1);
/// The longest wait before a machine is tried again.
const LAST_RETRY: Duration = Duration::from_secs(60);

/// How long a machine has to answer what the phone asks.
const ANSWER_DEADLINE: Duration = Duration::from_secs(30);

/// How long this machine's own server has to say `hello`.
const HELLO_DEADLINE: Duration = Duration::from_secs(10);

/// How many records may wait for a phone viewing a session.
const VIEW_BACKLOG: usize = 256;

const SECRET_GONE: &str = "that secret request was answered or is gone";

/// A secret request a phone's stream was shown: its op (`ask`, `confirm`)
/// and whether it offered the checkbox (`toggle`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asked {
    pub op: String,
    pub toggle: bool,
}

impl Asked {
    /// What the hub keeps of `request`; None for an op the phone can't
    /// show.
    fn of(request: &Value) -> Option<Self> {
        let op = request["op"]
            .as_str()
            .filter(|op| matches!(*op, "ask" | "confirm"))?;
        Some(Self {
            op: op.to_string(),
            toggle: request["toggle"].is_object(),
        })
    }
}

/// The answer a phone's reply to secret request `asked` gives the asking
/// command: the JSON the desktop dialog gives
/// (`gentle_core::secret::{answered, cancelled, confirmed}`). An `ask`
/// takes `value` and `toggle` (false whatever the phone says when the
/// request offered no checkbox), an empty value being `cancelled`; a
/// `confirm` takes `approved`; either takes `cancelled: true`. Why not,
/// never echoing what was typed.
pub fn secret_reply(asked: &Asked, reply: &Value) -> Result<Value, String> {
    if reply["cancelled"] == true {
        return Ok(json!({"ok": {"cancelled": true}}));
    }
    match asked.op.as_str() {
        "ask" => {
            let value = reply["value"]
                .as_str()
                .ok_or("an ask is answered with value, or cancelled")?;
            let toggle = match &reply["toggle"] {
                Value::Null => false,
                Value::Bool(on) => *on && asked.toggle,
                _ => return Err("toggle must be true or false".into()),
            };
            Ok(if value.is_empty() {
                json!({"ok": {"cancelled": true}})
            } else {
                json!({"ok": {"value": value, "toggle": toggle}})
            })
        }
        "confirm" => {
            let approved = reply["approved"]
                .as_bool()
                .ok_or("a confirm is answered with approved, or cancelled")?;
            Ok(json!({"ok": {"approved": approved}}))
        }
        _ => Err(SECRET_GONE.into()),
    }
}

/// Overwrite the text in `value`, if it is text, best effort: copies made
/// on the way (serializing it, reading it) are out of reach.
pub fn wipe_text(value: Option<&mut Value>) {
    if let Some(Value::String(text)) = value {
        let mut bytes = std::mem::take(text).into_bytes();
        bytes.fill(0);
        std::hint::black_box(&mut bytes);
    }
}

/// [`wipe_text`] on the value in a secret answer (`/ok/value`).
fn wipe_value(answer: &mut Value) {
    wipe_text(answer.pointer_mut("/ok/value"));
}

/// How the hub reaches a machine.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Target {
    This,
    Ssh {
        destination: String,
        port: Option<u16>,
    },
    Tailnet {
        host: String,
        port: u16,
    },
}

impl Target {
    /// How to reach `entry` of the machine list, as the app saves it
    /// (`name`, `host`, `port`, `fingerprint`); none for a paired machine.
    fn of(entry: &Value) -> Option<Self> {
        let fingerprint = entry["fingerprint"].as_str()?;
        let host = entry["host"].as_str().filter(|host| !host.is_empty())?;
        let port = entry["port"].as_u64().and_then(|p| u16::try_from(p).ok())?;
        if fingerprint.starts_with("ssh://") {
            // The app saves 22 when no port was given, and puts the port in
            // the address only when one was: otherwise it is ssh's choice.
            let given = fingerprint.ends_with(&format!(":{port}"));
            Some(Self::Ssh {
                destination: host.to_string(),
                port: given.then_some(port),
            })
        } else if fingerprint.starts_with("tailscale://") || fingerprint.starts_with("ts://") {
            Some(Self::Tailnet {
                host: host.to_string(),
                port,
            })
        } else {
            None
        }
    }
}

/// Whether a machine's server answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    Connecting,
    Connected,
    Unreachable,
}

impl Status {
    fn as_str(self) -> &'static str {
        match self {
            Self::Connecting => "connecting",
            Self::Connected => "connected",
            Self::Unreachable => "unreachable",
        }
    }
}

/// What the hub knows of one machine.
#[derive(Debug, Clone, PartialEq)]
struct Seen {
    status: Status,
    /// When it was last known to answer (Unix ms): when it connected, and
    /// when its connection was found gone.
    last_seen: Option<u64>,
    os: Option<String>,
    /// Its sessions as it last listed them, those closed with undo left out.
    sessions: Vec<SessionInfo>,
}

impl Seen {
    fn new() -> Self {
        Self {
            status: Status::Connecting,
            last_seen: None,
            os: None,
            sessions: Vec::new(),
        }
    }

    fn connected(&mut self, now: u64, os: Option<String>) {
        self.status = Status::Connected;
        self.last_seen = Some(now);
        if os.is_some() {
            self.os = os;
        }
    }

    fn listed(&mut self, sessions: Vec<SessionInfo>) {
        self.sessions = sessions.into_iter().filter(|s| !s.closed).collect();
    }

    /// Its connection is gone, or reaching it failed: what it said last
    /// stays, as last known.
    fn lost(&mut self, now: u64) {
        if self.status == Status::Connected {
            self.last_seen = Some(now);
        }
        self.status = Status::Unreachable;
    }

    /// The phone's entry for it (`/api/events`).
    fn to_json(&self, id: &str, name: &str, host: bool) -> Value {
        let reached = self.status == Status::Connected;
        let sessions: Vec<Value> = self
            .sessions
            .iter()
            .map(|session| {
                let state = match session.activity.unwrap_or(Activity::Idle) {
                    // Out of reach, nobody can say it still runs.
                    Activity::Working if !reached => Activity::Idle,
                    state => state,
                };
                let mut entry = json!({
                    "id": session.id,
                    "title": session.title,
                    "cwd": session.cwd,
                    "state": state.as_str(),
                    "since": session.since,
                    "error": session.error,
                    "restored": session.restored,
                });
                if session.hibernated {
                    entry["hibernated"] = json!(true);
                }
                entry
            })
            .collect();
        json!({
            "id": id,
            "name": name,
            "os": self.os,
            "host": host,
            "status": self.status.as_str(),
            "lastSeen": self.last_seen,
            "sessions": sessions,
        })
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

/// Who waits for the answer to a message, by its id.
type Pending = Arc<Mutex<HashMap<String, mpsc::Sender<Value>>>>;

/// Why the hub could not do what the phone asked.
#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    /// No such machine in the list, or one the hub doesn't reach.
    Unknown(String),
    /// The machine doesn't answer.
    Unreachable(String),
    /// The machine's server refused, and said why.
    Refused(String),
    /// The connection does not advertise the required private bot API.
    Unsupported(String),
}

struct Peer {
    relay: Connection,
    bot_definitions: bool,
    bot_assignments: bool,
    bot_assignment_replies: bool,
    bot_assignment_runs: bool,
    bot_activations: bool,
    bot_delete: bool,
}

/// One machine the hub keeps connected.
struct Link {
    id: String,
    name: Mutex<String>,
    target: Target,
    seen: Mutex<Seen>,
    /// While connected; dropping it closes the connection.
    connection: Mutex<Option<Peer>>,
    pending: Pending,
    /// Dropped to stop it: wakes its retry wait.
    wake: Mutex<Option<mpsc::Sender<()>>>,
    stopped: AtomicBool,
    /// Its server is this one.
    itself: AtomicBool,
}

impl Link {
    fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        self.wake.lock().unwrap().take();
        self.connection.lock().unwrap().take();
    }

    /// Send `message`, which carries `id`, and wait for the message
    /// answering it.
    fn ask(&self, id: &str, message: &Value) -> Result<Value, Failure> {
        let name = self.name.lock().unwrap().clone();
        let (answer, answered) = mpsc::channel();
        self.pending.lock().unwrap().insert(id.to_string(), answer);
        let sent = match self.connection.lock().unwrap().as_ref() {
            Some(peer) => {
                // Check the capabilities of the very connection used to send.
                if matches!(
                    message["type"].as_str(),
                    Some("bot_assignment_reply_append" | "bot_assignment_reply_list")
                ) && !peer.bot_assignment_replies
                {
                    self.pending.lock().unwrap().remove(id);
                    return Err(Failure::Unsupported(
                        "private bot replies are not available on this connection".into(),
                    ));
                }
                if matches!(
                    message["type"].as_str(),
                    Some("bot_assignment_start" | "bot_assignment_status")
                ) && !peer.bot_assignment_runs
                {
                    self.pending.lock().unwrap().remove(id);
                    return Err(Failure::Unsupported(
                        "private bot runs are not available on this connection".into(),
                    ));
                }
                if matches!(
                    message["type"].as_str(),
                    Some("bot_activation_daily_get" | "bot_activation_daily_set")
                ) && !peer.bot_activations
                {
                    self.pending.lock().unwrap().remove(id);
                    return Err(Failure::Unsupported(
                        "private bot activations are not available on this connection".into(),
                    ));
                }
                if message["type"] == "bot_delete" && !peer.bot_delete {
                    self.pending.lock().unwrap().remove(id);
                    return Err(Failure::Unsupported(
                        "private bot deletion is not available on this connection".into(),
                    ));
                }
                let allowed = match message["type"].as_str() {
                    Some("bot_list" | "bot_create") => peer.bot_definitions,
                    Some("bot_assignment_list" | "bot_assignment_submit") => peer.bot_assignments,
                    _ => true,
                };
                if !allowed {
                    self.pending.lock().unwrap().remove(id);
                    return Err(Failure::Unsupported(
                        "private bots are not available on this connection".into(),
                    ));
                }
                peer.relay.send(message).is_ok()
            }
            None => false,
        };
        let reply = if sent {
            answered.recv_timeout(ANSWER_DEADLINE).ok()
        } else {
            None
        };
        self.pending.lock().unwrap().remove(id);
        reply.ok_or_else(|| Failure::Unreachable(format!("{name} is not reachable")))
    }
}

/// The host's machines, kept connected.
pub struct Hub {
    paths: Paths,
    /// This run of the server (`hello`'s `instance`).
    instance: String,
    /// This machine's name, read once, when first asked for.
    name: OnceLock<String>,
    links: Mutex<Vec<Arc<Link>>>,
    /// Told when what `machines` says may have changed.
    watchers: Mutex<Vec<mpsc::SyncSender<()>>>,
    /// The phone's attachments, so a command reuses one already open.
    viewers: Mutex<Vec<Weak<Viewer>>>,
    counter: AtomicU64,
}

impl Hub {
    /// Start keeping this machine and those of `machines` connected.
    pub fn start(paths: Paths, instance: String, machines: &[Value]) -> Arc<Self> {
        let hub = Arc::new(Self {
            paths,
            instance,
            name: OnceLock::new(),
            links: Mutex::default(),
            watchers: Mutex::default(),
            viewers: Mutex::default(),
            counter: AtomicU64::new(0),
        });
        hub.spawn(THIS.into(), String::new(), Target::This);
        hub.set_machines(machines);
        hub
    }

    /// Follow `machines`, the host's list now: a machine no longer in it is
    /// let go, a new one is connected.
    pub fn set_machines(self: &Arc<Self>, machines: &[Value]) {
        let wanted = wanted(machines);
        let mut new = Vec::new();
        {
            let mut links = self.links.lock().unwrap();
            links.retain(|link| {
                let kept = link.target == Target::This
                    || wanted
                        .iter()
                        .any(|(id, _, target)| *id == link.id && *target == link.target);
                if !kept {
                    link.stop();
                }
                kept
            });
            for (id, name, target) in wanted {
                match links.iter().find(|link| link.id == id) {
                    Some(link) => *link.name.lock().unwrap() = name,
                    None => new.push((id, name, target)),
                }
            }
        }
        for (id, name, target) in new {
            self.spawn(id, name, target);
        }
        self.changed();
    }

    /// Let go of every machine.
    pub fn stop(&self) {
        for link in self.links.lock().unwrap().drain(..) {
            link.stop();
        }
        self.watchers.lock().unwrap().clear();
    }

    /// Every machine, as `/api/events`' `machines` says them.
    pub fn machines(&self) -> Value {
        // Out of the lock: it may run `tailscale status` and `hostname`.
        let this_name = self.name.get_or_init(host_name);
        let links = self.links.lock().unwrap();
        let list: Vec<Value> = links
            .iter()
            .filter(|link| !link.itself.load(Ordering::SeqCst))
            .map(|link| {
                let this = link.target == Target::This;
                let name = if this {
                    this_name.clone()
                } else {
                    link.name.lock().unwrap().clone()
                };
                link.seen.lock().unwrap().to_json(&link.id, &name, this)
            })
            .collect();
        Value::Array(list)
    }

    /// A receiver told when the machines may have changed; changes come
    /// together while it isn't read.
    pub fn watch(&self) -> mpsc::Receiver<()> {
        let (sender, receiver) = mpsc::sync_channel(1);
        self.watchers.lock().unwrap().push(sender);
        receiver
    }

    fn changed(&self) {
        self.watchers.lock().unwrap().retain(|watcher| {
            !matches!(
                watcher.try_send(()),
                Err(mpsc::TrySendError::Disconnected(_))
            )
        });
    }

    fn next(&self, what: &str) -> String {
        format!(
            "web-{what}-{}",
            self.counter.fetch_add(1, Ordering::Relaxed) + 1
        )
    }

    fn link(&self, machine: &str) -> Result<Arc<Link>, Failure> {
        self.links
            .lock()
            .unwrap()
            .iter()
            .find(|link| link.id == machine && !link.itself.load(Ordering::SeqCst))
            .cloned()
            .ok_or_else(|| Failure::Unknown(format!("there is no machine {machine:?}")))
    }

    /// Create `spec` on `machine`, and answer the definition the machine now
    /// holds. Only a connection that advertised the private bot API takes it.
    pub fn bot_create(&self, machine: &str, spec: &wire::BotSpec) -> Result<Value, Failure> {
        let id = self.next("bot-create");
        let reply = self.ask_bot(machine, &id, &wire::bot_create(&id, spec))?;
        let Some(Ok(wire::BotReply::Created(bot))) = wire::parse_bot_reply(&reply, &id) else {
            return Err(bad_bot_reply());
        };
        Ok(json!({
            "machine": machine,
            "bot": {
                "id": bot.id, "name": bot.spec.name,
                "cwd": bot.spec.cwd, "instructions": bot.spec.instructions,
            },
        }))
    }

    /// The owner's phone sees each bot's folder and instructions, as validated
    /// from the relay's list; non-owners never reach this.
    pub fn bots(&self, machine: &str) -> Result<Value, Failure> {
        let id = self.next("bots");
        let reply = self.ask_bot(machine, &id, &wire::bot_list(&id))?;
        let Some(Ok(wire::BotReply::List(bots))) = wire::parse_bot_reply(&reply, &id) else {
            return Err(bad_bot_reply());
        };
        let bots: Vec<_> = bots
            .into_iter()
            .map(|bot| {
                json!({
                    "id": bot.id, "name": bot.spec.name,
                    "cwd": bot.spec.cwd, "instructions": bot.spec.instructions,
                })
            })
            .collect();
        Ok(json!({"machine": machine, "bots": bots}))
    }

    pub fn bot_history(&self, machine: &str, bot: &str) -> Result<Value, Failure> {
        let id = self.next("bot-history");
        let reply = self.ask_bot(
            machine,
            &id,
            &json!({"type": "bot_assignment_list", "id": id, "botId": bot}),
        )?;
        if reply["type"] != "bot_assignments" || reply["botId"] != bot {
            return Err(bad_bot_reply());
        }
        let records = reply["assignments"]
            .as_array()
            .filter(|records| records.len() <= wire::BOT_ASSIGNMENT_LIMIT)
            .ok_or_else(bad_bot_reply)?;
        let records = records
            .iter()
            .map(|record| serde_json::from_value::<wire::BotAssignment>(record.clone()))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| bad_bot_reply())?;
        let (mut ids, mut submissions) = (HashSet::new(), HashSet::new());
        if !records.iter().all(|record| {
            record.valid_for(bot)
                && ids.insert(&record.id)
                && submissions.insert(&record.submission_id)
        }) {
            return Err(bad_bot_reply());
        }
        let mut history = json!({"machine": machine, "botId": bot, "assignments": records});
        // Older servers send no summaries; a malformed one is left out, not the list.
        if let Some(runs) = reply["runs"].as_object() {
            let runs: serde_json::Map<_, _> = records
                .iter()
                .filter_map(|record| {
                    let run = run_summary(runs.get(&record.id)?)?;
                    Some((record.id.clone(), Value::Object(run)))
                })
                .collect();
            history["runs"] = runs.into();
        }
        Ok(history)
    }

    pub fn submit_bot_assignment(
        &self,
        machine: &str,
        bot: &str,
        submission: &str,
        text: &str,
    ) -> Result<Value, Failure> {
        let id = self.next("bot-submit");
        let reply = self.ask_bot(
            machine,
            &id,
            &json!({
                "type": "bot_assignment_submit", "id": id, "botId": bot,
                "submissionId": submission, "text": text,
            }),
        )?;
        if reply["type"] != "bot_assignment_submitted" {
            return Err(bad_bot_reply());
        }
        let assignment: wire::BotAssignment =
            serde_json::from_value(reply["assignment"].clone()).map_err(|_| bad_bot_reply())?;
        if !assignment.valid_for(bot) || assignment.submission_id != submission {
            return Err(bad_bot_reply());
        }
        Ok(json!({"machine": machine, "assignment": assignment}))
    }

    pub fn bot_assignment_replies(
        &self,
        machine: &str,
        bot: &str,
        assignment: &str,
    ) -> Result<Value, Failure> {
        let id = self.next("bot-replies");
        let answer = self.ask_bot(
            machine,
            &id,
            &json!({"type": "bot_assignment_reply_list", "id": id, "botId": bot, "assignmentId": assignment}),
        )?;
        if answer["type"] != "bot_assignment_replies"
            || answer["botId"] != bot
            || answer["assignmentId"] != assignment
        {
            return Err(bad_bot_reply());
        }
        let records = answer["replies"]
            .as_array()
            .filter(|records| records.len() <= wire::BOT_ASSIGNMENT_REPLY_LIMIT)
            .ok_or_else(bad_bot_reply)?;
        let mut ids = HashSet::new();
        let replies = records
            .iter()
            .map(|record| {
                let reply: wire::BotAssignmentReply =
                    parse_bot_assignment_reply(record, bot, assignment)?;
                if !ids.insert(reply.reply_id.clone()) {
                    return Err(bad_bot_reply());
                }
                Ok(reply)
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(
            json!({"machine": machine, "botId": bot, "assignmentId": assignment, "replies": replies}),
        )
    }

    pub fn append_bot_assignment_reply(
        &self,
        machine: &str,
        bot: &str,
        assignment: &str,
        reply_id: &str,
        text: &str,
    ) -> Result<Value, Failure> {
        let id = self.next("bot-reply");
        let answer = self.ask_bot(
            machine,
            &id,
            &json!({"type": "bot_assignment_reply_append", "id": id, "botId": bot,
                "assignmentId": assignment, "replyId": reply_id, "text": text}),
        )?;
        if answer["type"] != "bot_assignment_reply_appended" {
            return Err(bad_bot_reply());
        }
        let reply = parse_bot_assignment_reply(&answer["reply"], bot, assignment)?;
        if reply.reply_id != reply_id {
            return Err(bad_bot_reply());
        }
        Ok(json!({"machine": machine, "reply": reply}))
    }

    pub fn bot_assignment_run(
        &self,
        machine: &str,
        bot: &str,
        assignment: &str,
        start: bool,
    ) -> Result<Value, Failure> {
        let kind = if start {
            "bot_assignment_start"
        } else {
            "bot_assignment_status"
        };
        let id = self.next("bot-run");
        let reply = self.ask_bot(
            machine,
            &id,
            &json!({"type": kind, "id": id, "botId": bot, "assignmentId": assignment}),
        )?;
        let invalid = || Failure::Unreachable("unexpected private bot run reply".into());
        let mut run = run_summary(&reply).ok_or_else(invalid)?;
        if reply["type"] != "bot_assignment_run"
            || reply["botId"] != bot
            || reply["assignmentId"] != assignment
        {
            return Err(invalid());
        }
        run.insert("machine".into(), json!(machine));
        run.insert("botId".into(), json!(bot));
        run.insert("assignmentId".into(), json!(assignment));
        Ok(Value::Object(run))
    }

    /// Delete the bot on `machine`; its conversations stay.
    pub fn bot_delete(&self, machine: &str, bot: &str) -> Result<Value, Failure> {
        let id = self.next("bot-delete");
        let reply = self.ask_bot(
            machine,
            &id,
            &json!({"type": "bot_delete", "id": id, "botId": bot}),
        )?;
        if reply != wire::bot_deleted(&id, bot) {
            return Err(bad_bot_reply());
        }
        Ok(json!({"machine": machine, "botId": bot, "deleted": true}))
    }

    /// Read the bot's daily rule (with the machine's clock, when its server
    /// tells it), or replace it with `set` (`null` turns it off).
    pub fn bot_daily(
        &self,
        machine: &str,
        bot: &str,
        set: Option<&Value>,
    ) -> Result<Value, Failure> {
        let id = self.next("bot-daily");
        let request = match set {
            Some(daily) => {
                json!({"type": "bot_activation_daily_set", "id": id, "botId": bot, "daily": daily})
            }
            None => json!({"type": "bot_activation_daily_get", "id": id, "botId": bot}),
        };
        let reply = self.ask_bot(machine, &id, &request)?;
        let daily = &reply["daily"];
        if reply["type"] != "bot_activation_daily"
            || reply["botId"] != bot
            || !(daily.is_null() || wire::BotDailyActivation::parse(daily).is_ok())
        {
            return Err(bad_bot_reply());
        }
        let mut answer = json!({"machine": machine, "botId": bot, "daily": daily});
        // A newer server's read names its clock; an older one's doesn't.
        if let Some(clock) = wire::MachineClock::parse(&reply["clock"]) {
            answer["clock"] = json!(clock);
        }
        Ok(answer)
    }

    fn ask_bot(&self, machine: &str, id: &str, message: &Value) -> Result<Value, Failure> {
        let reply = self.link(machine)?.ask(id, message)?;
        if reply["type"] == "error" && reply["message"].is_string() {
            return Err(refusal(&reply));
        }
        Ok(reply)
    }

    /// Start a session in `cwd` on `machine`: its id.
    pub fn open(&self, machine: &str, cwd: &str) -> Result<String, Failure> {
        let link = self.link(machine)?;
        let id = self.next("open");
        let reply = link.ask(&id, &wire::open(&id, cwd))?;
        match reply["type"].as_str() {
            Some("opened") => Ok(reply["session"].as_str().unwrap_or_default().to_string()),
            _ => Err(refusal(&reply)),
        }
    }

    /// `machine`'s folder `path` (empty: the home), as its server's `folder`.
    pub fn browse(&self, machine: &str, path: &str) -> Result<Value, Failure> {
        let link = self.link(machine)?;
        let id = self.next("browse");
        let reply = link.ask(&id, &wire::browse(&id, path))?;
        match reply["type"].as_str() {
            Some("folder") => Ok(reply),
            _ => Err(refusal(&reply)),
        }
    }

    /// Attach to `session` on `machine` as one more client: its snapshot,
    /// then its records, until the returned viewer is dropped. With
    /// `secrets`, for the phone's stream of one of this machine's sessions,
    /// its `gentle-secret` requests too ([`Hub::answer_secret`]).
    pub fn view(&self, machine: &str, session: &str, secrets: bool) -> Result<Watching, Failure> {
        let link = self.link(machine)?;
        let name = link.name.lock().unwrap().clone();
        let (connection, _) = self
            .reach(&link.target)
            .map_err(|error| Failure::Unreachable(format!("{error:#}")))?;
        let connection = Arc::new(connection);
        let serial = self.counter.fetch_add(1, Ordering::Relaxed) + 1;
        let pending = Pending::default();
        let shown = Shown::default();
        let (records, received) = mpsc::sync_channel(VIEW_BACKLOG);
        let behind = Arc::new(AtomicBool::new(false));
        {
            let incoming = connection.incoming();
            let viewer = Dispatched {
                serial,
                pending: pending.clone(),
                shown: shown.clone(),
                session: session.to_string(),
                // Weak: dropping the viewer still closes the connection.
                connection: Arc::downgrade(&connection),
            };
            let behind = behind.clone();
            std::thread::Builder::new()
                .name("web-viewer".into())
                .spawn(move || dispatch(&incoming, &viewer, records, &behind))
                .map_err(|error| Failure::Unreachable(error.to_string()))?;
        }
        // Only this machine's server: another machine's requests aren't
        // the phone's to answer yet. An attach refused for its offer to
        // take secrets is tried again without: the phone still follows.
        let attaches = if secrets && link.target == Target::This {
            vec![wire::attach_taking_secrets(session), wire::attach(session)]
        } else {
            vec![wire::attach(session)]
        };
        let mut snapshot = None;
        for (tried, attach) in attaches.iter().enumerate() {
            connection
                .send(attach)
                .map_err(|error| Failure::Unreachable(format!("{error:#}")))?;
            match received.recv_timeout(ANSWER_DEADLINE) {
                Ok(message) if message["type"] == "snapshot" => {
                    snapshot = Some(message);
                    break;
                }
                Ok(message) if message["type"] == "error" && tried + 1 < attaches.len() => {}
                Ok(message) => return Err(refusal(&message)),
                Err(_) => {
                    return Err(Failure::Unreachable(format!(
                        "{name} did not send the session"
                    )));
                }
            }
        }
        let snapshot = snapshot.ok_or_else(|| Failure::Refused("refused".into()))?;
        let viewer = Arc::new(Viewer {
            machine: machine.to_string(),
            session: session.to_string(),
            serial,
            connection,
            pending,
            shown,
            counter: AtomicU64::new(0),
        });
        let mut viewers = self.viewers.lock().unwrap();
        viewers.retain(|viewer| viewer.strong_count() > 0);
        viewers.push(Arc::downgrade(&viewer));
        Ok(Watching {
            viewer,
            snapshot,
            records: received,
            behind,
        })
    }

    /// An attachment to `session` on `machine` already open, or a new one
    /// for as long as it is held.
    fn viewer(&self, machine: &str, session: &str) -> Result<Arc<Viewer>, Failure> {
        let open = self
            .viewers
            .lock()
            .unwrap()
            .iter()
            .filter_map(Weak::upgrade)
            .find(|viewer| viewer.machine == machine && viewer.session == session);
        match open {
            Some(viewer) => Ok(viewer),
            None => Ok(self.view(machine, session, false)?.viewer),
        }
    }

    /// Answer secret request `id` of `session` on `machine`, as a phone's
    /// stream was shown it (`<viewer>/<server's id>`), with that phone's
    /// `reply` ([`secret_reply`]): on that stream's connection, so the server
    /// takes it from a client it asked and tells every other one it's gone,
    /// and that the phone answered. `Err(None)`: the reply doesn't fit the
    /// request.
    pub fn answer_secret(
        &self,
        machine: &str,
        session: &str,
        id: &str,
        reply: &Value,
    ) -> Result<(), Option<Failure>> {
        let gone = || Some(Failure::Refused(SECRET_GONE.into()));
        let (serial, id) = id
            .split_once('/')
            .and_then(|(serial, id)| Some((serial.parse::<u64>().ok()?, id)))
            .ok_or_else(gone)?;
        let viewer = self
            .viewers
            .lock()
            .unwrap()
            .iter()
            .filter_map(Weak::upgrade)
            .find(|viewer| {
                viewer.serial == serial && viewer.machine == machine && viewer.session == session
            })
            .ok_or_else(gone)?;
        let asked = viewer
            .shown
            .lock()
            .unwrap()
            .get(id)
            .cloned()
            .ok_or_else(gone)?;
        let mut answer = secret_reply(&asked, reply).map_err(|_| None)?;
        // Taken once: a second reply finds it gone.
        if viewer.shown.lock().unwrap().remove(id).is_none() {
            wipe_value(&mut answer);
            return Err(gone());
        }
        let sent = viewer.connection.send(&wire::secret_answer_by(
            session,
            id,
            &answer,
            wire::BY_PHONE,
        ));
        wipe_value(&mut answer);
        sent.map_err(|_| Some(Failure::Unreachable("the machine did not answer".into())))
    }

    /// Send `command` to `session`'s agent on `machine`: its response, or
    /// the relay's refusal as a failed response.
    pub fn command(&self, machine: &str, session: &str, command: Value) -> Result<Value, Failure> {
        let kind = command["type"].clone();
        let viewer = self.viewer(machine, session)?;
        let id = format!("web-{}", viewer.counter.fetch_add(1, Ordering::Relaxed) + 1);
        let reply = viewer.ask(&id, &wire::request(session, &id, command))?;
        match reply["type"].as_str() {
            Some("response") => Ok(reply["record"].clone()),
            _ => Ok(
                json!({"type": "response", "command": kind, "success": false,
                "error": reply["message"].as_str().unwrap_or("refused")}),
            ),
        }
    }

    /// Ask Gentle Shell's extension in `session` on `machine` one Desktop
    /// request, `method` with `params`: its answer (`ok`, `data`, `error`).
    /// The relay sends it as the session's `/gentle:desktop` prompt and the
    /// widget record that answers it reaches only this attachment.
    pub fn desktop(
        &self,
        machine: &str,
        session: &str,
        method: &str,
        params: Value,
    ) -> Result<Value, Failure> {
        let viewer = self.viewer(machine, session)?;
        let n = viewer.counter.fetch_add(1, Ordering::Relaxed) + 1;
        let (id, request) = (format!("web-{n}"), format!("web-desktop-{n}"));
        let payload = json!({
            "schema": pi_rpc::desktop_rpc::SCHEMA,
            "requestId": request,
            "method": method,
            "params": params,
        });
        let (answer, answered) = mpsc::channel();
        let waiting = desktop_key(&request);
        viewer
            .pending
            .lock()
            .unwrap()
            .insert(waiting.clone(), answer);
        let accepted = viewer.ask(&id, &wire::desktop(session, &id, &payload.to_string()));
        let reply = match accepted {
            Ok(reply) if reply["type"] == "response" && reply["record"]["success"] != false => {
                answered.recv_timeout(ANSWER_DEADLINE).map_err(|_| {
                    Failure::Unreachable("the session did not answer the request".into())
                })
            }
            Ok(reply) if reply["type"] == "response" => Err(Failure::Refused(
                reply["record"]["error"]
                    .as_str()
                    .unwrap_or("the session refused the request")
                    .to_string(),
            )),
            Ok(reply) => Err(refusal(&reply)),
            Err(failure) => Err(failure),
        };
        viewer.pending.lock().unwrap().remove(&waiting);
        reply
    }

    /// The id of the yes/no question `session` on `machine` waits on, if
    /// any: read from a snapshot of its own.
    pub fn confirm_question(&self, machine: &str, session: &str) -> Option<String> {
        let watching = self.view(machine, session, false).ok()?;
        watching.snapshot["questions"]
            .as_array()?
            .iter()
            .find(|question| question["method"] == "confirm")?["id"]
            .as_str()
            .map(str::to_string)
    }

    /// Approve or deny the yes/no question `id` of `session` on `machine`,
    /// while it is the one the session waits on: what a notification's
    /// Approve and Deny do, never a later question the owner hasn't seen.
    pub fn approve(
        &self,
        machine: &str,
        session: &str,
        id: &str,
        confirmed: bool,
    ) -> Result<(), Failure> {
        if self.confirm_question(machine, session).as_deref() != Some(id) {
            return Err(Failure::Refused(
                "that question was answered or replaced; open the session".into(),
            ));
        }
        self.answer(machine, session, id, &json!({"confirmed": confirmed}))
    }

    /// Close `session` on `machine`: its agent stops, whoever else follows
    /// it (a close with undo would only let go of this client while a tab
    /// on a computer follows it).
    pub fn close(&self, machine: &str, session: &str) -> Result<(), Failure> {
        let link = self.link(machine)?;
        let sent = link
            .connection
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|peer| peer.relay.send(&wire::close(session)).is_ok());
        if sent {
            return Ok(());
        }
        let name = link.name.lock().unwrap().clone();
        Err(Failure::Unreachable(format!("{name} is not reachable")))
    }

    /// Answer `session`'s question `id` on `machine` with `answer`'s
    /// `value`, `confirmed` or `cancelled`.
    pub fn answer(
        &self,
        machine: &str,
        session: &str,
        id: &str,
        answer: &Value,
    ) -> Result<(), Failure> {
        let viewer = self.viewer(machine, session)?;
        let mut message = json!({"type": "answer", "session": session, "id": id});
        for field in ["value", "confirmed", "cancelled"] {
            if let Some(given) = answer.get(field) {
                message[field] = given.clone();
            }
        }
        let reply = viewer.ask(id, &message)?;
        match reply["type"].as_str() {
            Some("resolved") => Ok(()),
            _ => Err(refusal(&reply)),
        }
    }

    /// Keep `target` connected on a thread of its own.
    fn spawn(self: &Arc<Self>, id: String, name: String, target: Target) {
        let (wake, woken) = mpsc::channel();
        let link = Arc::new(Link {
            id,
            name: Mutex::new(name),
            target,
            seen: Mutex::new(Seen::new()),
            connection: Mutex::default(),
            pending: Pending::default(),
            wake: Mutex::new(Some(wake)),
            stopped: AtomicBool::new(false),
            itself: AtomicBool::new(false),
        });
        self.links.lock().unwrap().push(link.clone());
        let hub = Arc::downgrade(self);
        let spawned = std::thread::Builder::new()
            .name("hub-link".into())
            .spawn(move || keep(&hub, &link, &woken));
        if let Err(error) = spawned {
            eprintln!("hub: could not follow a machine: {error}");
        }
    }

    /// Connect to `target`: the connection past `hello`, and the server's.
    fn reach(&self, target: &Target) -> Result<(Connection, Value)> {
        match target {
            Target::This => {
                let socket = local::connect(&self.paths)?;
                let connection =
                    Connection::plain(local::relay_stream(socket), "this machine".into())?;
                let hello = plain::greet(&connection, HELLO_DEADLINE)?
                    .ok_or_else(|| anyhow!("this machine's server did not answer"))?;
                Ok((connection, hello))
            }
            Target::Ssh { destination, port } => pi_rpc::remote::ssh::connect(destination, *port),
            Target::Tailnet { host, port } => pi_rpc::remote::tailnet::connect(host, *port),
        }
    }
}

/// The machines of the list the hub follows, by fingerprint: their id,
/// name and how to reach them; the first of two with one fingerprint.
fn wanted(machines: &[Value]) -> Vec<(String, String, Target)> {
    let mut wanted: Vec<(String, String, Target)> = Vec::new();
    for entry in machines {
        if entry["fingerprint"] == THIS_MACHINE {
            continue;
        }
        let (Some(target), Some(id)) = (Target::of(entry), entry["fingerprint"].as_str()) else {
            continue;
        };
        if wanted.iter().any(|(listed, _, _)| listed == id) {
            continue;
        }
        let name = entry["name"].as_str().unwrap_or(id).to_string();
        wanted.push((id.to_string(), name, target));
    }
    wanted
}

/// The fields of an assignment run a phone may see, when `run` is well formed:
/// its state, session and availability, and why it was not delivered or its
/// session can't come back; `activity` only when it names one.
fn run_summary(run: &Value) -> Option<serde_json::Map<String, Value>> {
    let session = match run.get("sessionId")? {
        Value::Null => None,
        Value::String(id) if wire::saved_id(id) => Some(id),
        _ => return None,
    };
    let available = run["sessionAvailable"].as_bool()?;
    let state = run["state"].as_str()?;
    let well_formed = match state {
        "queued" => session.is_none(),
        "notDelivered" => run["reason"].is_string(),
        "unconfirmed" | "delivered" => session.is_some(),
        _ => false,
    };
    if !well_formed || (available && session.is_none()) {
        return None;
    }
    let mut summary = serde_json::Map::new();
    summary.insert("state".into(), json!(state));
    summary.insert("sessionId".into(), json!(session));
    summary.insert("sessionAvailable".into(), json!(available));
    for field in ["reason", "unavailableReason"] {
        if let Some(reason) = run.get(field) {
            summary.insert(field.into(), json!(reason.as_str()?));
        }
    }
    if let Some(activity) = run["activity"].as_str().and_then(Activity::parse) {
        summary.insert("activity".into(), json!(activity.as_str()));
    }
    Some(summary)
}

fn parse_bot_assignment_reply(
    record: &Value,
    bot: &str,
    assignment: &str,
) -> Result<wire::BotAssignmentReply, Failure> {
    let reply: wire::BotAssignmentReply =
        serde_json::from_value(record.clone()).map_err(|_| bad_bot_reply())?;
    if !reply.valid_for(bot) || reply.assignment_id != assignment {
        return Err(bad_bot_reply());
    }
    Ok(reply)
}

fn bad_bot_reply() -> Failure {
    Failure::Unreachable("the machine did not confirm the private bot request".into())
}

/// The refusal in `reply`, an `error`.
fn refusal(reply: &Value) -> Failure {
    Failure::Refused(
        reply["message"]
            .as_str()
            .or_else(|| reply["reason"].as_str())
            .unwrap_or("refused")
            .to_string(),
    )
}

/// Keep `link` connected until it is stopped or the hub is gone.
fn keep(hub: &Weak<Hub>, link: &Arc<Link>, woken: &mpsc::Receiver<()>) {
    let mut delay = FIRST_RETRY;
    loop {
        let Some(strong) = hub.upgrade() else {
            return;
        };
        if link.stopped.load(Ordering::SeqCst) {
            return;
        }
        let reached = strong.reach(&link.target);
        let instance = strong.instance.clone();
        drop(strong);
        match reached {
            Ok((connection, hello)) => {
                if link.target != Target::This && hello["instance"] == instance.as_str() {
                    // This server, listed by another of its addresses.
                    link.itself.store(true, Ordering::SeqCst);
                    if let Some(hub) = hub.upgrade() {
                        hub.changed();
                    }
                    return;
                }
                let incoming = connection.incoming();
                let _ = connection.send(&json!({"type": "list"}));
                let os = match link.target {
                    Target::This => Some(std::env::consts::OS.to_string()),
                    _ => plain::server_os(&hello).map(str::to_string),
                };
                *link.connection.lock().unwrap() = Some(Peer {
                    relay: connection,
                    bot_definitions: wire::supports_bot_definitions(&hello),
                    bot_assignments: wire::supports_bot_assignments(&hello),
                    bot_assignment_replies: hello["botAssignmentReplies"] == true,
                    bot_assignment_runs: wire::supports_bot_assignment_runs(&hello),
                    bot_activations: hello["botActivations"] == true,
                    bot_delete: wire::supports_bot_delete(&hello),
                });
                if link.stopped.load(Ordering::SeqCst) {
                    link.connection.lock().unwrap().take();
                    return;
                }
                link.seen.lock().unwrap().connected(now_ms(), os);
                notify(hub);
                let since = Instant::now();
                while let Ok(message) = incoming.recv_blocking() {
                    heard(hub, link, &message);
                }
                link.connection.lock().unwrap().take();
                link.pending.lock().unwrap().clear();
                if since.elapsed() >= LAST_RETRY {
                    // It held a while: try again soon.
                    delay = FIRST_RETRY;
                }
            }
            Err(error) => {
                let name = link.name.lock().unwrap().clone();
                eprintln!("hub: could not reach {}: {error:#}", name);
            }
        }
        link.seen.lock().unwrap().lost(now_ms());
        notify(hub);
        // Stopped: its sender is gone, which ends the wait at once.
        if !matches!(
            woken.recv_timeout(delay),
            Err(mpsc::RecvTimeoutError::Timeout)
        ) {
            return;
        }
        delay = (delay * 2).min(LAST_RETRY);
    }
}

fn notify(hub: &Weak<Hub>) {
    if let Some(hub) = hub.upgrade() {
        hub.changed();
    }
}

/// Take `message` from `link`'s server: its sessions, or an answer.
fn heard(hub: &Weak<Hub>, link: &Link, message: &Value) {
    if message["type"] == "sessions" {
        link.seen
            .lock()
            .unwrap()
            .listed(wire::parse_sessions(message));
        notify(hub);
        return;
    }
    if let Some(id) = message["id"].as_str()
        && let Some(waiter) = link.pending.lock().unwrap().remove(id)
    {
        let _ = waiter.send(message.clone());
    }
}

/// What a phone viewing a session gets: its snapshot, then its records
/// (`event`, `resolved`, `detached`) until the attachment ends.
pub struct Watching {
    pub viewer: Arc<Viewer>,
    pub snapshot: Value,
    pub records: mpsc::Receiver<Value>,
    behind: Arc<AtomicBool>,
}

impl Watching {
    /// Whether `records` ended because the phone fell [`VIEW_BACKLOG`]
    /// records behind.
    pub fn fell_behind(&self) -> bool {
        self.behind.load(Ordering::SeqCst)
    }
}

/// The secret requests shown on a viewer's connection and not answered or
/// gone yet, by the server's id.
type Shown = Arc<Mutex<HashMap<String, Asked>>>;

/// One attachment of the phone to one session; dropping it detaches.
pub struct Viewer {
    machine: String,
    session: String,
    /// The hub's number for it, in the secret ids its phone is given.
    serial: u64,
    connection: Arc<Connection>,
    pending: Pending,
    shown: Shown,
    counter: AtomicU64,
}

impl Viewer {
    /// Send `message`, answered by a message with `id`, and wait for it.
    fn ask(&self, id: &str, message: &Value) -> Result<Value, Failure> {
        let (answer, answered) = mpsc::channel();
        self.pending.lock().unwrap().insert(id.to_string(), answer);
        let reply = match self.connection.send(message) {
            Ok(()) => answered.recv_timeout(ANSWER_DEADLINE).ok(),
            Err(_) => None,
        };
        self.pending.lock().unwrap().remove(id);
        reply.ok_or_else(|| Failure::Unreachable("the machine did not answer".into()))
    }
}

/// What a viewer's dispatch thread shares with it.
struct Dispatched {
    serial: u64,
    pending: Pending,
    shown: Shown,
    session: String,
    connection: Weak<Connection>,
}

impl Dispatched {
    /// Take a `secret`, `secret_answered` or `secret_gone` of the viewer's
    /// session: what goes on to the phone, if anything, under the phone's
    /// id for it (`<viewer>/<server's id>`). An op the phone can't show is
    /// refused (`capabilities` never comes: the server answers it); an
    /// `ask` or `confirm` is remembered until answered or gone, and who
    /// answered one the phone still shows goes on before its
    /// `secret_gone`.
    fn secret(&self, mut message: Value) -> Option<Value> {
        let id = message["id"].as_str()?.to_string();
        let phones = json!(format!("{}/{id}", self.serial));
        if message["type"] == "secret_gone" {
            self.shown.lock().unwrap().remove(&id)?;
            message["id"] = phones;
            return Some(message);
        }
        if message["type"] == "secret_answered" {
            if !self.shown.lock().unwrap().contains_key(&id) {
                return None;
            }
            message["id"] = phones;
            return Some(message);
        }
        if let Some(asked) = Asked::of(&message["request"]) {
            self.shown.lock().unwrap().insert(id, asked);
            message["id"] = phones;
            return Some(message);
        }
        let answer = json!({"error": {"kind": "bad_request",
            "message": "the phone shows only ask and confirm requests"}});
        if let Some(connection) = self.connection.upgrade() {
            let _ = connection.send(&wire::secret_answer(&self.session, &id, &answer));
        }
        None
    }
}

/// Pass what a viewer's server sends: answers to whoever waits for them,
/// and the session's own messages to `records`, until the connection ends.
/// With `records` full, it lets them go and says the phone is `behind`.
fn dispatch(
    incoming: &async_channel::Receiver<Value>,
    viewer: &Dispatched,
    records: mpsc::SyncSender<Value>,
    behind: &AtomicBool,
) {
    let (pending, session) = (&viewer.pending, viewer.session.as_str());
    let mut records = Some(records);
    while let Ok(message) = incoming.recv_blocking() {
        let kind = message["type"].as_str().unwrap_or_default();
        // A secret request's id is the server's own, never a waiter's.
        let secret = matches!(kind, "secret" | "secret_answered" | "secret_gone");
        let message = match secret {
            true if message["session"] != session => continue,
            true => match viewer.secret(message) {
                Some(passed) => passed,
                None => continue,
            },
            false => message,
        };
        let kind = message["type"].as_str().unwrap_or_default();
        let waiter = match secret {
            true => None,
            false => message["id"]
                .as_str()
                .and_then(|id| pending.lock().unwrap().remove(id)),
        };
        // The widget that answers a Desktop request goes to its asker.
        if kind == "event"
            && let Some((request, answer)) = desktop_answer(&message["record"])
            && let Some(waiter) = pending.lock().unwrap().remove(&desktop_key(&request))
        {
            let _ = waiter.send(answer);
            continue;
        }
        if let Some(waiter) = waiter {
            let _ = waiter.send(message.clone());
            // A question answered is news for the stream too.
            if kind != "resolved" {
                continue;
            }
        }
        let ours = message["session"] == session;
        let record = matches!(
            kind,
            "snapshot"
                | "event"
                | "resolved"
                | "detached"
                | "secret"
                | "secret_answered"
                | "secret_gone"
        )
            // Its attach refused: no `id`, its session.
            || kind == "error" && message.get("id").is_none();
        // Nobody reads them for a command's own attachment: dropped.
        if ours
            && record
            && let Some(sink) = &records
            && let Err(error) = sink.try_send(message)
        {
            if matches!(error, mpsc::TrySendError::Full(_)) {
                behind.store(true, Ordering::SeqCst);
            }
            records = None;
        }
    }
    pending.lock().unwrap().clear();
}

/// Where a Desktop request `request` waits for its answer among the
/// pending ids, apart from the relay's own message ids.
fn desktop_key(request: &str) -> String {
    format!("desktop\n{request}")
}

/// The `requestId` and inner answer a Desktop widget `record` carries.
fn desktop_answer(record: &Value) -> Option<(String, Value)> {
    if record["type"] != "extension_ui_request"
        || record["method"] != "setWidget"
        || record["widgetKey"] != pi_rpc::desktop_rpc::WIDGET_KEY
    {
        return None;
    }
    let line = record["widgetLines"].as_array()?.first()?.as_str()?;
    let answer: Value = serde_json::from_str(line).ok()?;
    let request = answer["requestId"].as_str()?.to_string();
    Some((request, answer))
}

/// This machine's name: its Tailscale machine name, else what `hostname`
/// says, without its domain.
fn host_name() -> String {
    let status = crate::tailnet::Tailscale::find().and_then(|tailscale| tailscale.status());
    named(
        status.as_ref().ok().and_then(|status| status.machine()),
        || {
            // No console window of its own on Windows, like the tailscale CLI.
            let mut command = pi_rpc::command("hostname");
            command.stdin(std::process::Stdio::null());
            pi_rpc::output_within(&mut command, Duration::from_secs(5))
                .filter(|(ok, _)| *ok)
                .and_then(|(_, out)| {
                    let name = out.trim().split('.').next()?.to_string();
                    (!name.is_empty()).then_some(name)
                })
        },
    )
}

/// `tailnet`, the Tailscale machine name, else what `hostname` reads.
fn named(tailnet: Option<&str>, hostname: impl FnOnce() -> Option<String>) -> String {
    tailnet
        .map(str::to_string)
        .or_else(hostname)
        .unwrap_or_else(|| "This machine".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the hub keeps of a request it showed: an `ask` with its
    /// checkbox (with the toggle offered).
    fn shown(op: &str) -> Asked {
        Asked {
            op: op.to_string(),
            toggle: true,
        }
    }

    /// The phone's replies give the asking command exactly what the
    /// desktop dialog prints (`gentle_core::secret`'s `answered`,
    /// `cancelled`, `confirmed`), and a reply that doesn't fit is refused
    /// without echoing what was typed.
    #[test]
    fn a_phones_secret_reply_is_the_answer_the_desktop_dialog_gives() {
        let reply =
            |op: &str, reply: Value| secret_reply(&shown(op), &reply).map(|a| a.to_string());
        assert_eq!(
            reply("ask", json!({"value": "s3cret", "toggle": false})),
            Ok(r#"{"ok":{"value":"s3cret","toggle":false}}"#.into())
        );
        assert_eq!(
            reply("ask", json!({"value": "s3cret", "toggle": true})),
            Ok(r#"{"ok":{"value":"s3cret","toggle":true}}"#.into())
        );
        assert_eq!(
            reply("ask", json!({"value": "s3cret"})),
            Ok(r#"{"ok":{"value":"s3cret","toggle":false}}"#.into())
        );
        let cancelled = Ok(r#"{"ok":{"cancelled":true}}"#.to_string());
        assert_eq!(
            reply("ask", json!({"value": "", "toggle": true})),
            cancelled
        );
        assert_eq!(reply("ask", json!({"cancelled": true})), cancelled);
        assert_eq!(reply("confirm", json!({"cancelled": true})), cancelled);
        assert_eq!(
            reply("confirm", json!({"approved": true})),
            Ok(r#"{"ok":{"approved":true}}"#.into())
        );
        assert_eq!(
            reply("confirm", json!({"approved": false})),
            Ok(r#"{"ok":{"approved":false}}"#.into())
        );
        for (op, wrong) in [
            ("ask", json!({"approved": true})),
            ("ask", json!({"value": 7})),
            ("ask", json!({"value": "CANARY", "toggle": "yes"})),
            (
                "ask",
                json!({"value": "CANARY", "cancelled": false, "toggle": 1}),
            ),
            ("confirm", json!({"value": "CANARY"})),
            ("confirm", json!({"approved": "yes"})),
            ("capabilities", json!({"value": "CANARY"})),
        ] {
            let refused = secret_reply(&shown(op), &wrong).unwrap_err();
            assert!(!refused.contains("CANARY"), "{op} {wrong}: {refused}");
        }
        let mut answer = secret_reply(&shown("ask"), &json!({"value": "CANARY"})).unwrap();
        wipe_value(&mut answer);
        assert_eq!(answer["ok"]["value"], "");
    }

    /// A request that offered no checkbox is answered `toggle: false`
    /// whatever the phone says; the hub remembers which offered one, and
    /// keeps nothing of an op the phone can't show.
    #[test]
    fn a_toggle_the_request_never_offered_is_false() {
        let bare = Asked::of(&json!({"op": "ask", "title": "t"})).unwrap();
        assert_eq!(
            bare,
            Asked {
                op: "ask".into(),
                toggle: false
            }
        );
        let boxed = json!({"op": "ask", "toggle": {"label": "Save", "suggested": true}});
        assert!(Asked::of(&boxed).unwrap().toggle);
        assert_eq!(Asked::of(&json!({"op": "capabilities"})), None);
        assert_eq!(Asked::of(&json!({"op": "eval"})), None);
        assert_eq!(
            secret_reply(&bare, &json!({"value": "v", "toggle": true})),
            Ok(json!({"ok": {"value": "v", "toggle": false}}))
        );
        assert!(secret_reply(&bare, &json!({"value": "v", "toggle": 1})).is_err());
    }

    #[test]
    fn a_desktop_widget_is_the_answer_to_its_request() {
        let line = json!({"schema": "gentle-shell.desktop-rpc/v1", "type": "response", "requestId": "web-desktop-3", "ok": true, "data": {"jobs": []}});
        let record = json!({
            "type": "extension_ui_request", "method": "setWidget",
            "widgetKey": "gentle-desktop-rpc", "widgetLines": [line.to_string()],
        });
        assert_eq!(
            desktop_answer(&record),
            Some(("web-desktop-3".to_string(), line))
        );
        let mut other = record.clone();
        other["widgetKey"] = json!("gentle-todo");
        assert_eq!(desktop_answer(&other), None);
        assert_eq!(desktop_answer(&json!({"type": "agent_start"})), None);
        assert_ne!(
            desktop_key("web-1"),
            "web-1",
            "apart from the relay's own ids"
        );
    }

    fn session(id: &str, activity: Activity) -> SessionInfo {
        SessionInfo {
            activity: Some(activity),
            since: Some(500),
            ..SessionInfo::named(id, id)
        }
    }

    #[test]
    fn this_machine_goes_by_its_tailscale_name_else_its_hostname() {
        let unasked = || -> Option<String> { panic!("hostname run with a tailnet name") };
        assert_eq!(named(Some("bee"), unasked), "bee");
        assert_eq!(named(None, || Some("gentleman".into())), "gentleman");
        assert_eq!(named(None, || None), "This machine");
    }

    #[test]
    fn a_machine_out_of_reach_keeps_when_it_was_last_seen_and_nothing_shows_working() {
        let mut seen = Seen::new();
        let entry = seen.to_json("ssh://me@box", "box", false);
        assert_eq!(
            (&entry["status"], &entry["lastSeen"]),
            (&json!("connecting"), &json!(null))
        );

        seen.connected(1_000, Some("linux".into()));
        seen.listed(vec![
            session("a", Activity::Working),
            session("b", Activity::Waiting),
            SessionInfo {
                closed: true,
                ..session("c", Activity::Idle)
            },
        ]);
        let entry = seen.to_json("ssh://me@box", "box", false);
        assert_eq!(entry["status"], "connected");
        assert_eq!(entry["os"], "linux");
        assert_eq!(entry["sessions"][0]["state"], "working");
        // A session closed with undo is out of every list a person sees.
        assert_eq!(entry["sessions"].as_array().unwrap().len(), 2);

        seen.lost(5_000);
        let entry = seen.to_json("ssh://me@box", "box", false);
        assert_eq!(entry["status"], "unreachable");
        assert_eq!(entry["lastSeen"], 5_000);
        assert_eq!(entry["os"], "linux");
        // Its sessions stay as last known, none of them working.
        let states: Vec<&Value> = entry["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| &s["state"])
            .collect();
        assert_eq!(states, [&json!("idle"), &json!("waiting")]);
        assert_eq!(entry["sessions"][0]["since"], 500);

        // Failing again doesn't move when it was last seen.
        seen.lost(9_000);
        assert_eq!(seen.to_json("x", "x", false)["lastSeen"], 5_000);

        // Back: as it says now.
        seen.connected(10_000, None);
        let entry = seen.to_json("x", "x", false);
        assert_eq!(
            (&entry["status"], &entry["lastSeen"], &entry["os"]),
            (&json!("connected"), &json!(10_000), &json!("linux"))
        );
        assert_eq!(entry["sessions"][0]["state"], "working");
    }

    #[test]
    fn the_phone_feed_only_marks_hibernated_sessions() {
        let mut seen = Seen::new();
        seen.connected(1_000, None);
        seen.listed(wire::parse_sessions(&json!({
            "type": "sessions",
            "sessions": [
                {"id": "asleep", "title": "Asleep", "state": "idle", "hibernated": true},
                {"id": "awake", "title": "Awake", "state": "idle"},
            ],
        })));

        let entry = seen.to_json(THIS, "studio", true);
        let sessions = entry["sessions"].as_array().unwrap();
        assert_eq!(sessions.len(), 2);
        assert_eq!(sessions[0]["id"], "asleep");
        assert_eq!(sessions[0]["state"], "idle");
        assert_eq!(sessions[0]["hibernated"], true);
        assert_eq!(sessions[1]["id"], "awake");
        assert_eq!(sessions[1]["state"], "idle");
        assert_eq!(sessions[1].get("hibernated"), None);
    }

    #[test]
    fn a_fingerprint_listed_twice_is_followed_once_as_first_listed() {
        let entry = |name: &str, fingerprint: &str| json!({"name": name, "host": "me@box", "port": 22, "fingerprint": fingerprint});
        let wanted = wanted(&[
            entry("box", "ssh://me@box"),
            entry("this", THIS_MACHINE),
            entry("again", "ssh://me@box"),
            entry("other", "ssh://me@other"),
        ]);
        let listed: Vec<(&str, &str)> = wanted
            .iter()
            .map(|(id, name, _)| (id.as_str(), name.as_str()))
            .collect();
        assert_eq!(
            listed,
            [("ssh://me@box", "box"), ("ssh://me@other", "other")]
        );
    }

    #[test]
    fn a_phone_that_falls_too_far_behind_a_session_is_let_go() {
        let forward = |count: usize| {
            let (sender, incoming) = async_channel::unbounded();
            for n in 0..count {
                sender
                    .send_blocking(json!({"type": "event", "session": "s", "record": {"n": n}}))
                    .unwrap();
            }
            drop(sender);
            let (records, received) = mpsc::sync_channel(VIEW_BACKLOG);
            let behind = AtomicBool::new(false);
            let viewer = Dispatched {
                serial: 1,
                pending: Pending::default(),
                shown: Shown::default(),
                session: "s".into(),
                connection: Weak::new(),
            };
            dispatch(&incoming, &viewer, records, &behind);
            let got: Vec<Value> = received.try_iter().collect();
            assert!(matches!(
                received.try_recv(),
                Err(mpsc::TryRecvError::Disconnected)
            ));
            (got.len(), behind.load(Ordering::SeqCst))
        };
        assert_eq!(forward(VIEW_BACKLOG), (VIEW_BACKLOG, false));
        assert_eq!(forward(VIEW_BACKLOG + 50), (VIEW_BACKLOG, true));
    }

    #[test]
    fn the_hub_reaches_servers_by_ssh_or_tailnet_and_skips_paired_machines() {
        let entry = |host: &str, port: u16, fingerprint: &str| json!({"name": "n", "host": host, "port": port, "fingerprint": fingerprint});
        assert_eq!(
            Target::of(&entry("me@box", 22, "ssh://me@box")),
            Some(Target::Ssh {
                destination: "me@box".into(),
                port: None
            })
        );
        assert_eq!(
            Target::of(&entry("me@box", 2222, "ssh://me@box:2222")),
            Some(Target::Ssh {
                destination: "me@box".into(),
                port: Some(2222)
            })
        );
        assert_eq!(
            Target::of(&entry(
                "box.tail1.ts.net",
                47471,
                "tailscale://box.tail1.ts.net:47471"
            )),
            Some(Target::Tailnet {
                host: "box.tail1.ts.net".into(),
                port: 47471
            })
        );
        assert_eq!(Target::of(&entry("10.0.0.2", 47470, "SHA256:abc")), None);
        assert_eq!(Target::of(&entry("", 0, THIS_MACHINE)), None);
    }
}
