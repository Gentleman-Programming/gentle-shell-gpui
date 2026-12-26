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
//! Previews: what a machine serves ([`Hub::previews`]) is asked of its
//! server over the machine's connection (`previews`), and a byte stream to
//! one of its ports ([`Hub::open_stream`], `tcp_open`) goes over one of a
//! few connections of their own to that server ([`Pools`]), never the
//! machine's shared one: up to [`wire::TCP_STREAMS_LIMIT`] streams on
//! each, a new one reached only when all are full, [`POOLS`] at most, one
//! with no stream closed after [`POOL_IDLE`]. Each stream holds to its
//! window both ways ([`wire::TCP_WINDOW`], `tcp_ack`): what its port sends
//! waits for its reader, a window at most, acknowledged as the reader
//! takes it, so a slow reader slows its own stream only, never cut and
//! never holding the others back; what it is sent waits until its server
//! acknowledged enough of what came before. Data beyond the window, or an
//! acknowledgement of more than was sent, ends the stream with an error
//! ([`wire::TCP_OVERRUN`], [`wire::TCP_OVERACK`]). A connection lost ends
//! its streams with an error. This machine's streams are its own
//! loopback. A server whose `hello` doesn't say `tcp` is too old for either
//! ([`TOO_OLD`]) and is asked nothing.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak, mpsc};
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

/// How long it has to keep a file: up to 15 MB must reach it first, over a
/// link that may be slow. As long as the phone has to send it here.
const FILE_DEADLINE: Duration = Duration::from_secs(120);

/// How long a machine has to say its theme: the phone's list waits for all.
const THEME_DEADLINE: Duration = Duration::from_secs(5);

/// How long this machine's own server has to say `hello`.
const HELLO_DEADLINE: Duration = Duration::from_secs(10);

/// How many records may wait for a phone viewing a session.
const VIEW_BACKLOG: usize = 256;

/// Why a machine has no previews: its server doesn't open its ports.
pub const TOO_OLD: &str = "its gentle-shell-server is too old for previews";

/// The most connections of their own for streams the hub keeps to one
/// machine ([`Pools`]).
const POOLS: usize = 4;

/// How long a connection for streams stays open with no stream.
const POOL_IDLE: Duration = Duration::from_secs(60);

/// How often a remote stream's writer waiting on its connection looks
/// again.
const WAIT_STEP: Duration = Duration::from_millis(20);

/// Why a remote stream's reader fails once its connection is gone.
const LOST: &str = "the connection to that machine was lost";

/// Why a stream to another machine failed when its server didn't answer
/// the `tcp_open` in time.
const UNANSWERED: &str = "that machine did not open the stream";

/// Why a stream to another machine failed when its server's answer to the
/// `tcp_open` wasn't as the relay says it.
const MALFORMED: &str = "that machine's answer was malformed";

/// Why a remote stream's reader fails once the hub lets its machine go.
const LET_GO: &str = "the hub no longer follows that machine";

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
    /// Whether the current connection has listed sessions, even an empty list.
    sessions_known: bool,
    /// Its sessions as it last listed them, those closed with undo left out.
    sessions: Vec<SessionInfo>,
}

impl Seen {
    fn new() -> Self {
        Self {
            status: Status::Connecting,
            last_seen: None,
            os: None,
            sessions_known: false,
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
        self.sessions_known = true;
        self.sessions = sessions.into_iter().filter(|s| !s.closed).collect();
    }

    /// Its connection is gone, or reaching it failed: what it said last
    /// stays, as last known.
    fn lost(&mut self, now: u64) {
        if self.status == Status::Connected {
            self.last_seen = Some(now);
        }
        self.status = Status::Unreachable;
        self.sessions_known = false;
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
            "sessionsKnown": self.sessions_known,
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// No such machine in the list, or one the hub doesn't reach.
    Unknown(String),
    /// The machine doesn't answer.
    Unreachable(String),
    /// The machine's server refused, and said why.
    Refused(String),
    /// The connection does not advertise the API it needs (private bots, themes).
    Unsupported(String),
}

impl Failure {
    fn reason(&self) -> &str {
        match self {
            Self::Unknown(why)
            | Self::Unreachable(why)
            | Self::Refused(why)
            | Self::Unsupported(why) => why,
        }
    }
}

struct Peer {
    relay: Connection,
    /// Its server opens its ports and lists its previews (`plain::runs_tcp`).
    tcp: bool,
    bot_definitions: bool,
    bot_assignments: bool,
    bot_assignment_replies: bool,
    bot_assignment_runs: bool,
    bot_activations: bool,
    bot_delete: bool,
    theme: bool,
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
    /// Its connections for streams.
    pools: Arc<Pools>,
}

impl Link {
    fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        self.wake.lock().unwrap().take();
        self.connection.lock().unwrap().take();
        self.pools.close(LET_GO);
    }

    /// Send `message`, which carries `id`, and wait for the message
    /// answering it.
    fn ask(&self, id: &str, message: &Value) -> Result<Value, Failure> {
        self.ask_within(id, message, ANSWER_DEADLINE)
    }

    /// The theme its machine's app wears; `None` without the app.
    fn theme(&self, id: &str) -> Result<Option<Value>, Failure> {
        let reply = self.ask_within(id, &wire::theme(id), THEME_DEADLINE)?;
        let mut theme = wire::parse_theme(&reply).ok_or_else(|| refusal(&reply))?;
        // A scene this server doesn't ship never runs: the colors stay.
        if let Some(Value::Object(theme)) = &mut theme
            && let Some(name) = theme.get("scene").and_then(|scene| scene["name"].as_str())
            && crate::scene::shipped(name).is_none()
        {
            theme.remove("scene");
        }
        Ok(theme)
    }

    /// [`Self::ask`], waiting at most `deadline` for the answer.
    fn ask_within(&self, id: &str, message: &Value, deadline: Duration) -> Result<Value, Failure> {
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
                if message["type"] == "previews" && !peer.tcp {
                    self.pending.lock().unwrap().remove(id);
                    return Err(Failure::Unsupported(TOO_OLD.into()));
                }
                if message["type"] == "theme" && !peer.theme {
                    self.pending.lock().unwrap().remove(id);
                    return Err(Failure::Unsupported(
                        "the machine's server is too old to say its theme".into(),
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
            answered.recv_timeout(deadline).ok()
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

    /// The server's state folder.
    pub fn state(&self) -> &Path {
        &self.paths.dir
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

    /// What `machine` (not this one) serves for previews, as its server
    /// lists them: `servers`, `devices` and `error`, waiting at most
    /// `deadline`. A server too old to say is asked nothing.
    pub fn previews(&self, machine: &str, deadline: Duration) -> Result<Value, Failure> {
        let link = self.link(machine)?;
        let id = self.next("previews");
        let reply = link.ask_within(&id, &wire::previews(&id), deadline)?;
        match wire::parse_previews_answer(&reply) {
            Some(Ok(entry)) => Ok(entry),
            Some(Err(why)) => Err(Failure::Refused(why)),
            None => Err(Failure::Refused(
                "the machine did not list its previews".into(),
            )),
        }
    }

    /// A byte stream to `port` on `machine`: this machine's own loopback,
    /// or another's through one of the connections of their own to that
    /// machine's server ([`Pools`], `tcp_open`), never the machine's shared
    /// one. Refusing this machine's own phone access and gateway ports is
    /// the caller's; another machine's server refuses its own
    /// ([`wire::TCP_OWN_PORT`]).
    pub fn open_stream(&self, machine: &str, port: u16) -> Result<Upstream, Failure> {
        if port == 0 {
            return Err(Failure::Refused(
                "port must be a number from 1 to 65535".into(),
            ));
        }
        if machine == THIS {
            return local_stream(port);
        }
        self.opens_ports(machine)?;
        let link = self.link(machine)?;
        link.pools.open(port, || self.reach(&link.target))
    }

    /// Whether [`Self::open_stream`] may be asked for `machine`: this one,
    /// or one the hub follows whose server, as last connected, opens its
    /// ports (one not connected yet may). One too old is not reached again
    /// for nothing.
    pub fn opens_ports(&self, machine: &str) -> Result<(), Failure> {
        if machine == THIS {
            return Ok(());
        }
        let link = self.link(machine)?;
        if link
            .connection
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|peer| !peer.tcp)
        {
            return Err(Failure::Unsupported(TOO_OLD.into()));
        }
        Ok(())
    }

    /// The theme `machine`'s app wears now; `None` without the app.
    pub fn theme(&self, machine: &str) -> Result<Option<Value>, Failure> {
        self.link(machine)?.theme(&self.next("theme"))
    }

    /// The theme of each connected machine but this one that has the app,
    /// as `{id,name,theme}`: all asked at once, and one that fails, is too
    /// old to say or has no app is left out.
    pub fn themes(&self) -> Vec<Value> {
        let links: Vec<Arc<Link>> = self
            .links
            .lock()
            .unwrap()
            .iter()
            .filter(|link| link.target != Target::This && !link.itself.load(Ordering::SeqCst))
            .cloned()
            .collect();
        std::thread::scope(|scope| {
            let asked: Vec<_> = links
                .iter()
                .filter_map(|link| {
                    std::thread::Builder::new()
                        .name("hub-theme".into())
                        .spawn_scoped(scope, move || {
                            let theme = link.theme(&self.next("theme")).ok()??;
                            let name = link.name.lock().unwrap().clone();
                            Some(json!({"id": link.id, "name": name, "theme": theme}))
                        })
                        .ok()
                })
                .collect();
            asked
                .into_iter()
                .filter_map(|asked| asked.join().ok()?)
                .collect()
        })
    }

    /// Attach to `session` on `machine` as one more client: its snapshot,
    /// then its records, until the returned viewer is dropped.
    pub fn view(&self, machine: &str, session: &str) -> Result<Watching, Failure> {
        let link = self.link(machine)?;
        let name = link.name.lock().unwrap().clone();
        let (connection, hello) = self
            .reach(&link.target)
            .map_err(|error| Failure::Unreachable(format!("{error:#}")))?;
        let pending = Pending::default();
        let (records, received) = mpsc::sync_channel(VIEW_BACKLOG);
        let behind = Arc::new(AtomicBool::new(false));
        {
            let incoming = connection.incoming();
            let (pending, session) = (pending.clone(), session.to_string());
            let behind = behind.clone();
            std::thread::Builder::new()
                .name("web-viewer".into())
                .spawn(move || dispatch(&incoming, &pending, &session, records, &behind))
                .map_err(|error| Failure::Unreachable(error.to_string()))?;
        }
        connection
            .send(&wire::attach(session))
            .map_err(|error| Failure::Unreachable(format!("{error:#}")))?;
        let snapshot = match received.recv_timeout(ANSWER_DEADLINE) {
            Ok(message) if message["type"] == "snapshot" => message,
            Ok(message) => return Err(refusal(&message)),
            Err(_) => {
                return Err(Failure::Unreachable(format!(
                    "{name} did not send the session"
                )));
            }
        };
        let viewer = Arc::new(Viewer {
            machine: machine.to_string(),
            session: session.to_string(),
            connection,
            restarts_if_idle: wire::supports_restart_if_idle(&hello),
            pending,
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
            None => Ok(self.view(machine, session)?.viewer),
        }
    }

    /// Send `command` to `session`'s agent on `machine`: its response, or
    /// the relay's refusal as a failed response.
    pub fn command(&self, machine: &str, session: &str, command: Value) -> Result<Value, Failure> {
        let kind = command["type"].clone();
        let viewer = self.viewer(machine, session)?;
        let id = format!("web-{}", viewer.counter.fetch_add(1, Ordering::Relaxed) + 1);
        let deadline = if kind == "save_file" {
            FILE_DEADLINE
        } else {
            ANSWER_DEADLINE
        };
        let reply = viewer.ask_within(&id, &wire::request(session, &id, command), deadline)?;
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
    /// widget record that answers it reaches only this attachment. A switch of
    /// conversation is refused while the session is busy ([`Self::idle`]).
    pub fn desktop(
        &self,
        machine: &str,
        session: &str,
        method: &str,
        params: Value,
    ) -> Result<Value, Failure> {
        if method == "switch_session" {
            self.idle(machine, session)?;
        }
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
        let watching = self.view(machine, session).ok()?;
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

    /// `session` as `machine` last listed it, when it neither works nor waits
    /// for an answer: what would take its agent's conversation away is refused
    /// otherwise.
    fn idle(&self, machine: &str, session: &str) -> Result<SessionInfo, Failure> {
        let link = self.link(machine)?;
        let seen = link.seen.lock().unwrap();
        let listed = seen
            .sessions
            .iter()
            .find(|listed| listed.id == session)
            .ok_or_else(|| Failure::Refused("there is no such session".into()))?;
        match listed.activity {
            Some(Activity::Working | Activity::Waiting) => Err(busy()),
            _ => Ok(listed.clone()),
        }
    }

    /// Start idle `session`'s agent on `machine` again, in its folder and with
    /// the conversation it has now; its server keeps how it was launched,
    /// which the phone never says. That server decides: it refuses when the
    /// session works or waits by then, or no longer has that folder and
    /// conversation. One too old to know the condition is never asked. Its
    /// viewers are told `detached` once the new agent runs or failed to start.
    pub fn restart(&self, machine: &str, session: &str) -> Result<(), Failure> {
        let listed = self.idle(machine, session)?;
        // An attachment of its own: its snapshot names the conversation, and
        // its `detached` says when the new agent could not start.
        let watching = self.view(machine, session)?;
        if !watching.viewer.restarts_if_idle {
            return Err(Failure::Unsupported(
                "that machine's server is too old to restart a session only while it is idle; update it"
                    .into(),
            ));
        }
        let state = &watching.snapshot["state"];
        // Without them it would start another conversation, or elsewhere.
        let (Some(cwd), Some(file)) = (listed.cwd.as_deref(), state["sessionFile"].as_str()) else {
            return Err(Failure::Refused(
                "its machine did not say its folder and conversation, so it was not restarted"
                    .into(),
            ));
        };
        // A refusal carries the restart's id; a success has no answer of its
        // own, and a `detached` can be another client's close or restart. The
        // server takes a client's messages in order, so once it answers the
        // `browse` sent next, a restart it did not refuse is done.
        let viewer = &watching.viewer;
        let id = self.next("restart");
        let mut message = wire::restart_if_idle(session, cwd, file);
        message["id"] = json!(id);
        let (answer, refused) = mpsc::channel();
        viewer.pending.lock().unwrap().insert(id, answer);
        viewer
            .connection
            .send(&message)
            .map_err(|_| Failure::Unreachable("the machine did not answer".into()))?;
        let after = self.next("browse");
        let answered = viewer.ask(&after, &wire::browse(&after, ""));
        if let Ok(error) = refused.try_recv() {
            return Err(refusal(&error));
        }
        let failed = watching
            .records
            .try_iter()
            .find_map(|message| message["error"].as_str().map(str::to_string));
        if let Some(why) = failed {
            return Err(Failure::Refused(why));
        }
        // It may have restarted all the same, or failed to in a record missed.
        if answered.is_err() || watching.fell_behind() {
            return Err(Failure::Unreachable(
                "the machine did not confirm the restart; check the session before trying again"
                    .into(),
            ));
        }
        Ok(())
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
            pools: Pools::new(POOL_IDLE),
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

/// `message` without the agent's stderr lines: a `detached` or attach-refusal
/// `error` may carry them for a client that runs programs, and the hub's
/// records never do.
fn without_stop_stderr(mut message: Value) -> Value {
    if matches!(message["type"].as_str(), Some("detached" | "error"))
        && let Some(fields) = message.as_object_mut()
    {
        fields.remove("stderr");
    }
    message
}

fn busy() -> Failure {
    Failure::Refused(
        "that session is working or waiting for an answer; try again once it finishes".into(),
    )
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
                    tcp: plain::runs_tcp(&hello),
                    bot_definitions: wire::supports_bot_definitions(&hello),
                    bot_assignments: wire::supports_bot_assignments(&hello),
                    bot_assignment_replies: hello["botAssignmentReplies"] == true,
                    bot_assignment_runs: wire::supports_bot_assignment_runs(&hello),
                    bot_activations: hello["botActivations"] == true,
                    bot_delete: wire::supports_bot_delete(&hello),
                    theme: wire::supports_theme(&hello),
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

/// A byte stream to a port of a machine ([`Hub::open_stream`]): `reader`
/// reads what the port sends (0 once it closed; an error once the stream
/// failed, as another machine's server says, [`wire::tcp_closed_cleanly`]),
/// `writer` sends it bytes. Dropping all three closes it.
pub struct Upstream {
    pub reader: Box<dyn Read + Send>,
    pub writer: Box<dyn Write + Send>,
    /// Close it now, from any thread: a read waiting returns 0, a write
    /// fails.
    pub cut: Arc<dyn Fn() + Send + Sync>,
    /// Whether its port is its machine's device hub's, as that machine said
    /// when it opened; none when it can't tell.
    pub device_hub: Option<bool>,
}

/// A stream to this machine's `port`.
fn local_stream(port: u16) -> Result<Upstream, Failure> {
    let socket = crate::tcp::connect_loopback(port).ok_or_else(|| {
        Failure::Refused(format!("nothing answers on port {port} of this machine"))
    })?;
    let cloned = || {
        socket
            .try_clone()
            .map_err(|error| Failure::Unreachable(format!("could not use the stream: {error}")))
    };
    let (reader, cutter) = (cloned()?, cloned()?);
    Ok(Upstream {
        reader: Box::new(reader),
        writer: Box::new(socket),
        cut: Arc::new(move || {
            let _ = cutter.shutdown(std::net::Shutdown::Both);
        }),
        device_hub: crate::previews::hub_port()
            .ok()
            .map(|hub| hub == Some(port)),
    })
}

/// A machine's connections of their own for streams ([`Hub::open_stream`]):
/// at most [`POOLS`], each carrying up to [`wire::TCP_STREAMS_LIMIT`]
/// streams; a new one is reached only when all are full.
struct Pools {
    /// None once closed: no stream opens after.
    open: Mutex<Option<Vec<Arc<Pool>>>>,
    /// How long one with no stream stays open ([`POOL_IDLE`]).
    idle: Duration,
    /// How long a `tcp_open` may go unanswered ([`ANSWER_DEADLINE`]).
    answer: Duration,
}

impl Pools {
    fn new(idle: Duration) -> Arc<Self> {
        Self::answering_within(idle, ANSWER_DEADLINE)
    }

    /// [`Self::new`], a `tcp_open` unanswered for `answer` failing.
    fn answering_within(idle: Duration, answer: Duration) -> Arc<Self> {
        Arc::new(Self {
            open: Mutex::new(Some(Vec::new())),
            idle,
            answer,
        })
    }

    /// A stream to `port` on a connection with room for it, reached with
    /// `reach` when none has (tried twice before the streams waiting for
    /// it fail).
    fn open(
        self: &Arc<Self>,
        port: u16,
        reach: impl Fn() -> Result<(Connection, Value)>,
    ) -> Result<Upstream, Failure> {
        let (pool, new) = {
            let mut open = self.open.lock().unwrap();
            let open = open
                .as_mut()
                .ok_or_else(|| Failure::Unreachable(LET_GO.into()))?;
            match open.iter().find(|pool| pool.reserve()) {
                Some(pool) => (pool.clone(), false),
                None if open.len() < POOLS => {
                    let pool = Pool::reserved(Arc::downgrade(self));
                    open.push(pool.clone());
                    (pool, true)
                }
                None => {
                    return Err(Failure::Unreachable(format!(
                        "at most {} streams to that machine may be open at once",
                        POOLS * wire::TCP_STREAMS_LIMIT
                    )));
                }
            }
        };
        if new {
            let reached = reach().or_else(|error| {
                eprintln!("hub: could not reach that machine for streams, trying again: {error:#}");
                reach()
            });
            pool.connect(reached, self.idle);
        }
        pool.open(port, self.answer)
    }

    /// Let go of `pool`, closed.
    fn forget(&self, pool: &Pool) {
        if let Some(open) = self.open.lock().unwrap().as_mut() {
            open.retain(|open| !std::ptr::eq(Arc::as_ptr(open), pool));
        }
    }

    /// Close every connection, ending their streams with `why`; none opens
    /// after.
    fn close(&self, why: &str) {
        let open = self.open.lock().unwrap().take();
        for pool in open.into_iter().flatten() {
            pool.shut(Failure::Unreachable(why.into()), None);
        }
    }

    #[cfg(all(test, unix))]
    fn len(&self) -> usize {
        self.open.lock().unwrap().as_ref().map_or(0, Vec::len)
    }
}

/// Where a [`Pool`]'s connection stands.
enum Phase {
    Connecting,
    Ready,
    /// Closed, or never reached: why, for whoever still asks.
    Closed(Failure),
}

/// One connection of a machine's [`Pools`] and its streams.
struct Pool {
    connection: OnceLock<Connection>,
    state: Mutex<PoolState>,
    /// Told when its phase, or how many streams it has, changed.
    changed: Condvar,
    home: Weak<Pools>,
    counter: AtomicU64,
}

/// Who waits for a `tcp_open`: the stream's id and data and whether its port
/// is that machine's device hub's, or why not.
type Opening = mpsc::Sender<Result<(String, Arc<Inbox>, Option<bool>), Failure>>;

struct PoolState {
    phase: Phase,
    /// Streams asked for and not open yet, counted with `streams` against
    /// [`wire::TCP_STREAMS_LIMIT`].
    opening: usize,
    /// Each open stream's data, by its server's id for it.
    streams: HashMap<String, Arc<Inbox>>,
    /// Who waits for which `tcp_open`, by its id.
    waiting: HashMap<String, Opening>,
    /// Since when it has had no stream.
    idle_since: Instant,
    /// Whether its server left a `tcp_open` unanswered: it takes no new
    /// stream, and closes once those it has end.
    broken: bool,
}

impl PoolState {
    fn idle(&self) -> bool {
        self.opening == 0 && self.streams.is_empty()
    }
}

impl Pool {
    /// A pool not connected yet, with room kept for one stream.
    fn reserved(home: Weak<Pools>) -> Arc<Self> {
        Arc::new(Self {
            connection: OnceLock::new(),
            state: Mutex::new(PoolState {
                phase: Phase::Connecting,
                opening: 1,
                streams: HashMap::new(),
                waiting: HashMap::new(),
                idle_since: Instant::now(),
                broken: false,
            }),
            changed: Condvar::new(),
            home,
            counter: AtomicU64::new(0),
        })
    }

    /// Keep room for one more stream: whether it has it.
    fn reserve(&self) -> bool {
        let mut state = self.state.lock().unwrap();
        let room = !matches!(state.phase, Phase::Closed(_))
            && !state.broken
            && state.opening + state.streams.len() < wire::TCP_STREAMS_LIMIT;
        if room {
            state.opening += 1;
        }
        room
    }

    /// Take `reached`, the connection to its machine's server past `hello`,
    /// read it on a thread of its own and close it once idle for `idle`.
    fn connect(self: &Arc<Self>, reached: Result<(Connection, Value)>, idle: Duration) {
        let connection = match reached {
            Ok((connection, hello)) if plain::runs_tcp(&hello) => connection,
            Ok(_) => {
                self.shut(Failure::Unsupported(TOO_OLD.into()), None);
                return;
            }
            Err(error) => {
                self.shut(Failure::Unreachable(format!("{error:#}")), None);
                return;
            }
        };
        let incoming = connection.incoming();
        let _ = self.connection.set(connection);
        if matches!(self.state.lock().unwrap().phase, Phase::Closed(_)) {
            // Closed while it was being reached (its machine let go): closed
            // here, as closing it found no connection yet to close.
            if let Some(connection) = self.connection.get() {
                connection.finish();
            }
            return;
        }
        let reading = {
            let pool = self.clone();
            std::thread::Builder::new()
                .name("hub-streams".into())
                .spawn(move || {
                    while let Ok(message) = incoming.recv_blocking() {
                        pool.heard(&message);
                    }
                    pool.shut(Failure::Unreachable(LOST.into()), None);
                })
        };
        let watching = reading.and_then(|_| {
            let pool = self.clone();
            std::thread::Builder::new()
                .name("hub-streams-idle".into())
                .spawn(move || pool.watch(idle))
        });
        if let Err(error) = watching {
            self.shut(Failure::Unreachable(error.to_string()), None);
            return;
        }
        let mut state = self.state.lock().unwrap();
        if matches!(state.phase, Phase::Connecting) {
            state.phase = Phase::Ready;
        }
        drop(state);
        self.changed.notify_all();
    }

    /// Close it once it has had no stream for `idle`, or at once once it has
    /// none and is broken.
    fn watch(&self, idle: Duration) {
        let mut state = self.state.lock().unwrap();
        loop {
            if matches!(state.phase, Phase::Closed(_)) {
                return;
            }
            if state.broken && state.idle() {
                drop(state);
                if self.shut(
                    Failure::Unreachable(UNANSWERED.into()),
                    Some(Duration::ZERO),
                ) {
                    return;
                }
                state = self.state.lock().unwrap();
                continue;
            }
            if !state.idle() {
                state = self.changed.wait(state).unwrap();
                continue;
            }
            let left = (state.idle_since + idle).saturating_duration_since(Instant::now());
            if left.is_zero() {
                drop(state);
                // Unless a stream came in the meantime.
                if self.shut(Failure::Unreachable(LOST.into()), Some(idle)) {
                    return;
                }
                state = self.state.lock().unwrap();
                continue;
            }
            state = self.changed.wait_timeout(state, left).unwrap().0;
        }
    }

    /// Close it, its streams ending and whoever waits failing with
    /// `failure`; with `idle`, only if it has had no stream that long.
    /// Whether it is closed.
    fn shut(&self, failure: Failure, idle: Option<Duration>) -> bool {
        let (streams, waiting) = {
            let mut state = self.state.lock().unwrap();
            if matches!(state.phase, Phase::Closed(_)) {
                return true;
            }
            if let Some(idle) = idle
                && !(state.idle() && state.idle_since.elapsed() >= idle)
            {
                return false;
            }
            state.phase = Phase::Closed(failure.clone());
            (
                std::mem::take(&mut state.streams),
                std::mem::take(&mut state.waiting),
            )
        };
        self.changed.notify_all();
        for inbox in streams.into_values() {
            inbox.end(End::Failed(failure.reason().to_string()));
        }
        for (_, waiter) in waiting {
            let _ = waiter.send(Err(failure.clone()));
        }
        if let Some(connection) = self.connection.get() {
            connection.finish();
        }
        if let Some(home) = self.home.upgrade() {
            home.forget(self);
        }
        true
    }

    /// Note a stream fewer: from now on it may be idle.
    fn settle(&self, state: &mut PoolState) {
        if state.idle() {
            state.idle_since = Instant::now();
        }
        self.changed.notify_all();
    }

    /// Send `message` on its connection, if it has one.
    fn send(&self, message: &Value) -> bool {
        self.connection
            .get()
            .is_some_and(|connection| connection.send(message).is_ok())
    }

    /// Open a stream to `port`, with the room kept for it ([`Self::reserve`]),
    /// its server answering within `deadline`.
    fn open(self: &Arc<Self>, port: u16, deadline: Duration) -> Result<Upstream, Failure> {
        let mut state = self.state.lock().unwrap();
        while matches!(state.phase, Phase::Connecting) {
            state = self.changed.wait(state).unwrap();
        }
        if let Phase::Closed(failure) = &state.phase {
            return Err(failure.clone());
        }
        let id = format!("open-{}", self.counter.fetch_add(1, Ordering::Relaxed) + 1);
        let (answer, answered) = mpsc::channel();
        state.waiting.insert(id.clone(), answer);
        drop(state);
        // Failing, the connection is gone: its reader says so.
        self.send(&wire::tcp_open(&id, port));
        let reply = match answered.recv_timeout(deadline) {
            Ok(reply) => reply,
            Err(_) => {
                let mut state = self.state.lock().unwrap();
                if state.waiting.remove(&id).is_some() {
                    state.opening -= 1;
                    // A server that doesn't answer may not be there: no new
                    // stream goes on this connection.
                    state.broken = true;
                    self.settle(&mut state);
                    return Err(Failure::Unreachable(UNANSWERED.into()));
                }
                drop(state);
                // Answered in the meantime.
                answered
                    .recv()
                    .unwrap_or_else(|_| Err(Failure::Unreachable(LOST.into())))
            }
        };
        let (stream, inbox, device_hub) = reply?;
        let remote = Arc::new(Remote {
            pool: self.clone(),
            stream,
            inbox,
            sending: Mutex::new(()),
        });
        let cut = {
            let remote = remote.clone();
            Arc::new(move || remote.close()) as Arc<dyn Fn() + Send + Sync>
        };
        Ok(Upstream {
            reader: Box::new(RemoteReader {
                remote: remote.clone(),
                piece: Vec::new(),
                at: 0,
            }),
            writer: Box::new(RemoteWriter { remote }),
            cut,
            device_hub,
        })
    }

    /// Take `message` from its machine's server, without ever waiting on a
    /// stream's reader.
    fn heard(&self, message: &Value) {
        match wire::parse_tcp_reply(message) {
            Some(wire::TcpReply::Opened {
                id,
                stream,
                device_hub,
            }) => {
                let mut state = self.state.lock().unwrap();
                match state.waiting.remove(&id) {
                    Some(waiter) => {
                        let inbox = Arc::new(Inbox::default());
                        state.opening -= 1;
                        // Named as one still open: that one gets no more.
                        if let Some(old) = state.streams.insert(stream.clone(), inbox.clone()) {
                            old.end(End::Failed(MALFORMED.into()));
                        }
                        let _ = waiter.send(Ok((stream, inbox, device_hub)));
                    }
                    // Nobody asked for it, or no longer.
                    None => {
                        self.send(&wire::tcp_close(&stream));
                    }
                }
            }
            Some(wire::TcpReply::Data { stream, data }) => {
                let inbox = self.state.lock().unwrap().streams.get(&stream).cloned();
                if let Some(inbox) = inbox
                    && !inbox.push(data)
                {
                    self.forget(&stream, &inbox);
                    inbox.end(End::Failed(wire::TCP_OVERRUN.into()));
                }
            }
            Some(wire::TcpReply::Acked { stream, bytes }) => {
                let inbox = self.state.lock().unwrap().streams.get(&stream).cloned();
                if let Some(inbox) = inbox
                    && !inbox.acked(bytes)
                {
                    self.forget(&stream, &inbox);
                    inbox.end(End::Failed(wire::TCP_OVERACK.into()));
                }
            }
            Some(wire::TcpReply::Closed { stream, reason }) => {
                let mut state = self.state.lock().unwrap();
                if let Some(inbox) = state.streams.remove(&stream) {
                    self.settle(&mut state);
                    drop(state);
                    // A failure reads as one, never as the port's end.
                    inbox.end(if wire::tcp_closed_cleanly(&reason) {
                        End::Closed
                    } else {
                        End::Failed(reason)
                    });
                }
            }
            // Not as the relay says it (whether that port is the device hub
            // left out, say): refused now, and its stream closed there.
            None if message["type"] == "tcp_opened" => {
                let mut state = self.state.lock().unwrap();
                if let Some(stream) = message["stream"].as_str() {
                    self.send(&wire::tcp_close(stream));
                }
                if let Some(waiter) = message["id"]
                    .as_str()
                    .and_then(|id| state.waiting.remove(id))
                {
                    state.opening -= 1;
                    self.settle(&mut state);
                    let _ = waiter.send(Err(Failure::Refused(MALFORMED.into())));
                }
            }
            None if message["type"] == "error" => {
                let mut state = self.state.lock().unwrap();
                if let Some(waiter) = message["id"]
                    .as_str()
                    .and_then(|id| state.waiting.remove(id))
                {
                    state.opening -= 1;
                    self.settle(&mut state);
                    let _ = waiter.send(Err(refusal(message)));
                } else if let Some(inbox) = message["stream"]
                    .as_str()
                    .and_then(|stream| state.streams.remove(stream))
                {
                    self.settle(&mut state);
                    drop(state);
                    inbox.end(End::Failed(refusal(message).reason().to_string()));
                }
            }
            None => {}
        }
    }

    /// Let go of `stream`, whose data is `inbox`, while it is one of its
    /// own: its server is told to close it.
    fn forget(&self, stream: &str, inbox: &Arc<Inbox>) {
        let mut state = self.state.lock().unwrap();
        let own = state.streams.get(stream);
        if own.is_some_and(|own| Arc::ptr_eq(own, inbox)) {
            state.streams.remove(stream);
            if matches!(state.phase, Phase::Ready) {
                self.send(&wire::tcp_close(stream));
            }
            self.settle(&mut state);
        }
    }
}

/// How a stream's data ended.
#[derive(Debug, Clone, PartialEq, Eq)]
enum End {
    /// Its server closed it: what came before it is read, then 0.
    Closed,
    /// Cut here: 0 at once.
    Cut,
    /// Failed: what came before it is read, then this error.
    Failed(String),
}

/// A remote stream's data, waiting for its reader (its window at most),
/// and its window both ways.
#[derive(Default)]
struct Inbox {
    state: Mutex<InboxState>,
    /// Told when a piece came, its server acknowledged some of what it was
    /// sent, or it ended.
    ready: Condvar,
}

#[derive(Default)]
struct InboxState {
    pieces: std::collections::VecDeque<Vec<u8>>,
    buffered: usize,
    /// Bytes the reader took and its server wasn't told of yet.
    taken: usize,
    /// Bytes sent its port its server hasn't acknowledged.
    sent: usize,
    end: Option<End>,
}

impl Inbox {
    /// Add `piece` for the reader: false, adding nothing, when its server
    /// sent it beyond the window. Once ended, dropped.
    fn push(&self, piece: Vec<u8>) -> bool {
        let mut state = self.state.lock().unwrap();
        if state.end.is_some() {
            return true;
        }
        if state.buffered + state.taken + piece.len() > wire::TCP_WINDOW {
            return false;
        }
        state.buffered += piece.len();
        state.pieces.push_back(piece);
        self.ready.notify_all();
        true
    }

    /// Its server acknowledged `bytes` more of what it was sent: whether
    /// it was sent that much.
    fn acked(&self, bytes: usize) -> bool {
        let mut state = self.state.lock().unwrap();
        if bytes > state.sent {
            return false;
        }
        state.sent -= bytes;
        self.ready.notify_all();
        true
    }

    /// Wait for room in the window to send its port some of `wanted`
    /// bytes, on `connection` (and for it to catch up, [`crate::tcp::BACKLOG`]
    /// unsent at most): how many it may send now, counted as sent; none once
    /// it ended or the connection closed.
    fn room(&self, wanted: usize, connection: &Connection) -> Option<usize> {
        let mut state = self.state.lock().unwrap();
        loop {
            if state.end.is_some() || connection.incoming().is_closed() {
                return None;
            }
            if state.sent < wire::TCP_WINDOW && connection.unsent() <= crate::tcp::BACKLOG {
                let size = wanted
                    .min(wire::TCP_CHUNK)
                    .min(wire::TCP_WINDOW - state.sent);
                state.sent += size;
                return Some(size);
            }
            state = self.ready.wait_timeout(state, WAIT_STEP).unwrap().0;
        }
    }

    /// End it, unless it ended already; a cut always, dropping what waits.
    fn end(&self, end: End) {
        let mut state = self.state.lock().unwrap();
        if end == End::Cut {
            state.pieces.clear();
            state.buffered = 0;
            state.end = Some(End::Cut);
        } else if state.end.is_none() {
            state.end = Some(end);
        }
        self.ready.notify_all();
    }

    fn ended(&self) -> bool {
        self.state.lock().unwrap().end.is_some()
    }

    /// The next piece, waiting for it, and how many bytes taken to
    /// acknowledge now (0 until [`wire::TCP_ACK_STEP`]); none at its end.
    fn next(&self) -> std::io::Result<Option<(Vec<u8>, usize)>> {
        let mut state = self.state.lock().unwrap();
        loop {
            if let Some(piece) = state.pieces.pop_front() {
                state.buffered -= piece.len();
                state.taken += piece.len();
                let ack = if state.taken >= wire::TCP_ACK_STEP {
                    std::mem::take(&mut state.taken)
                } else {
                    0
                };
                return Ok(Some((piece, ack)));
            }
            match &state.end {
                None => state = self.ready.wait(state).unwrap(),
                Some(End::Closed | End::Cut) => return Ok(None),
                Some(End::Failed(why)) => return Err(std::io::Error::other(why.clone())),
            }
        }
    }
}

/// A stream on one of a machine's [`Pools`].
struct Remote {
    pool: Arc<Pool>,
    stream: String,
    inbox: Arc<Inbox>,
    /// Held to send its data, so none follows its `tcp_close`.
    sending: Mutex<()>,
}

impl Remote {
    /// Close it: reads end, writes fail, and its server is told, once.
    fn close(&self) {
        let _turn = self.sending.lock().unwrap();
        self.inbox.end(End::Cut);
        self.pool.forget(&self.stream, &self.inbox);
    }

    /// Tell its server the reader took `bytes` more, while it is open.
    fn ack(&self, bytes: usize) {
        let _turn = self.sending.lock().unwrap();
        if !self.inbox.ended() {
            self.pool.send(&wire::tcp_ack(&self.stream, bytes));
        }
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        self.close();
    }
}

/// What a remote stream's port sent, as its server relayed it.
struct RemoteReader {
    remote: Arc<Remote>,
    /// The piece being read, from `at`.
    piece: Vec<u8>,
    at: usize,
}

impl Read for RemoteReader {
    fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
        if into.is_empty() {
            return Ok(0);
        }
        while self.at >= self.piece.len() {
            match self.remote.inbox.next()? {
                Some((piece, ack)) => {
                    (self.piece, self.at) = (piece, 0);
                    if ack > 0 {
                        self.remote.ack(ack);
                    }
                }
                None => return Ok(0),
            }
        }
        let size = into.len().min(self.piece.len() - self.at);
        into[..size].copy_from_slice(&self.piece[self.at..self.at + size]);
        self.at += size;
        Ok(size)
    }
}

/// What a remote stream's port is sent: pieces of at most
/// [`wire::TCP_CHUNK`], each once the stream's window has room for it
/// (waiting as long as it takes, until the stream is cut or ends).
struct RemoteWriter {
    remote: Arc<Remote>,
}

impl Write for RemoteWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let closed = || std::io::Error::from(std::io::ErrorKind::BrokenPipe);
        if bytes.is_empty() {
            return Ok(0);
        }
        let remote = &self.remote;
        let connection = remote.pool.connection.get().ok_or_else(closed)?;
        let size = remote
            .inbox
            .room(bytes.len(), connection)
            .ok_or_else(closed)?;
        let _turn = remote.sending.lock().unwrap();
        if remote.inbox.ended() {
            return Err(closed());
        }
        connection
            .send(&wire::tcp_data(&remote.stream, &bytes[..size]))
            .map_err(|_| closed())?;
        Ok(size)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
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

/// One attachment of the phone to one session; dropping it detaches.
pub struct Viewer {
    machine: String,
    session: String,
    connection: Connection,
    /// Its server honors `restart` with `ifIdle`.
    restarts_if_idle: bool,
    pending: Pending,
    counter: AtomicU64,
}

impl Viewer {
    /// Send `message`, answered by a message with `id`, and wait for it.
    fn ask(&self, id: &str, message: &Value) -> Result<Value, Failure> {
        self.ask_within(id, message, ANSWER_DEADLINE)
    }

    /// Like [`Self::ask`], waiting at most `deadline`.
    fn ask_within(&self, id: &str, message: &Value, deadline: Duration) -> Result<Value, Failure> {
        let (answer, answered) = mpsc::channel();
        self.pending.lock().unwrap().insert(id.to_string(), answer);
        let reply = match self.connection.send(message) {
            Ok(()) => answered.recv_timeout(deadline).ok(),
            Err(_) => None,
        };
        self.pending.lock().unwrap().remove(id);
        reply.ok_or_else(|| Failure::Unreachable("the machine did not answer".into()))
    }
}

/// Pass what a viewer's server sends: answers to whoever waits for them,
/// and `session`'s own messages to `records`, until the connection ends.
/// With `records` full, it lets them go and says the phone is `behind`.
fn dispatch(
    incoming: &async_channel::Receiver<Value>,
    pending: &Pending,
    session: &str,
    records: mpsc::SyncSender<Value>,
    behind: &AtomicBool,
) {
    let mut records = Some(records);
    while let Ok(message) = incoming.recv_blocking() {
        let waiter = message["id"]
            .as_str()
            .and_then(|id| pending.lock().unwrap().remove(id));
        let kind = message["type"].as_str().unwrap_or_default();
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
        let record = matches!(kind, "snapshot" | "event" | "resolved" | "detached")
            // Its attach refused: no `id`, its session.
            || kind == "error" && message.get("id").is_none();
        // Nobody reads them for a command's own attachment: dropped.
        if ours
            && record
            && let Some(sink) = &records
            && let Err(error) = sink.try_send(without_stop_stderr(message))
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
            // Keep the server's inherited working directory, not the GUI's neutral one.
            #[cfg(windows)]
            command.current_dir(std::env::current_dir().ok()?);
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
impl Hub {
    /// A hub that follows no machine, not even this one.
    pub(crate) fn following_none() -> Arc<Self> {
        Arc::new(Self {
            paths: Paths::in_dir(&std::env::temp_dir().join("gss-hub-idle")),
            instance: "test".into(),
            name: OnceLock::new(),
            links: Mutex::default(),
            watchers: Mutex::default(),
            viewers: Mutex::default(),
            counter: AtomicU64::new(0),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn a_phone_distinguishes_an_empty_session_listing_from_no_listing() {
        let mut seen = Seen::new();
        let entry = |seen: &Seen| seen.to_json("this", "box", true);
        assert_eq!(entry(&seen)["sessionsKnown"], false);
        seen.connected(1_000, None);
        assert_eq!(entry(&seen)["sessionsKnown"], false);
        assert_eq!(entry(&seen)["sessions"], json!([]));

        seen.listed(vec![]);
        assert_eq!(entry(&seen)["sessionsKnown"], true);
        assert_eq!(entry(&seen)["sessions"], json!([]));
        seen.connected(1_500, Some("linux".into()));
        assert_eq!(entry(&seen)["sessionsKnown"], true);

        seen.lost(2_000);
        assert_eq!(entry(&seen)["status"], "unreachable");
        assert_eq!(entry(&seen)["sessionsKnown"], false);
        seen.connected(3_000, None);
        assert_eq!(entry(&seen)["status"], "connected");
        assert_eq!(entry(&seen)["sessionsKnown"], false);
        assert_eq!(entry(&seen)["sessions"], json!([]));
        seen.listed(vec![]);
        assert_eq!(entry(&seen)["sessionsKnown"], true);
        assert_eq!(entry(&seen)["sessions"], json!([]));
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
            dispatch(&incoming, &Pending::default(), "s", records, &behind);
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

    fn dispatched_records(messages: Vec<Value>) -> Vec<Value> {
        let (sender, incoming) = async_channel::unbounded();
        for message in messages {
            sender.send_blocking(message).unwrap();
        }
        drop(sender);
        let (records, received) = mpsc::sync_channel(VIEW_BACKLOG);
        let behind = AtomicBool::new(false);
        dispatch(&incoming, &Pending::default(), "s", records, &behind);
        received.try_iter().collect()
    }

    #[test]
    fn a_detached_reaches_the_phone_records_without_the_agents_stderr() {
        let message = json!({
            "type": "detached",
            "session": "s",
            "reason": "the session's agent stopped",
            "exitCode": 7,
            "stderr": ["line one", "token=secret"],
        });
        let got = dispatched_records(vec![message]);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0]["reason"], "the session's agent stopped");
        assert_eq!(got[0]["exitCode"], 7);
        assert!(got[0].get("stderr").is_none(), "{}", got[0]);
    }

    #[test]
    fn an_attach_refusal_reaches_the_phone_records_without_the_agents_stderr() {
        let message = json!({
            "type": "error",
            "session": "s",
            "message": "the session's agent stopped",
            "exitCode": 7,
            "stderr": ["line one", "token=secret"],
        });
        let got = dispatched_records(vec![message]);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0]["message"], "the session's agent stopped");
        assert_eq!(got[0]["exitCode"], 7);
        assert_eq!(got[0]["session"], "s");
        assert!(got[0].get("stderr").is_none(), "{}", got[0]);
    }

    #[test]
    fn other_records_and_a_detached_without_stderr_pass_through_unchanged() {
        let messages = vec![
            json!({
                "type": "snapshot",
                "session": "s",
                "messages": [{"role": "user", "content": "hi"}],
            }),
            json!({
                "type": "event",
                "session": "s",
                "record": {"type": "tool_execution_end", "stderr": ["kept"]},
            }),
            json!({
                "type": "detached",
                "session": "s",
                "reason": "detached by request",
                "exitCode": 0,
            }),
        ];
        let got = dispatched_records(messages.clone());
        assert_eq!(got.len(), messages.len());
        for (got, wanted) in got.iter().zip(&messages) {
            assert_eq!(
                serde_json::to_string(got).unwrap(),
                serde_json::to_string(wanted).unwrap()
            );
        }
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

    fn idle_hub() -> Arc<Hub> {
        Hub::following_none()
    }

    /// Streams are asked of this machine and of the machines the hub
    /// follows, no other.
    #[test]
    fn only_a_machine_the_hub_follows_opens_ports() {
        let hub = idle_hub();
        assert_eq!(hub.opens_ports(THIS), Ok(()));
        assert_eq!(
            hub.opens_ports("ssh://me@box"),
            Err(Failure::Unknown(
                "there is no machine \"ssh://me@box\"".into()
            ))
        );
    }

    /// A loopback listener serving each connection with `serve`: its port,
    /// and how many of its connections ended, but those `serve` says came
    /// from another program of this machine probing loopback ports.
    fn stub(serve: fn(std::net::TcpStream) -> bool) -> (u16, Arc<AtomicU64>) {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let ended = Arc::new(AtomicU64::new(0));
        let counted = ended.clone();
        std::thread::spawn(move || {
            for socket in listener.incoming().flatten() {
                let counted = counted.clone();
                std::thread::spawn(move || {
                    if serve(socket) {
                        counted.fetch_add(1, Ordering::SeqCst);
                    }
                });
            }
        });
        (port, ended)
    }

    /// Echo what comes; an HTTP request is another program's probe.
    fn echo(mut socket: std::net::TcpStream) -> bool {
        let mut first = [0u8; 4096];
        let Ok(read) = socket.read(&mut first) else {
            return true;
        };
        if first[..read].starts_with(b"GET ") {
            return false;
        }
        if socket.write_all(&first[..read]).is_ok() {
            let _ = std::io::copy(&mut socket.try_clone().unwrap(), &mut socket);
        }
        true
    }

    #[cfg(unix)]
    fn bye(mut socket: std::net::TcpStream) -> bool {
        let _ = socket.write_all(b"bye");
        true
    }

    fn wait_for(what: &str, done: impl Fn() -> bool) {
        let until = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < until, "{what} never happened");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Write `sent` and read as much back.
    fn round_trip(upstream: &mut Upstream, sent: &[u8]) -> Vec<u8> {
        upstream.writer.write_all(sent).unwrap();
        let mut back = vec![0u8; sent.len()];
        upstream.reader.read_exact(&mut back).unwrap();
        back
    }

    /// This machine's port is its own loopback, cut from any thread; a
    /// port nothing answers on, port 0 and a machine the hub doesn't follow
    /// are refused with why.
    #[test]
    fn a_stream_to_this_machine_is_its_loopback() {
        let hub = idle_hub();
        let (port, ended) = stub(echo);
        let mut upstream = hub.open_stream(THIS, port).expect("a stream");
        let sent: Vec<u8> = (0..40_000u32).map(|i| (i % 253) as u8).collect();
        assert!(round_trip(&mut upstream, &sent) == sent);
        (upstream.cut)();
        assert_eq!(upstream.reader.read(&mut [0u8; 8]).unwrap(), 0);
        drop(upstream);
        wait_for("the port's connection ended", || {
            ended.load(Ordering::SeqCst) == 1
        });

        let nothing = std::net::TcpListener::bind(("127.0.0.1", 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        assert_eq!(
            hub.open_stream(THIS, nothing).err(),
            Some(Failure::Refused(format!(
                "nothing answers on port {nothing} of this machine"
            )))
        );
        assert_eq!(
            hub.open_stream(THIS, 0).err(),
            Some(Failure::Refused(
                "port must be a number from 1 to 65535".into()
            ))
        );
        assert_eq!(
            hub.open_stream("ssh://me@box", port).err(),
            Some(Failure::Unknown(
                "there is no machine \"ssh://me@box\"".into()
            ))
        );
    }

    /// Another machine's server, in process: a relay connection whose far
    /// end serves streams as a server does ([`crate::tcp::Streams`]); and
    /// that far end, to close it.
    #[cfg(unix)]
    fn far_end() -> (Connection, Arc<Connection>) {
        far_end_deaf_to(None)
    }

    /// [`far_end`], never answering a `tcp_open` to port `deaf`.
    #[cfg(unix)]
    fn far_end_deaf_to(deaf: Option<u16>) -> (Connection, Arc<Connection>) {
        use pi_rpc::remote::Stream;
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let server = Arc::new(Connection::plain(Stream::Unix(theirs), "far".into()).unwrap());
        let serving = server.clone();
        std::thread::spawn(move || {
            let streams = crate::tcp::Streams::new();
            let incoming = serving.incoming();
            while let Ok(message) = incoming.recv_blocking() {
                let answer = match wire::DeviceMessage::parse(&message) {
                    Ok(wire::DeviceMessage::TcpOpen { port, .. }) if Some(port) == deaf => {
                        continue;
                    }
                    Ok(parsed) => streams.act(1, &serving, &[], parsed),
                    Err(why) => Err(why),
                };
                let sent = match answer {
                    Ok(Some(answer)) => serving.send(&answer),
                    Ok(None) => Ok(()),
                    Err(why) => serving.send(&wire::error(&message, &why)),
                };
                if sent.is_err() {
                    break;
                }
            }
            streams.detach(1);
        });
        (
            Connection::plain(Stream::Unix(ours), "test".into()).unwrap(),
            server,
        )
    }

    #[cfg(unix)]
    fn far_server() -> Connection {
        far_end().0
    }

    /// What a server that opens its ports says first.
    #[cfg(unix)]
    fn tcp_hello() -> Value {
        json!({"type": "hello", "version": 1, "tcp": true})
    }

    /// A stream over a connection to another machine's server, reached
    /// afresh.
    #[cfg(unix)]
    fn stream_over(connection: Connection, port: u16) -> Result<Upstream, Failure> {
        let connection = Mutex::new(Some(connection));
        Pools::new(POOL_IDLE).open(port, || {
            let connection = connection.lock().unwrap().take();
            Ok((
                connection.ok_or_else(|| anyhow!("reached once only"))?,
                tcp_hello(),
            ))
        })
    }

    /// A machine's connections for streams, each reached as a far server of
    /// its own, counted.
    #[cfg(unix)]
    struct Far {
        pools: Arc<Pools>,
        ends: Mutex<Vec<Arc<Connection>>>,
        /// A port whose `tcp_open` its far ends never answer.
        deaf: Option<u16>,
    }

    #[cfg(unix)]
    impl Far {
        fn new(idle: Duration) -> Arc<Self> {
            Arc::new(Self {
                pools: Pools::new(idle),
                ends: Mutex::default(),
                deaf: None,
            })
        }

        /// Far ends that never answer a `tcp_open` to `deaf`, one
        /// unanswered for `answer` failing.
        fn deaf_to(deaf: u16, answer: Duration) -> Arc<Self> {
            Arc::new(Self {
                pools: Pools::answering_within(POOL_IDLE, answer),
                ends: Mutex::default(),
                deaf: Some(deaf),
            })
        }

        fn open(&self, port: u16) -> Result<Upstream, Failure> {
            self.pools.open(port, || {
                let (ours, end) = far_end_deaf_to(self.deaf);
                self.ends.lock().unwrap().push(end);
                Ok((ours, tcp_hello()))
            })
        }

        /// How many times a connection was reached.
        fn reached(&self) -> usize {
            self.ends.lock().unwrap().len()
        }
    }

    /// A stream over another machine's connection carries bytes both ways
    /// exactly, more than one piece at a time; dropping it closes the far
    /// port's connection; a far port that closes ends the reads, and then
    /// the writes; a far refusal comes back as it was said.
    #[cfg(unix)]
    #[test]
    fn a_stream_to_another_machine_goes_over_a_connection_of_its_own() {
        let (port, ended) = stub(echo);
        let mut upstream = stream_over(far_server(), port).expect("a stream");
        let sent: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
        assert!(round_trip(&mut upstream, &sent) == sent);
        assert_eq!(round_trip(&mut upstream, b"z"), b"z");
        drop(upstream);
        wait_for("the far port's connection ended", || {
            ended.load(Ordering::SeqCst) == 1
        });

        let (closing, _) = stub(bye);
        let mut upstream = stream_over(far_server(), closing).expect("a stream");
        let mut said = Vec::new();
        upstream.reader.read_to_end(&mut said).unwrap();
        assert_eq!(said, b"bye");
        assert_eq!(
            upstream.writer.write(b"late").unwrap_err().kind(),
            std::io::ErrorKind::BrokenPipe
        );

        let nothing = std::net::TcpListener::bind(("127.0.0.1", 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        assert_eq!(
            stream_over(far_server(), nothing).err(),
            Some(Failure::Refused(format!(
                "nothing answers on port {nothing} of this machine"
            )))
        );
    }

    /// A cut stream reads 0 at once and writes no more, from another
    /// thread than the one reading.
    #[cfg(unix)]
    #[test]
    fn a_stream_to_another_machine_is_cut_from_any_thread() {
        let (port, ended) = stub(echo);
        let Upstream {
            mut reader,
            mut writer,
            cut,
            ..
        } = stream_over(far_server(), port).expect("a stream");
        let reading = std::thread::spawn(move || {
            let mut all = Vec::new();
            reader.read_to_end(&mut all).map(|_| all)
        });
        std::thread::sleep(Duration::from_millis(100));
        cut();
        assert_eq!(reading.join().unwrap().unwrap(), b"");
        assert_eq!(
            writer.write(b"x").unwrap_err().kind(),
            std::io::ErrorKind::BrokenPipe
        );
        drop((writer, cut));
        wait_for("the far port's connection ended", || {
            ended.load(Ordering::SeqCst) == 1
        });
    }

    /// Streams to a machine share its connections: a new one is reached
    /// only once every one open is full, [`POOLS`] at most, and many asked
    /// at once while none is open yet share the first; one more past them
    /// all is refused, and room comes back as a stream is let go.
    #[cfg(unix)]
    #[test]
    fn streams_to_a_machine_share_its_connections_up_to_their_limits() {
        let (port, _) = stub(echo);
        let far = Far::new(POOL_IDLE);
        let at_once: Vec<_> = (0..20)
            .map(|_| {
                let far = far.clone();
                std::thread::spawn(move || far.open(port))
            })
            .collect();
        let mut held: Vec<Upstream> = at_once
            .into_iter()
            .map(|opening| opening.join().unwrap().expect("a stream"))
            .collect();
        assert_eq!(far.reached(), 1, "20 at once");
        while held.len() < wire::TCP_STREAMS_LIMIT {
            held.push(far.open(port).expect("a stream"));
        }
        assert_eq!(far.reached(), 1, "one full connection");
        held.push(far.open(port).expect("a stream"));
        assert_eq!(far.reached(), 2, "a second once the first is full");
        while held.len() < POOLS * wire::TCP_STREAMS_LIMIT {
            held.push(far.open(port).expect("a stream"));
        }
        assert_eq!(far.reached(), POOLS);
        assert_eq!(
            far.open(port).err(),
            Some(Failure::Unreachable(
                "at most 128 streams to that machine may be open at once".into()
            ))
        );
        for (n, upstream) in held.iter_mut().enumerate().step_by(7) {
            let sent = format!("stream {n}");
            assert_eq!(round_trip(upstream, sent.as_bytes()), sent.as_bytes());
        }
        drop(held.pop());
        let mut again = far.open(port).expect("a stream");
        assert_eq!(round_trip(&mut again, b"again"), b"again");
        assert_eq!(far.reached(), POOLS);
    }

    /// Send bytes for ever once told `ours`, until the write fails.
    #[cfg(unix)]
    fn flood(mut socket: std::net::TcpStream) -> bool {
        let mut mark = [0u8; 4];
        if socket.read_exact(&mut mark).is_err() || &mark != b"ours" {
            return false;
        }
        let chunk = vec![7u8; 64 * 1024];
        while socket.write_all(&chunk).is_ok() {}
        true
    }

    /// A stream whose reader stops reading only waits for it, never cut:
    /// another stream on the same connection goes on as if nothing
    /// happened, and the slow one goes on, far past its window, once read;
    /// letting it go closes its port.
    #[cfg(unix)]
    #[test]
    fn a_slow_reader_holds_back_only_its_own_stream() {
        let (flooding, flood_ended) = stub(flood);
        let (echoing, _) = stub(echo);
        let far = Far::new(POOL_IDLE);
        let mut behind = far.open(flooding).expect("a stream");
        behind.writer.write_all(b"ours").unwrap();
        let mut other = far.open(echoing).expect("a stream");
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(round_trip(&mut other, b"still here"), b"still here");
        assert_eq!(far.reached(), 1);
        assert_eq!(flood_ended.load(Ordering::SeqCst), 0, "cut while waiting");
        let mut all = vec![0u8; 8 * 1024 * 1024];
        behind.reader.read_exact(&mut all).unwrap();
        assert!(all.iter().all(|byte| *byte == 7), "not the port's bytes");
        assert_eq!(round_trip(&mut other, b"and on"), b"and on");
        drop(behind);
        wait_for("the slow stream closed at its port", || {
            flood_ended.load(Ordering::SeqCst) == 1
        });
    }

    /// The next message of `kind` `connection` gets (others skipped),
    /// within ten seconds.
    #[cfg(unix)]
    fn heard(connection: &Connection, kind: &str) -> Value {
        let incoming = connection.incoming();
        let until = Instant::now() + Duration::from_secs(10);
        loop {
            match incoming.try_recv() {
                Ok(message) if message["type"] == kind => return message,
                Ok(_) => {}
                Err(error) if error.is_closed() => panic!("closed before {kind}"),
                Err(_) => {
                    assert!(Instant::now() < until, "no {kind} came");
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        }
    }

    /// A server that breaks a stream's window (data beyond it, or an
    /// acknowledgement of more than was sent) ends that stream: it is told
    /// to close it, the reader gets what came within the window and then
    /// why, and writes fail.
    #[cfg(unix)]
    #[test]
    fn a_server_breaking_a_streams_window_ends_the_stream() {
        use pi_rpc::remote::Stream;
        for (overrun, why) in [(true, wire::TCP_OVERRUN), (false, wire::TCP_OVERACK)] {
            let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
            let far = Connection::plain(Stream::Unix(theirs), "far".into()).unwrap();
            let ours = Connection::plain(Stream::Unix(ours), "test".into()).unwrap();
            let opening = std::thread::spawn(move || stream_over(ours, 5173));
            let open = heard(&far, "tcp_open");
            far.send(&wire::tcp_opened(
                open["id"].as_str().unwrap(),
                "s1",
                Some(false),
            ))
            .unwrap();
            let mut upstream = opening.join().unwrap().expect("a stream");
            if overrun {
                for _ in 0..wire::TCP_WINDOW / wire::TCP_CHUNK {
                    far.send(&wire::tcp_data("s1", &[1u8; wire::TCP_CHUNK]))
                        .unwrap();
                }
                far.send(&wire::tcp_data("s1", b"!")).unwrap();
            } else {
                upstream.writer.write_all(b"hi").unwrap();
                far.send(&wire::tcp_ack("s1", 3)).unwrap();
            }
            assert_eq!(heard(&far, "tcp_close"), wire::tcp_close("s1"));
            let mut chunk = vec![0u8; 64 * 1024];
            let mut read = 0;
            let error = loop {
                match upstream.reader.read(&mut chunk) {
                    Ok(0) => panic!("ended without saying why, after {read}"),
                    Ok(size) => read += size,
                    Err(error) => break error,
                }
            };
            assert_eq!(error.to_string(), why);
            let within = if overrun { wire::TCP_WINDOW } else { 0 };
            assert_eq!(read, within);
            assert_eq!(
                upstream.writer.write(b"x").unwrap_err().kind(),
                std::io::ErrorKind::BrokenPipe
            );
        }
    }

    /// A `tcp_opened` that doesn't say whether its port is the device hub's
    /// opens nothing: refused at once, its stream closed there and its place
    /// free, and the connection goes on. One that says so carries it.
    #[cfg(unix)]
    #[test]
    fn a_stream_that_does_not_say_whether_it_is_the_hub_is_not_opened() {
        use pi_rpc::remote::Stream;
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let far = Connection::plain(Stream::Unix(theirs), "far".into()).unwrap();
        let ours = Mutex::new(Some(
            Connection::plain(Stream::Unix(ours), "test".into()).unwrap(),
        ));
        let pools = Pools::new(POOL_IDLE);
        std::thread::scope(|scope| {
            let open = || {
                pools.open(5173, || {
                    let ours = ours.lock().unwrap().take();
                    Ok((
                        ours.ok_or_else(|| anyhow!("reached once only"))?,
                        tcp_hello(),
                    ))
                })
            };
            for n in 0..wire::TCP_STREAMS_LIMIT + 1 {
                let opening = scope.spawn(open);
                let asked = heard(&far, "tcp_open");
                let mut opened = wire::tcp_opened(asked["id"].as_str().unwrap(), "s", None);
                match n % 2 {
                    0 => drop(opened.as_object_mut().unwrap().remove("deviceHub")),
                    _ => opened["deviceHub"] = json!("no"),
                }
                far.send(&opened).unwrap();
                assert_eq!(
                    opening.join().unwrap().err(),
                    Some(Failure::Refused(
                        "that machine's answer was malformed".into()
                    ))
                );
                assert_eq!(heard(&far, "tcp_close"), wire::tcp_close("s"));
            }
            for (n, hub) in [Some(true), Some(false), None].into_iter().enumerate() {
                let opening = scope.spawn(open);
                let asked = heard(&far, "tcp_open");
                let id = asked["id"].as_str().unwrap();
                far.send(&wire::tcp_opened(id, &format!("s{n}"), hub))
                    .unwrap();
                assert_eq!(opening.join().unwrap().unwrap().device_hub, hub);
            }
        });
    }

    /// A server that names a new stream as one still open ends the one it
    /// had: its reader is told, never left waiting for what goes to the
    /// other.
    #[cfg(unix)]
    #[test]
    fn a_stream_named_as_another_ends_that_one() {
        use pi_rpc::remote::Stream;
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let far = Connection::plain(Stream::Unix(theirs), "far".into()).unwrap();
        let ours = Mutex::new(Some(
            Connection::plain(Stream::Unix(ours), "test".into()).unwrap(),
        ));
        let pools = Pools::new(POOL_IDLE);
        std::thread::scope(|scope| {
            let open = || {
                let opening = scope.spawn(|| {
                    pools.open(5173, || {
                        Ok((ours.lock().unwrap().take().unwrap(), tcp_hello()))
                    })
                });
                let asked = heard(&far, "tcp_open");
                let id = asked["id"].as_str().unwrap();
                far.send(&wire::tcp_opened(id, "s1", Some(false))).unwrap();
                opening.join().unwrap().expect("a stream")
            };
            let mut first = open();
            let mut second = open();
            let (told, read) = mpsc::channel();
            std::thread::spawn(move || told.send(first.reader.read(&mut [0u8; 8])));
            let read = read.recv_timeout(Duration::from_secs(10));
            let error = read.expect("the first reader waits on").unwrap_err();
            assert_eq!(error.to_string(), MALFORMED);
            far.send(&wire::tcp_data("s1", b"new")).unwrap();
            let mut got = [0u8; 3];
            second.reader.read_exact(&mut got).unwrap();
            assert_eq!(&got, b"new");
        });
    }

    /// A machine's connection lost mid-stream ends its streams with an
    /// error, and the next stream reaches the machine again.
    #[cfg(unix)]
    #[test]
    fn a_lost_connection_ends_its_streams_and_the_next_reaches_again() {
        let (port, ended) = stub(echo);
        let far = Far::new(POOL_IDLE);
        let mut first = far.open(port).expect("a stream");
        assert_eq!(round_trip(&mut first, b"one"), b"one");
        far.ends.lock().unwrap()[0].finish();
        let error = first.reader.read(&mut [0u8; 8]).unwrap_err();
        assert_eq!(error.to_string(), LOST);
        assert_eq!(
            first.writer.write(b"x").unwrap_err().kind(),
            std::io::ErrorKind::BrokenPipe
        );
        wait_for("the far port's connection ended", || {
            ended.load(Ordering::SeqCst) == 1
        });
        wait_for("the lost connection let go", || far.pools.len() == 0);
        let mut second = far.open(port).expect("a stream");
        assert_eq!(round_trip(&mut second, b"two"), b"two");
        assert_eq!(far.reached(), 2);
    }

    /// A connection with no stream closes once idle long enough, not
    /// before, and never while a stream is held; the next stream reaches
    /// the machine again.
    #[cfg(unix)]
    #[test]
    fn an_idle_connection_closes_and_the_next_reaches_again() {
        let idle = Duration::from_millis(300);
        let (port, _) = stub(echo);
        let far = Far::new(idle);
        let mut held = far.open(port).expect("a stream");
        std::thread::sleep(idle * 3);
        assert_eq!(round_trip(&mut held, b"held"), b"held");
        drop(held);
        let mut back = far.open(port).expect("a stream");
        assert_eq!(round_trip(&mut back, b"back"), b"back");
        drop(back);
        let let_go = Instant::now();
        assert_eq!(far.reached(), 1);
        let end = far.ends.lock().unwrap()[0].clone();
        wait_for("the idle connection closed", || {
            end.incoming().is_closed() && far.pools.len() == 0
        });
        assert!(let_go.elapsed() >= idle, "{:?}", let_go.elapsed());
        let mut next = far.open(port).expect("a stream");
        assert_eq!(round_trip(&mut next, b"next"), b"next");
        assert_eq!(far.reached(), 2);
    }

    /// A machine the hub lets go of ends its streams and opens no more; a
    /// server too old to open ports keeps no connection.
    #[cfg(unix)]
    #[test]
    fn a_machine_let_go_ends_its_streams_and_a_server_too_old_keeps_none() {
        let (port, _) = stub(echo);
        let far = Far::new(POOL_IDLE);
        let mut held = far.open(port).expect("a stream");
        far.pools.close(LET_GO);
        assert_eq!(
            held.reader.read(&mut [0u8; 8]).unwrap_err().to_string(),
            LET_GO
        );
        assert_eq!(
            far.open(port).err(),
            Some(Failure::Unreachable(LET_GO.into()))
        );

        let pools = Pools::new(POOL_IDLE);
        let old = pools.open(port, || {
            Ok((far_server(), json!({"type": "hello", "version": 1})))
        });
        assert_eq!(old.err(), Some(Failure::Unsupported(TOO_OLD.into())));
        assert_eq!(pools.len(), 0);
    }

    /// A stream its server ends for a fault (anything but its port
    /// closing it, or being asked to close) reads what came first, then an
    /// error saying why, never a clean end; one whose port closed it reads
    /// what came, then 0.
    #[cfg(unix)]
    #[test]
    fn a_stream_that_fails_there_reads_as_an_error_not_an_end() {
        use pi_rpc::remote::Stream;
        for (reason, fault) in [
            ("the port is not reading", true),
            ("could not read it: Connection reset by peer", true),
            ("the server stopped", true),
            ("the port closed the connection", false),
            (
                "the port closed the connection before taking all it was sent",
                false,
            ),
        ] {
            let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
            let far = Connection::plain(Stream::Unix(theirs), "far".into()).unwrap();
            let ours = Connection::plain(Stream::Unix(ours), "test".into()).unwrap();
            let opening = std::thread::spawn(move || stream_over(ours, 5173));
            let open = heard(&far, "tcp_open");
            far.send(&wire::tcp_opened(
                open["id"].as_str().unwrap(),
                "s1",
                Some(false),
            ))
            .unwrap();
            let mut upstream = opening.join().unwrap().expect("a stream");
            far.send(&wire::tcp_data("s1", b"partial")).unwrap();
            far.send(&wire::tcp_closed("s1", reason)).unwrap();
            let mut got = Vec::new();
            let read = upstream.reader.read_to_end(&mut got);
            assert_eq!(got, b"partial", "{reason}");
            if fault {
                assert_eq!(read.unwrap_err().to_string(), reason);
            } else {
                assert_eq!(read.unwrap(), 7, "{reason}");
            }
            assert_eq!(
                upstream.writer.write(b"x").unwrap_err().kind(),
                std::io::ErrorKind::BrokenPipe
            );
        }
    }

    /// A machine let go of while its stream connection is still being
    /// reached closes that connection once reached, and opens nothing on
    /// it.
    #[cfg(unix)]
    #[test]
    fn a_connection_reached_after_its_machine_was_let_go_is_closed() {
        let (port, ended) = stub(echo);
        let pools = Pools::new(POOL_IDLE);
        let end = Mutex::new(None);
        let opened = pools.open(port, || {
            pools.close(LET_GO);
            let (ours, theirs) = far_end();
            *end.lock().unwrap() = Some(theirs);
            Ok((ours, tcp_hello()))
        });
        assert_eq!(opened.err(), Some(Failure::Unreachable(LET_GO.into())));
        let end = end.lock().unwrap().take().unwrap();
        wait_for("the connection reached too late closed", || {
            end.incoming().is_closed()
        });
        assert_eq!(ended.load(Ordering::SeqCst), 0, "a stream was opened");
    }

    /// A connection whose server doesn't answer a `tcp_open` in time
    /// takes no new stream: the next is opened on another connection; the
    /// streams it has go on, and it closes once they end.
    #[cfg(unix)]
    #[test]
    fn a_connection_that_leaves_a_stream_unanswered_takes_no_more_and_closes_once_done() {
        let (port, _) = stub(echo);
        let deaf = std::net::TcpListener::bind(("127.0.0.1", 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let far = Far::deaf_to(deaf, Duration::from_millis(300));
        let mut held = far.open(port).expect("a stream");
        assert_eq!(
            far.open(deaf).err(),
            Some(Failure::Unreachable(
                "that machine did not open the stream".into()
            ))
        );
        let mut next = far.open(port).expect("a stream");
        assert_eq!(far.reached(), 2, "the next stream on the same connection");
        assert_eq!(round_trip(&mut held, b"held"), b"held");
        let first = far.ends.lock().unwrap()[0].clone();
        assert!(!first.incoming().is_closed(), "closed with a stream on it");
        drop(held);
        wait_for("the connection closed once its stream ended", || {
            first.incoming().is_closed()
        });
        assert_eq!(round_trip(&mut next, b"next"), b"next");
        assert_eq!(far.pools.len(), 1);
    }

    /// Reaching a machine's server that fails once is tried again before
    /// any stream waiting for that connection fails: all of them open.
    #[cfg(unix)]
    #[test]
    fn a_failed_reach_is_tried_again_before_its_streams_fail() {
        let (port, _) = stub(echo);
        let pools = Pools::new(POOL_IDLE);
        let tries = Arc::new(AtomicU64::new(0));
        let open = |pools: &Arc<Pools>, tries: &Arc<AtomicU64>| {
            let (pools, tries) = (pools.clone(), tries.clone());
            std::thread::spawn(move || {
                pools.open(port, || {
                    if tries.fetch_add(1, Ordering::SeqCst) == 0 {
                        std::thread::sleep(Duration::from_millis(300));
                        return Err(anyhow!("ssh: connection reset"));
                    }
                    Ok((far_server(), tcp_hello()))
                })
            })
        };
        let first = open(&pools, &tries);
        wait_for("the first reach started", || {
            tries.load(Ordering::SeqCst) == 1
        });
        let others: Vec<_> = (0..2).map(|_| open(&pools, &tries)).collect();
        for opening in std::iter::once(first).chain(others) {
            let mut upstream = opening.join().unwrap().expect("a stream");
            assert_eq!(round_trip(&mut upstream, b"again"), b"again");
        }
        assert_eq!(tries.load(Ordering::SeqCst), 2);
        assert_eq!(pools.len(), 1);
    }
}
