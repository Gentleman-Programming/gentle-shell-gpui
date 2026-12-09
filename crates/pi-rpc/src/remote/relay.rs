//! The session relay's messages: what a paired device and its host say over
//! a [`super::Connection`] after `hello`, in protocol version
//! [`super::PROTOCOL_VERSION`]. A session is one of the host's agent tabs;
//! the relay forwards its own RPC records (Pi's events, UI requests and
//! responses) and translates only ids.
//!
//! A device sends:
//!
//! - `{"type":"list"}`: the host answers `sessions`.
//! - `{"type":"attach","session":"…"}`: the host sends `snapshot`, then an
//!   `event` for each record the session's backend writes, in order. To a
//!   server, one of its machine owner's clients (a program on its own
//!   machine, a paired device, the owner over the tailnet) may add
//!   `"secrets":true`: it shows the session's `gentle-secret` requests
//!   (`secret` below). Anybody else's is ignored: a caller the tailnet
//!   policy lets in without being the owner never sees one. One the server
//!   won't take it from (a program one of its agents started) is attached
//!   all the same, without secrets, and told why after its `snapshot`
//!   (`secrets_refused`).
//! - `{"type":"detach","session":"…"}`: the host answers `detached`.
//! - `{"type":"request","session":"…","id":"…","command":{…}}`: any RPC
//!   command of an attached session; the host answers `response` with the
//!   device's `id`. Answers to questions go in `answer`, Desktop channel
//!   requests in `desktop`, and a `/gentle:desktop` prompt is refused.
//!   A `/gentle-ui:event` prompt is tagged per attachment, so its outcome
//!   reaches only the client that sent it.
//! - `{"type":"desktop","session":"…","id":"…","payload":"…"}`: one Gentle
//!   Desktop request (the JSON document a `/gentle:desktop` prompt carries)
//!   to an attached session. The host tags its `requestId` per attachment
//!   and sends the prompt, answering `response` with the device's `id`; the
//!   widget record that answers it reaches only this attachment, with its
//!   `requestId` back as sent. Another client's answers never reach it.
//! - `{"type":"answer","session":"…","id":"…","confirmed":true}` (or
//!   `"value":"…"`, or `"cancelled":true`): answers the attached session's
//!   question `id`. The first answer wins, from any client.
//! - `{"type":"open","id":"…","cwd":"…"}`: start a session in the host's
//!   folder `cwd`; the host answers `opened` with the device's `id`. The
//!   host (`gentle-shell-server`) starts an agent there. A client on its
//!   own machine (its local endpoint) may add
//!   `"launch":{"env":[["GENTLE_UI_MODE","full"]],"systemPrompt":"…","extensions":["…"],"path":["…"]}`
//!   ([`Launch`]: variables from [`LAUNCH_ENV`] only, never others; the
//!   app's instructions, Pi extensions and toolchain folders, on top of the
//!   server's own choice of `gentle-shell`), and `"resume":"<conversation
//!   file>"` (`--session`).
//! - `{"type":"restart","session":"…","cwd":"…"}` (with `launch` and
//!   `resume` as in `open`), to a server: stop the session's agent and start
//!   it again, in `cwd`, under the same id. Attached clients get `detached`
//!   and attach again for the new agent's snapshot.
//! - `{"type":"close","session":"…"}`: stop the session's agent; every
//!   device attached to it gets `detached`. To a server whose `hello` says
//!   `"closeUndo": true` ([`super::plain::closes_with_undo`]), with
//!   `"undo":<seconds>` (1 to [`MAX_UNDO_SECS`]): its agent keeps running
//!   that long, listed `closed` and no longer saved, and attaching to it
//!   meanwhile undoes the close; otherwise it stops when the time ends.
//! - `{"type":"browse","id":"…","path":"…"}`: list the host's folder `path`
//!   (`~` or empty is the account's home); the host answers `folder` with
//!   the device's `id`, so a device can pick where to `open`.
//! - `{"type":"secret","session":"…","token":"…","id":"…","request":{…}}`,
//!   to a server, from a program on its own machine only: a `gentle-secret`
//!   command run under the session's agent asks for a secret. `token` is
//!   the one the server gave that agent ([`SERVER_SECRET_ENV`]), compared in
//!   constant time. `request` is a JSON object of up to [`SECRET_LIMIT`]
//!   bytes the server passes on unread.
//!   - Refused: `error` with a `kind`, what `gentle-secret` prints:
//!     `no_session` (a wrong token, an unknown session, or not from the
//!     server's machine) or `bad_request` (the message is malformed).
//!     Nothing is shown.
//!   - `{"op":"capabilities"}`: the server answers it itself, at once.
//!   - Anything else goes as `secret` to every attachment of that session
//!     that said `"secrets":true`, and only to those. The asker gets
//!     `secret_answer` under its `id` with the first answer (below).
//!   - Once nobody shows it any more (those shown it left, or the last one
//!     declined, below), it is sent again, once, to every attachment of
//!     that session still there that said `"secrets":true`, one that
//!     declined it earlier included (never the asker).
//!   - With no such attachment, or once those asked left and nobody is
//!     left to send it again to, the request waits, with no time limit:
//!     the session is listed
//!     `waiting`, and each attachment that says `"secrets":true` while it
//!     waits is sent it right after its `snapshot` (and may answer it).
//!   - At most [`SECRET_PENDING_LIMIT`] wait per session: one more is
//!     answered at once with the server's own `{"error":{"kind":"busy",…}}`.
//!   - It ends when answered; when the asker's connection closes (each
//!     attachment asked gets `secret_gone`); or when the agent that asked
//!     stops or is restarted (the same, and the asker gets the server's
//!     own `{"error":{"kind":"closed",…}}`).
//!   - An attachment asked that ends first while its client stays
//!     connected (it detaches, or the server ends it: the agent
//!     restarting, stopping or exiting, the session closing) gets
//!     `secret_gone` too, before any `detached`.
//! - `{"type":"secret_answer","session":"…","id":"…","answer":{…}}`: an
//!   attachment's answer to `secret` `id` (the JSON `gentle-secret` prints,
//!   at most [`SECRET_LIMIT`] bytes), with `"by":"…"`, who answers, from a
//!   program on the server's machine ([`BY_THIS_COMPUTER`] the app,
//!   [`BY_PHONE`] the phone's web client).
//!   - The first answer wins: it goes to the asker alone, the session's
//!     other attachments taking secrets get `secret_answered`, those asked
//!     then `secret_gone`, and any later answer is dropped.
//!   - An `{"error"}` answer of any kind but `bad_request` (the client is
//!     busy, has no tab for the session, its dialog went) is that client
//!     declining, not an answer ([`declines`]): while others still show
//!     the request, it gets `secret_gone` and they keep it. The last one
//!     showing it declining has it sent again to the others still there
//!     (above); with none, it goes on waiting if the clients showing it had
//!     left (they may come back), and otherwise that declining answer ends
//!     it, so the asker gets it and the command isn't left waiting for a
//!     dialog nobody shows.
//!     Nobody is told it was answered. A `bad_request` is about the request
//!     itself, the same for every client: it wins.
//!   - One from a client that isn't the owner's is refused (`error`).
//!   - Answers are never logged, saved, sent as an `event` or echoed in an
//!     `error`.
//! - To a server, from a client on its own machine only, its pairing host
//!   (paired devices, a phone's way in): `{"type":"host"}` asks how it
//!   stands and `{"type":"host","enabled":true,"address":"0.0.0.0","port":47470}`
//!   sets it ([`HostSetting`]), answered `hosting`;
//!   `{"type":"pair","id":"…","reach":"<host name>"}` mints a one-time code,
//!   answered `pairing`; `{"type":"devices"}` and
//!   `{"type":"revoke","key":"…"}` are answered `devices`;
//!   `{"type":"confirm","key":"…"}` admits the device asking to pair (the
//!   one `hosting` names, once the owner saw it show the same code) and
//!   `{"type":"deny","key":"…"}` refuses it; every local client gets the
//!   `hosting` that follows. `{"type":"tailnet"}` asks whether it listens
//!   on the machine's tailnet addresses and `{"type":"tailnet","enabled":true}`
//!   switches that on or off, kept across restarts, answered `hosting`.
//!   `{"type":"web"}` asks how phone access stands (the host's HTTP
//!   endpoint for the phone, on loopback, behind `tailscale serve`) and
//!   `{"type":"web","enabled":true,"port":47472}` switches it, the port
//!   optional, kept across restarts; answered `hosting`, whose `web` is
//!   [`WebStatus`].
//! - To a server, from its own machine's clients or its owner over the
//!   tailnet only, the notification channels it sends through besides Web
//!   Push: `{"type":"notify"}` asks how they stand and
//!   `{"type":"notify","ntfy":{"url":"https://ntfy.sh/<topic>","token":"…"}}`
//!   sets ntfy ([`NtfySetting`]; `"ntfy":null` switches it off), both
//!   answered `notify` ([`NotifyStatus`]: the access token is never sent
//!   back, only whether one is kept); `{"type":"notify_test","channel":"ntfy"}`
//!   (or `"push"`, every subscribed phone) sends a test, answered
//!   `notify_tested` with whether it went and why not ([`notify_tested`]).
//! - To a server, the machine list it keeps as the host ([`MachineList`]),
//!   read by any client but a paired device and changed only by the
//!   machine's own programs or its owner over the tailnet:
//!   `{"type":"make_host","machines":[…]}`
//!   makes it the host with that list (machines as the app saves them:
//!   `name`, `host`, `port`, `fingerprint`); `{"type":"machines"}` reads the
//!   list and `{"type":"put_machines","machines":[…]}` replaces it, on the
//!   host only; `{"type":"step_down","host":"<address>"}` tells the host
//!   another machine is the host now, at that address. Each is answered
//!   `machines`, which every client but paired devices also gets on a
//!   change.
//!
//! The host sends:
//!
//! - `{"type":"sessions","sessions":[{"id":"…","title":"…"}]}`: on `list`,
//!   changes. A server's entries also carry `cwd`, `state` ([`Activity`]),
//!   `since` (Unix milliseconds the state began), for `error`, `error`,
//!   `restored` while a session it brought back after a restart hasn't run,
//!   and `closed` while one closed with `undo` waits to stop.
//! - `{"type":"opened","id":"…","session":"…"}`: the session `open` `id`
//!   started, listed before this.
//! - `{"type":"folder","id":"…","path":"…","entries":[{"name":"…","dir":true,"repo":false}]}`:
//!   what `browse` `id` found: the folder's absolute path (with `/`
//!   between its parts, on any system) and its entries, at most
//!   [`FOLDER_LIMIT`].
//! - `{"type":"snapshot","session":"…","messages":[…],"state":{…},"questions":[…]}`:
//!   the backend's `get_messages` and `get_state` data and the open
//!   questions (`extension_ui_request` records). A server adds `"pid":<n>`,
//!   its agent's process id, for a client on its own machine only (its
//!   local endpoint), never over the tailnet or to a paired device: the app
//!   finds which tab a `gentle-secret` command runs under by it. Each
//!   attach gets the current agent's, so after a `restart` the new one's.
//! - `{"type":"event","session":"…","record":{…}}`
//! - `{"type":"secret","session":"…","id":"…","request":{…}}`: a
//!   `gentle-secret` request of the session's agent, to the attachments that
//!   take secrets, on their connection directly (never through the
//!   session's events); `id` is the server's own. Answered `secret_answer`.
//! - `{"type":"secret_answer","session":"…","id":"…","answer":{…}}`: to
//!   the program that asked, under its own `id`.
//! - `{"type":"secret_answered","session":"…","id":"…","by":"…"}`:
//!   another client answered secret `id`, to the session's other
//!   attachments taking secrets, before its `secret_gone`; never the
//!   answer. `by` ([`answer_label`]) is what a program on the server's
//!   machine named itself, or [`BY_THIS_COMPUTER`] when it named nothing;
//!   a paired device's name as it paired; the owner's tailnet machine as
//!   Tailscale names it, whatever those say.
//! - `{"type":"secret_gone","session":"…","id":"…"}`: secret `id` needs no
//!   answer any more (another attachment answered, its asker went, or this
//!   attachment declined it).
//! - `{"type":"secrets_refused","session":"…","reason":"…"}`: after the
//!   `snapshot` of an `attach` that said `"secrets":true`, when the server
//!   won't take it from this client: it follows the session without
//!   secrets.
//! - `{"type":"response","session":"…","id":"…","record":{…}}`: the
//!   backend's response record, its `id` the device's.
//! - `{"type":"resolved","session":"…","id":"…"}`: a question was answered,
//!   or ended unanswered (its timeout passed, or its run was aborted).
//! - `{"type":"detached","session":"…","reason":"…"}`: on `detach`, when the
//!   session closes or its backend stops, and when the host stops.
//! - `{"type":"error","message":"…"}`, with the `session` and `id` of the
//!   message it refuses when it has them; nothing changed. A refused
//!   `secret` adds `"kind"` ([`error_with_kind`]), which a `gentle-secret`
//!   command prints as its error's kind.
//! - `{"type":"machines","host":true,"hostMoved":null,"machines":[…]}`:
//!   a server's machine list while it is the host; not the host, an empty
//!   list and, once it stepped down, where the host moved (`hostMoved`).
//! - `{"type":"refused","reason":"…"}`: the host can't serve this
//!   connection (it could not read its device list to check this device
//!   is still paired); it closes the connection, and nothing the device sent
//!   is handled. Connecting again may succeed.
//!
//! Every agent a server starts gets two variables: [`SERVER_ENDPOINT_ENV`],
//! the server's local endpoint (its socket, or on Windows its
//! `server.port`), and [`SERVER_SECRET_ENV`], `<session>:<token>`, a
//! 256-bit token in hex made anew each time the agent starts (a restart
//! too). `gentle-secret` presents them in `secret`.

use crate::UiAnswer;
use crate::desktop_rpc::{MAX_REQUEST_BYTES, PROMPT_COMMAND};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

/// The longest session or request id a device may send.
const ID_LIMIT: usize = 256;

/// The longest folder a device may ask a session to start in.
const PATH_LIMIT: usize = 4096;

/// The most entries a `folder` lists.
pub const FOLDER_LIMIT: usize = 5_000;

/// The longest list of variables, extensions or folders a launch carries.
const LAUNCH_LIMIT: usize = 64;

/// The most machines a host's machine list holds.
pub const MACHINES_LIMIT: usize = 256;

/// The longest a server keeps a closed session's agent running so the
/// close can be undone (`close` with `undo`).
pub const MAX_UNDO_SECS: u64 = 600;

/// How long a closed tab's session keeps running hidden in its server, so
/// reopening the tab brings it back as it was.
pub const UNDO_CLOSE_SECS: u64 = 300;

/// The variables a local tab's agent may be given (`launch.env`), as the
/// app sets them per tab: its Agent UI mode, where design pages open, the
/// canvas it works on, and the app's instance record. Any other is refused:
/// never `NODE_OPTIONS`, `LD_PRELOAD` or the like. The app's tests check
/// they match its own names.
pub const LAUNCH_ENV: [&str; 4] = [
    "GENTLE_UI_MODE",
    "GENTLE_DESIGN_OPEN_BROWSER",
    "GENTLE_CANVAS_FILE",
    "GENTLE_SHELL_GPUI_INSTANCE",
];

/// The variable naming the local endpoint of the server that started an
/// agent ([`SERVER_SECRET_ENV`]).
pub const SERVER_ENDPOINT_ENV: &str = "GENTLE_SHELL_SERVER_ENDPOINT";

/// The variable an agent a server started gets, `<session>:<token>`: what
/// its `gentle-secret` presents in `secret` ([`server_secret`]).
pub const SERVER_SECRET_ENV: &str = "GENTLE_SHELL_SERVER_SECRET";

/// The most bytes a `secret`'s request or a `secret_answer`'s answer may
/// take, as JSON.
pub const SECRET_LIMIT: usize = 1024 * 1024;

/// The most `secret` requests a server keeps waiting for one session.
pub const SECRET_PENDING_LIMIT: usize = 4;

/// The generative UI's event prompt (`gentle_core::genui::EVENT_COMMAND`,
/// which this crate can't depend on: the app's tests check the two match).
pub const UI_EVENT_COMMAND: &str = "/gentle-ui:event";

/// The widget the generative UI's extension answers an event with
/// (`gentle_core::genui::OUTCOME_WIDGET`): `{"id", "version", "ok", …}`,
/// with the event's `reply` back when it had one.
pub const UI_OUTCOME_WIDGET: &str = "gentle-ui.outcome";

/// What a local tab adds to the agent the server starts for it: variables
/// from [`LAUNCH_ENV`], and the app's own launch options
/// ([`crate::LaunchOptions`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Launch {
    pub env: Vec<(String, String)>,
    pub system_prompt: Option<String>,
    pub extensions: Vec<String>,
    pub path: Vec<String>,
}

impl Launch {
    /// The launch options to resolve `gentle-shell` with.
    pub fn options(&self) -> crate::LaunchOptions {
        crate::LaunchOptions {
            extra_path: self.path.iter().map(PathBuf::from).collect(),
            system_prompt: self.system_prompt.as_ref().map(PathBuf::from),
            extensions: self.extensions.iter().map(PathBuf::from).collect(),
        }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "env": self.env.iter().map(|(k, v)| json!([k, v])).collect::<Vec<_>>(),
            "systemPrompt": self.system_prompt,
            "extensions": self.extensions,
            "path": self.path,
        })
    }

    /// A launch as sent; why not, otherwise.
    pub fn parse(value: &Value) -> Result<Self, String> {
        let text = |value: &Value, what: &str| match value.as_str() {
            Some(text) if !text.is_empty() && text.len() <= PATH_LIMIT => Ok(text.to_string()),
            _ => Err(format!(
                "a launch's {what} must be text of 1 to {PATH_LIMIT} bytes"
            )),
        };
        let list = |field: &str| match value.get(field).filter(|list| !list.is_null()) {
            None => Ok(&[][..]),
            Some(Value::Array(list)) if list.len() <= LAUNCH_LIMIT => Ok(list.as_slice()),
            Some(_) => Err(format!(
                "a launch's {field} must be a list of up to {LAUNCH_LIMIT} entries"
            )),
        };
        let env = list("env")?
            .iter()
            .map(|pair| match pair.as_array().map(Vec::as_slice) {
                Some([key, value]) => {
                    let key = text(key, "variable")?;
                    if !LAUNCH_ENV.contains(&key.as_str()) {
                        return Err(format!("{key} is not a variable an agent may be given"));
                    }
                    let value = value
                        .as_str()
                        .filter(|v| v.len() <= PATH_LIMIT)
                        .ok_or(format!(
                            "a launch's value must be text of up to {PATH_LIMIT} bytes"
                        ))?;
                    Ok((key, value.to_string()))
                }
                _ => Err("a launch's env entries are [name, value]".to_string()),
            })
            .collect::<Result<_, _>>()?;
        let texts = |field: &str, what: &str| -> Result<Vec<String>, String> {
            list(field)?.iter().map(|item| text(item, what)).collect()
        };
        Ok(Self {
            env,
            system_prompt: match value.get("systemPrompt").filter(|p| !p.is_null()) {
                None => None,
                Some(prompt) => Some(text(prompt, "system prompt")?),
            },
            extensions: texts("extensions", "extension")?,
            path: texts("path", "folder")?,
        })
    }
}

/// A message from a device, validated.
#[derive(Debug, Clone)]
pub enum DeviceMessage {
    List,
    /// `secrets`: it shows the session's `gentle-secret` requests.
    Attach {
        session: String,
        secrets: bool,
    },
    Detach {
        session: String,
    },
    /// `command` has a `type` and no `id`.
    Request {
        session: String,
        id: String,
        command: Value,
    },
    Answer {
        session: String,
        id: String,
        answer: UiAnswer,
    },
    /// `payload` is a JSON object with a text `requestId`.
    Desktop {
        session: String,
        id: String,
        payload: String,
    },
    /// `cwd` is not empty; the host checks it is a folder.
    Open {
        id: String,
        cwd: String,
        launch: Option<Launch>,
        resume: Option<String>,
    },
    /// As `Open`, for a session the server already has.
    Restart {
        session: String,
        cwd: String,
        launch: Option<Launch>,
        resume: Option<String>,
    },
    /// `path` may be empty: the home.
    Browse {
        id: String,
        path: String,
    },
    /// `undo`: seconds the agent keeps running, hidden, before it stops.
    Close {
        session: String,
        undo: Option<u64>,
    },
    /// `None` asks how the pairing host stands.
    Host {
        setting: Option<HostSetting>,
    },
    /// `reach` is the address or host name devices dial.
    Pair {
        id: String,
        reach: String,
    },
    Devices,
    Revoke {
        key: String,
    },
    /// Confirm (`confirmed`) or deny the device with `key` asking to pair.
    Decide {
        key: String,
        confirmed: bool,
    },
    /// `None` asks whether the server listens on the tailnet.
    Tailnet {
        enabled: Option<bool>,
    },
    /// Phone access: both `None` asks how it stands.
    Web {
        enabled: Option<bool>,
        port: Option<u16>,
    },
    /// Each machine an object with `name`, `host`, `port` and `fingerprint`.
    MakeHost {
        machines: Vec<Value>,
    },
    Machines,
    PutMachines {
        machines: Vec<Value>,
    },
    /// `host`: where the machine made host is reached.
    StepDown {
        host: String,
    },
    /// Notification channels: `None` asks how they stand, `Some(None)`
    /// switches ntfy off, `Some(Some(_))` sets it.
    Notify {
        ntfy: Option<Option<NtfySetting>>,
    },
    /// Send a test through `channel`.
    NotifyTest {
        channel: NotifyChannel,
    },
    /// A `gentle-secret` request of `session`'s agent, presenting its
    /// `token`; `request` is a JSON object.
    Secret {
        session: String,
        token: String,
        id: String,
        request: Value,
    },
    /// An attachment's answer to secret `id`; `answer` is a JSON object.
    /// `by`: who answers, as the client names itself (only a client on the
    /// server's machine is taken at its word).
    SecretAnswer {
        session: String,
        id: String,
        answer: Value,
        by: Option<String>,
    },
}

/// Whether a server's pairing host listens, and where.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostSetting {
    pub enabled: bool,
    pub address: std::net::IpAddr,
    pub port: u16,
}

impl HostSetting {
    pub fn to_json(&self) -> Value {
        json!({"enabled": self.enabled, "address": self.address.to_string(), "port": self.port})
    }

    pub fn parse(value: &Value) -> Result<Self, String> {
        Ok(Self {
            enabled: value["enabled"]
                .as_bool()
                .ok_or("a host setting needs enabled")?,
            address: value["address"]
                .as_str()
                .and_then(|address| address.parse().ok())
                .ok_or("a host setting needs an IP address")?,
            port: value["port"]
                .as_u64()
                .and_then(|port| u16::try_from(port).ok())
                .filter(|port| *port != 0)
                .ok_or("a host setting needs a port of 1 to 65535")?,
        })
    }
}

/// How a server's pairing host stands (`hosting`): its setting, where it
/// listens while it does, and why not when it should and can't; the device
/// asking to pair, while one waits for the owner; and its tailnet listener,
/// while it is switched on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hosting {
    pub setting: HostSetting,
    pub listening: Option<std::net::SocketAddr>,
    pub error: Option<String>,
    pub request: Option<super::PairingRequest>,
    pub tailnet: Option<TailnetStatus>,
}

/// A server's tailnet listener, switched on (`hosting`'s `tailnetOn`):
/// while it listens with a MagicDNS name, the address it is reached at
/// there (`tailscale://<name>:<port>`, `hosting`'s `tailnet`), or why it
/// doesn't listen (`tailnetError`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TailnetStatus {
    pub address: Option<String>,
    pub error: Option<String>,
}

/// Phone access, as `hosting`'s `web` says it: switched on or off, on
/// which loopback port, and why it doesn't serve although it is on (this
/// machine isn't the host, the port is taken); while it serves, the secret
/// path `prefix` `tailscale serve` forwards to (told only to local clients).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebStatus {
    pub on: bool,
    pub port: u16,
    pub error: Option<String>,
    pub prefix: String,
}

impl WebStatus {
    pub fn to_json(&self) -> Value {
        json!({"on": self.on, "port": self.port, "error": self.error, "prefix": self.prefix})
    }

    /// A `hosting` message's `web`; `None` from a server without it.
    pub fn parse(hosting: &Value) -> Option<Self> {
        let web = &hosting["web"];
        Some(Self {
            on: web["on"].as_bool()?,
            port: web["port"]
                .as_u64()
                .and_then(|port| u16::try_from(port).ok())?,
            error: web["error"].as_str().map(str::to_string),
            prefix: web["prefix"].as_str().unwrap_or_default().to_string(),
        })
    }
}

/// ntfy as the host sends through it: a topic's URL, on ntfy.sh or a
/// self-hosted server, and its access token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NtfySetting {
    /// `https://<server>/<topic>`.
    pub url: String,
    /// `None` keeps the token saved for this same URL (`token` left out);
    /// `Some(None)` sends none (`null` or empty); `Some(Some(_))` replaces it.
    pub token: Option<Option<String>>,
}

/// The longest ntfy URL a client may set.
const NTFY_URL_LIMIT: usize = 2048;
/// The longest ntfy access token a client may set.
const NTFY_TOKEN_LIMIT: usize = 256;

impl NtfySetting {
    /// `{"url": …, "token"?: …}`, as a client sends it; why not, otherwise.
    pub fn parse(value: &Value) -> Result<Self, String> {
        let url = value["url"]
            .as_str()
            .map(str::trim)
            .filter(|url| is_ntfy_url(url))
            .ok_or("ntfy's url must be an https URL with a topic, as https://ntfy.sh/<topic>")?;
        let token = match value.get("token") {
            None => None,
            Some(Value::Null) => Some(None),
            Some(Value::String(token)) if token.trim().is_empty() => Some(None),
            Some(Value::String(token))
                if token.trim().len() <= NTFY_TOKEN_LIMIT
                    && token.trim().chars().all(|c| c.is_ascii_graphic()) =>
            {
                Some(Some(token.trim().to_string()))
            }
            Some(_) => {
                return Err(format!(
                    "ntfy's token must be text of up to {NTFY_TOKEN_LIMIT} letters, digits or symbols"
                ));
            }
        };
        Ok(Self {
            url: url.to_string(),
            token,
        })
    }

    fn to_json(&self) -> Value {
        let mut value = json!({"url": self.url});
        if let Some(token) = &self.token {
            value["token"] = json!(token);
        }
        value
    }
}

/// `https://<server>/<topic>`, visible characters only, no fragment.
fn is_ntfy_url(url: &str) -> bool {
    let Some((server, topic)) = url
        .strip_prefix("https://")
        .and_then(|rest| rest.split_once('/'))
    else {
        return false;
    };
    // No credentials in the URL (they go in the token, never echoed), and a
    // topic before any query.
    let path = topic.split('?').next().unwrap_or_default();
    url.len() <= NTFY_URL_LIMIT
        && !server.is_empty()
        && !server.contains('@')
        && !path.trim_matches('/').is_empty()
        && url.chars().all(|c| c.is_ascii_graphic() && c != '#')
}

/// A channel the host notifies through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotifyChannel {
    /// Web Push, to the phones that subscribed.
    Push,
    Ntfy,
}

impl NotifyChannel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Push => "push",
            Self::Ntfy => "ntfy",
        }
    }

    fn parse(text: Option<&str>) -> Option<Self> {
        match text? {
            "push" => Some(Self::Push),
            "ntfy" => Some(Self::Ntfy),
            _ => None,
        }
    }
}

/// How a server's notification channels stand (`notify`): ntfy's URL and
/// whether a token is kept for it (the token itself is never sent), and how
/// many phones subscribed to Web Push.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NotifyStatus {
    pub ntfy: Option<NtfyStatus>,
    pub push_phones: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NtfyStatus {
    pub url: String,
    pub token_set: bool,
}

/// A server's machine list (`machines`): the list while it is the host
/// (`host`); not the host, none, and where the host moved once it stepped
/// down.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MachineList {
    pub host: bool,
    pub moved: Option<String>,
    pub machines: Vec<Value>,
}

impl DeviceMessage {
    /// Validate a message from a client: every field it needs, with its
    /// type; why not, otherwise.
    pub fn parse(message: &Value) -> Result<Self, String> {
        let kind = message["type"].as_str().ok_or("a message needs a type")?;
        Ok(match kind {
            "list" => Self::List,
            "attach" => Self::Attach {
                session: id(message, "session")?,
                secrets: match message.get("secrets").filter(|on| !on.is_null()) {
                    None => false,
                    Some(on) => on.as_bool().ok_or("secrets must be true or false")?,
                },
            },
            "detach" => Self::Detach {
                session: id(message, "session")?,
            },
            "request" => Self::Request {
                session: id(message, "session")?,
                id: id(message, "id")?,
                command: command(&message["command"])?,
            },
            "desktop" => Self::Desktop {
                session: id(message, "session")?,
                id: id(message, "id")?,
                payload: desktop_payload(message)?,
            },
            "answer" => Self::Answer {
                session: id(message, "session")?,
                id: id(message, "id")?,
                answer: answer(message)?,
            },
            "open" => Self::Open {
                id: id(message, "id")?,
                cwd: cwd(message)?,
                launch: launch(message)?,
                resume: resume(message)?,
            },
            "restart" => Self::Restart {
                session: id(message, "session")?,
                cwd: cwd(message)?,
                launch: launch(message)?,
                resume: resume(message)?,
            },
            "browse" => Self::Browse {
                id: id(message, "id")?,
                path: match message.get("path").filter(|path| !path.is_null()) {
                    None => String::new(),
                    Some(Value::String(path)) if path.len() <= PATH_LIMIT => path.clone(),
                    Some(_) => {
                        return Err(format!("path must be text of up to {PATH_LIMIT} bytes"));
                    }
                },
            },
            "close" => Self::Close {
                session: id(message, "session")?,
                undo: match message.get("undo").filter(|undo| !undo.is_null()) {
                    None => None,
                    Some(undo) => Some(
                        undo.as_u64()
                            .filter(|secs| (1..=MAX_UNDO_SECS).contains(secs))
                            .ok_or(format!(
                                "undo must be a whole number of seconds from 1 to {MAX_UNDO_SECS}"
                            ))?,
                    ),
                },
            },
            "host" if message.get("enabled").is_none() => Self::Host { setting: None },
            "host" => Self::Host {
                setting: Some(HostSetting::parse(message)?),
            },
            "pair" => Self::Pair {
                id: id(message, "id")?,
                reach: match message["reach"].as_str() {
                    Some(reach) if !reach.trim().is_empty() && reach.len() <= ID_LIMIT => {
                        reach.trim().to_string()
                    }
                    _ => return Err(format!("reach must be text of 1 to {ID_LIMIT} bytes")),
                },
            },
            "devices" => Self::Devices,
            "revoke" => Self::Revoke {
                key: id(message, "key")?,
            },
            "confirm" | "deny" => Self::Decide {
                key: id(message, "key")?,
                confirmed: kind == "confirm",
            },
            "tailnet" => Self::Tailnet {
                enabled: match message.get("enabled").filter(|on| !on.is_null()) {
                    None => None,
                    Some(on) => Some(on.as_bool().ok_or("enabled must be true or false")?),
                },
            },
            "web" => Self::Web {
                enabled: match message.get("enabled").filter(|on| !on.is_null()) {
                    None => None,
                    Some(on) => Some(on.as_bool().ok_or("enabled must be true or false")?),
                },
                port: match message.get("port").filter(|port| !port.is_null()) {
                    None => None,
                    Some(port) => Some(
                        port.as_u64()
                            .and_then(|port| u16::try_from(port).ok())
                            .filter(|port| *port > 0)
                            .ok_or("port must be a number from 1 to 65535")?,
                    ),
                },
            },
            "make_host" => Self::MakeHost {
                machines: machine_entries(message)?,
            },
            "machines" => Self::Machines,
            "put_machines" => Self::PutMachines {
                machines: machine_entries(message)?,
            },
            "step_down" => Self::StepDown {
                host: match message["host"].as_str() {
                    Some(host) if !host.trim().is_empty() && host.len() <= ID_LIMIT => {
                        host.trim().to_string()
                    }
                    _ => return Err(format!("host must be text of 1 to {ID_LIMIT} bytes")),
                },
            },
            "notify" => Self::Notify {
                ntfy: match message.get("ntfy") {
                    None => None,
                    Some(Value::Null) => Some(None),
                    Some(ntfy) if ntfy.is_object() => Some(Some(NtfySetting::parse(ntfy)?)),
                    Some(_) => return Err("ntfy must be an object or null".into()),
                },
            },
            "notify_test" => Self::NotifyTest {
                channel: NotifyChannel::parse(message["channel"].as_str())
                    .ok_or("channel must be \"push\" or \"ntfy\"")?,
            },
            "secret" => Self::Secret {
                session: id(message, "session")?,
                token: id(message, "token")?,
                id: id(message, "id")?,
                request: secret_object(message, "request")?,
            },
            "secret_answer" => Self::SecretAnswer {
                session: id(message, "session")?,
                id: id(message, "id")?,
                answer: secret_object(message, "answer")?,
                by: match message.get("by").filter(|by| !by.is_null()) {
                    None => None,
                    Some(by) => match by.as_str() {
                        Some(by) if by.len() <= ID_LIMIT => Some(by.to_string()),
                        _ => return Err(format!("by must be text of at most {ID_LIMIT} bytes")),
                    },
                },
            },
            other => return Err(format!("unknown message type {other:?}")),
        })
    }
}

/// `message[field]`: a JSON object of at most [`SECRET_LIMIT`] bytes. Its
/// size is counted as it serializes, never written out, so no copy of an
/// answer is left behind to wipe.
fn secret_object(message: &Value, field: &str) -> Result<Value, String> {
    /// Counts what is written, refusing past [`SECRET_LIMIT`].
    struct Counted(usize);
    impl std::io::Write for Counted {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 += bytes.len();
            if self.0 > SECRET_LIMIT {
                return Err(std::io::Error::other("too long"));
            }
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let object = message
        .get(field)
        .filter(|object| object.is_object())
        .ok_or(format!("{field} must be a JSON object"))?;
    if serde_json::to_writer(Counted(0), object).is_err() {
        return Err(format!("{field} must be at most {SECRET_LIMIT} bytes"));
    }
    Ok(object.clone())
}

/// `GENTLE_SHELL_SERVER_SECRET`'s value read back: the session and the
/// token (after the last `:`; a token is hex); `None` when it isn't
/// `<session>:<token>`, both non-empty.
pub fn server_secret(value: &str) -> Option<(&str, &str)> {
    let (session, token) = value.rsplit_once(':')?;
    (!session.is_empty() && !token.is_empty()).then_some((session, token))
}

/// Whether `answer`, a client's to a `secret`, is that client declining
/// rather than an answer: an `{"error"}` of any kind but `bad_request`
/// (it is busy, has no tab for the session, its dialog went). A
/// `bad_request` is about the request, the same for every client.
pub fn declines(answer: &Value) -> bool {
    answer
        .get("error")
        .is_some_and(|error| error["kind"] != "bad_request")
}

/// `secret`, from a `gentle-secret` command to its server.
pub fn secret_ask(session: &str, token: &str, id: &str, request: &Value) -> Value {
    json!({"type": "secret", "session": session, "token": token, "id": id, "request": request})
}

/// `secret`, from a server to an attachment that takes secrets.
pub fn secret(session: &str, id: &str, request: &Value) -> Value {
    json!({"type": "secret", "session": session, "id": id, "request": request})
}

/// `secret_answer`: `answer` to secret `id`.
pub fn secret_answer(session: &str, id: &str, answer: &Value) -> Value {
    json!({"type": "secret_answer", "session": session, "id": id, "answer": answer})
}

/// `secret_answer` from a client on the server's machine that names
/// itself: `by` is what the session's other clients are told answered.
pub fn secret_answer_by(session: &str, id: &str, answer: &Value, by: &str) -> Value {
    let mut message = secret_answer(session, id, answer);
    message["by"] = json!(by);
    message
}

/// What the app on the server's machine names itself in `secret_answer`,
/// and what a server says of a client there that names nothing.
pub const BY_THIS_COMPUTER: &str = "this computer";

/// What the phone's web client names itself in `secret_answer`.
pub const BY_PHONE: &str = "Phone";

/// The most characters of who answered a secret ([`answer_label`]).
pub const ANSWER_LABEL_LIMIT: usize = 40;

/// `secret_answered`: secret `id` was answered, by the client `by` names
/// ([`answer_label`]); never the answer.
pub fn secret_answered(session: &str, id: &str, by: &str) -> Value {
    json!({"type": "secret_answered", "session": session, "id": id, "by": by})
}

/// Who answered a secret, as shown: `name` without control, bidi or
/// invisible characters, its spaces collapsed and trimmed, at most
/// [`ANSWER_LABEL_LIMIT`] characters. Empty when nothing is left.
pub fn answer_label(name: &str) -> String {
    let plain: String = name
        .chars()
        .filter(|c| c.is_whitespace() || !hidden(*c))
        .collect();
    let joined = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    let cut: String = joined.chars().take(ANSWER_LABEL_LIMIT).collect();
    cut.trim_end().to_string()
}

/// A character that shows as nothing, or as something else: controls,
/// bidi marks, embeddings and isolates, zero-width and other invisible
/// characters (as `gentle_core::secret` spells them out).
fn hidden(c: char) -> bool {
    let code = c as u32;
    c.is_control()
        || matches!(code, 0x061c | 0x200e | 0x200f)
        || (0x202a..=0x202e).contains(&code)
        || (0x2066..=0x2069).contains(&code)
        || (0x200b..=0x200d).contains(&code)
        || matches!(
            code,
            0x00ad
                | 0x034f
                | 0x115f
                | 0x1160
                | 0x17b4
                | 0x17b5
                | 0x180e
                | 0x2060
                | 0x3164
                | 0xfeff
                | 0xffa0
        )
        || (0x2061..=0x2064).contains(&code)
        || (0xfff9..=0xfffb).contains(&code)
        || (0xe0000..=0xe007f).contains(&code)
}

/// `secret_answer` a server makes itself, when nobody can answer: the
/// `{"error":{"kind","message"}}` `gentle-secret` prints.
pub fn secret_failed(session: &str, id: &str, kind: &str, message: &str) -> Value {
    let answer = json!({"error": {"kind": kind, "message": message}});
    secret_answer(session, id, &answer)
}

/// `secret_gone`: secret `id` needs no answer any more.
pub fn secret_gone(session: &str, id: &str) -> Value {
    json!({"type": "secret_gone", "session": session, "id": id})
}

/// `secrets_refused`: the server attached this client to `session` without
/// the secrets it offered to take, for `reason`.
pub fn secrets_refused(session: &str, reason: &str) -> Value {
    json!({"type": "secrets_refused", "session": session, "reason": reason})
}

/// `message[field]` as an id: a string of 1 to [`ID_LIMIT`] bytes.
fn id(message: &Value, field: &str) -> Result<String, String> {
    match message[field].as_str() {
        Some(id) if !id.is_empty() && id.len() <= ID_LIMIT => Ok(id.to_string()),
        _ => Err(format!("{field} must be text of 1 to {ID_LIMIT} bytes")),
    }
}

/// `message`'s `machines`: up to [`MACHINES_LIMIT`] machines as the app
/// saves them, each with `name` and `fingerprint` (text of 1 to
/// [`ID_LIMIT`] bytes), `host` (text of up to that) and `port` (0 to
/// 65535), and only those.
fn machine_entries(message: &Value) -> Result<Vec<Value>, String> {
    let list = message["machines"]
        .as_array()
        .filter(|list| list.len() <= MACHINES_LIMIT)
        .ok_or(format!(
            "machines must be a list of up to {MACHINES_LIMIT} machines"
        ))?;
    list.iter()
        .map(|entry| {
            let text = |field: &str, empty: bool| match entry[field].as_str() {
                Some(text) if (empty || !text.is_empty()) && text.len() <= ID_LIMIT => {
                    Ok(text.to_string())
                }
                _ => Err(format!(
                    "a machine's {field} must be text of up to {ID_LIMIT} bytes"
                )),
            };
            let port = entry["port"]
                .as_u64()
                .and_then(|port| u16::try_from(port).ok())
                .ok_or("a machine's port must be a number from 0 to 65535")?;
            Ok(json!({
                "name": text("name", false)?,
                "host": text("host", true)?,
                "port": port,
                "fingerprint": text("fingerprint", false)?,
            }))
        })
        .collect()
}

/// `message`'s `cwd`: a folder of 1 to [`PATH_LIMIT`] bytes.
fn cwd(message: &Value) -> Result<String, String> {
    match message["cwd"].as_str() {
        Some(cwd) if !cwd.trim().is_empty() && cwd.len() <= PATH_LIMIT => Ok(cwd.to_string()),
        _ => Err(format!("cwd must be a folder of 1 to {PATH_LIMIT} bytes")),
    }
}

/// `message`'s `launch`, when it has one.
fn launch(message: &Value) -> Result<Option<Launch>, String> {
    match message.get("launch").filter(|launch| !launch.is_null()) {
        None => Ok(None),
        Some(launch) => Launch::parse(launch).map(Some),
    }
}

/// `message`'s `resume`, a conversation file, when it has one.
fn resume(message: &Value) -> Result<Option<String>, String> {
    match message.get("resume").filter(|resume| !resume.is_null()) {
        None => Ok(None),
        Some(Value::String(file)) if !file.is_empty() && file.len() <= PATH_LIMIT => {
            Ok(Some(file.clone()))
        }
        Some(_) => Err(format!("resume must be a file of 1 to {PATH_LIMIT} bytes")),
    }
}

/// A `desktop` message's payload: a JSON object of at most
/// [`MAX_REQUEST_BYTES`] whose `requestId` leaves room for the host's tag.
fn desktop_payload(message: &Value) -> Result<String, String> {
    let payload = message["payload"]
        .as_str()
        .ok_or("a desktop request needs a payload")?;
    if payload.len() > MAX_REQUEST_BYTES {
        return Err(format!(
            "a desktop payload must be at most {MAX_REQUEST_BYTES} bytes"
        ));
    }
    let document: Value = serde_json::from_str(payload)
        .map_err(|_| "a desktop payload must be a JSON object".to_string())?;
    match document["requestId"].as_str() {
        Some(id) if !id.is_empty() && id.len() <= DESKTOP_ID_LIMIT => Ok(payload.to_string()),
        _ => Err(format!(
            "a desktop payload's requestId must be text of 1 to {DESKTOP_ID_LIMIT} bytes"
        )),
    }
}

/// The longest `requestId` a device's Desktop request may carry: the host's
/// tag goes before it, within the server's 128.
const DESKTOP_ID_LIMIT: usize = 64;

/// A mark for one run of a host, to put before its session ids: a device
/// still following a session from before the host restarted never takes a
/// new session that got the same number for it. The clock, in hex.
pub fn run_id() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    format!("{:x}", now.as_nanos() & 0xffff_ffff_ffff)
}

/// What a host puts before the `requestId` of the Desktop requests it
/// relays: its window's own requests never start so, which is how a window
/// sharing the backend tells them apart
/// ([`crate::desktop_rpc::is_relayed_request`]).
pub const RELAYED_REQUEST: &str = crate::desktop_rpc::RELAYED_REQUEST;

/// The prompt that sends attachment `tag`'s Desktop `payload` (checked by
/// [`DeviceMessage::parse`]) to the backend, its `requestId` tagged.
pub fn desktop_command(payload: &str, tag: u64) -> Result<Value, String> {
    let mut document: Map<String, Value> = serde_json::from_str(payload)
        .map_err(|_| "a desktop payload must be a JSON object".to_string())?;
    let request = document
        .get("requestId")
        .and_then(Value::as_str)
        .ok_or("a desktop payload needs a requestId")?;
    let tagged = format!("{RELAYED_REQUEST}{tag}-{request}");
    document.insert("requestId".into(), Value::String(tagged));
    Ok(json!({
        "type": "prompt",
        "message": format!("{PROMPT_COMMAND} {}", Value::Object(document)),
    }))
}

/// What attachment `tag` gets of the backend's `record`: a Desktop widget
/// that answers one of its own requests, with the `requestId` as it sent
/// it; nothing for one answering anyone else's; anything else as it is.
pub fn desktop_record(mut record: Value, tag: u64) -> Option<Value> {
    let widget = record["type"] == "extension_ui_request"
        && record["method"] == "setWidget"
        && record["widgetKey"] == crate::desktop_rpc::WIDGET_KEY;
    let line = match &record["widgetLines"] {
        Value::Array(lines) if widget && lines.len() == 1 => lines[0].as_str(),
        _ => None,
    };
    let Some(line) = line else {
        return Some(record);
    };
    let Ok(Value::Object(mut document)) = serde_json::from_str::<Value>(line) else {
        return Some(record);
    };
    // Events carry no requestId: every client follows them.
    let Some(request) = document.get("requestId") else {
        return Some(record);
    };
    let mine = format!("{RELAYED_REQUEST}{tag}-");
    let restored = request.as_str()?.strip_prefix(&mine)?.to_string();
    document.insert("requestId".into(), Value::String(restored));
    record["widgetLines"] = json!([Value::Object(document).to_string()]);
    Some(record)
}

/// `command` as attachment `tag` sends it: a generative UI event gets
/// `"reply": "relay-<tag>-"`, which the extension puts back in its outcome,
/// so only this attachment gets that outcome ([`ui_outcome_record`]).
/// Anything else goes as it is; an event that isn't a JSON object is
/// refused.
pub fn tagged_command(mut command: Value, tag: u64) -> Result<Value, String> {
    let Some(message) = command["message"].as_str() else {
        return Ok(command);
    };
    let Some(event) = message.trim_start().strip_prefix(UI_EVENT_COMMAND) else {
        return Ok(command);
    };
    let mut event: Map<String, Value> = serde_json::from_str(event.trim())
        .map_err(|_| "an Agent UI event must be a JSON object".to_string())?;
    event.insert(
        "reply".into(),
        Value::String(format!("{RELAYED_REQUEST}{tag}-")),
    );
    command["message"] = json!(format!("{UI_EVENT_COMMAND} {}", Value::Object(event)));
    Ok(command)
}

/// What attachment `tag` gets of the backend's `record`: the outcome of one
/// of its own generative UI events, without the `reply` tag; nothing for
/// one sent by another attachment; anything else as it is.
pub fn ui_outcome_record(mut record: Value, tag: u64) -> Option<Value> {
    let widget = record["type"] == "extension_ui_request"
        && record["method"] == "setWidget"
        && record["widgetKey"] == UI_OUTCOME_WIDGET;
    let line = match &record["widgetLines"] {
        Value::Array(lines) if widget && lines.len() == 1 => lines[0].as_str(),
        _ => None,
    };
    let Some(line) = line else {
        return Some(record);
    };
    let Ok(Value::Object(mut outcome)) = serde_json::from_str::<Value>(line) else {
        return Some(record);
    };
    let Some(reply) = outcome.remove("reply") else {
        return Some(record);
    };
    if reply.as_str() != Some(format!("{RELAYED_REQUEST}{tag}-").as_str()) {
        return None;
    }
    record["widgetLines"] = json!([Value::Object(outcome).to_string()]);
    Some(record)
}

fn command(command: &Value) -> Result<Value, String> {
    let Some(object) = command.as_object() else {
        return Err("a request needs a command object".into());
    };
    match object.get("type").and_then(Value::as_str) {
        None | Some("") => return Err("a command needs a type".into()),
        Some(kind) if starts_with(kind, "extension_ui_response") => {
            return Err("questions are answered with an answer message".into());
        }
        Some(_) => {}
    }
    match object.get("message") {
        None => {}
        Some(Value::String(text)) => {
            // Its answers reach only the attachment that asked when it
            // comes as `desktop`, which tags it.
            if starts_with(text, PROMPT_COMMAND) {
                return Err("Desktop channel requests are sent as desktop messages".into());
            }
        }
        Some(_) => return Err("a command's message must be text".into()),
    }
    let mut object: Map<String, Value> = object.clone();
    // The host numbers it.
    object.remove("id");
    Ok(Value::Object(object))
}

/// Whether `text` starts with `prefix`, in any case and after any leading
/// whitespace or byte order marks.
fn starts_with(text: &str, prefix: &str) -> bool {
    let text = text.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    text.get(..prefix.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
}

fn answer(message: &Value) -> Result<UiAnswer, String> {
    let field = |name| message.get(name).filter(|value| !value.is_null());
    match (field("value"), field("confirmed"), field("cancelled")) {
        (Some(Value::String(value)), None, None) => Ok(UiAnswer::Value(value.clone())),
        (None, Some(Value::Bool(confirmed)), None) => Ok(UiAnswer::Confirmed(*confirmed)),
        (None, None, Some(Value::Bool(true))) => Ok(UiAnswer::Cancelled),
        _ => Err(
            "an answer needs one of value (text), confirmed (true or false) or cancelled (true)"
                .into(),
        ),
    }
}

/// What a session's agent is doing, as a host reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Activity {
    /// A run is going.
    Working,
    /// Nothing is running and nothing is asked.
    Idle,
    /// A question (confirm, select, input) or a `gentle-secret` request
    /// waits for someone.
    Waiting,
    /// The agent stopped on its own, with a failure.
    Error,
}

impl Activity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Working => "working",
            Self::Idle => "idle",
            Self::Waiting => "waiting",
            Self::Error => "error",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        [Self::Working, Self::Idle, Self::Waiting, Self::Error]
            .into_iter()
            .find(|state| state.as_str() == text)
    }
}

/// One entry of `sessions`. `cwd`, `activity`, `since` and `error` are
/// optional on the wire.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionInfo {
    pub id: String,
    pub title: String,
    pub cwd: Option<String>,
    pub activity: Option<Activity>,
    /// Unix milliseconds `activity` began.
    pub since: Option<u64>,
    /// Why the agent stopped, for [`Activity::Error`].
    pub error: Option<String>,
    /// The server brought it back after a restart and it hasn't run since:
    /// its conversation is there, what was running then was interrupted.
    pub restored: bool,
    /// A client closed it with `undo`: its agent still runs, out of every
    /// list a person sees, until attaching undoes the close or it stops.
    pub closed: bool,
}

impl SessionInfo {
    /// A session known only by its id and title.
    pub fn named(id: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            cwd: None,
            activity: None,
            since: None,
            error: None,
            restored: false,
            closed: false,
        }
    }

    fn to_json(&self) -> Value {
        let mut entry = json!({"id": self.id, "title": self.title});
        if let Some(cwd) = &self.cwd {
            entry["cwd"] = json!(cwd);
        }
        if let Some(activity) = self.activity {
            entry["state"] = json!(activity.as_str());
        }
        if let Some(since) = self.since {
            entry["since"] = json!(since);
        }
        if let Some(error) = &self.error {
            entry["error"] = json!(error);
        }
        if self.restored {
            entry["restored"] = json!(true);
        }
        if self.closed {
            entry["closed"] = json!(true);
        }
        entry
    }
}

/// `sessions`: each session's id and title, and what a host tracks of it.
pub fn sessions(list: &[SessionInfo]) -> Value {
    let list: Vec<Value> = list.iter().map(SessionInfo::to_json).collect();
    json!({"type": "sessions", "sessions": list})
}

/// A `sessions` message's entries; those without a text id and title are
/// skipped, and an unknown `state` is read as none.
pub fn parse_sessions(message: &Value) -> Vec<SessionInfo> {
    let text = |entry: &Value, field: &str| entry[field].as_str().map(str::to_string);
    message["sessions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            Some(SessionInfo {
                id: text(entry, "id")?,
                title: text(entry, "title")?,
                cwd: text(entry, "cwd"),
                activity: entry["state"].as_str().and_then(Activity::parse),
                since: entry["since"].as_u64(),
                error: text(entry, "error"),
                restored: entry["restored"] == true,
                closed: entry["closed"] == true,
            })
        })
        .collect()
}

/// `opened`: the session a device's `open` (its `id`) started.
pub fn opened(id: &str, session: &str) -> Value {
    json!({"type": "opened", "id": id, "session": session})
}

/// `open`, from a device: a new session in the host's folder `cwd`, which
/// the host answers `opened` under `id`.
pub fn open(id: &str, cwd: &str) -> Value {
    json!({"type": "open", "id": id, "cwd": cwd})
}

/// `open` to a server on the client's own machine, started by `launch` and
/// resuming the conversation in `resume`.
pub fn open_with(id: &str, cwd: &str, launch: &Launch, resume: Option<&str>) -> Value {
    json!({"type": "open", "id": id, "cwd": cwd, "launch": launch.to_json(), "resume": resume})
}

/// `restart`, to a server: start session `session`'s agent again, in `cwd`.
pub fn restart(session: &str, cwd: &str, launch: Option<&Launch>, resume: Option<&str>) -> Value {
    json!({"type": "restart", "session": session, "cwd": cwd,
        "launch": launch.map(Launch::to_json), "resume": resume})
}

/// `close`, from a device: stop the session's agent.
pub fn close(session: &str) -> Value {
    json!({"type": "close", "session": session})
}

/// `close` to a server that keeps the agent running, hidden, for `secs`,
/// so attaching to it meanwhile undoes the close.
pub fn close_undoable(session: &str, secs: u64) -> Value {
    json!({"type": "close", "session": session, "undo": secs})
}

/// `host`, to a server: set its pairing host, or with `None` ask how it
/// stands.
pub fn host(setting: Option<&HostSetting>) -> Value {
    match setting {
        Some(setting) => {
            let mut message = setting.to_json();
            message["type"] = json!("host");
            message
        }
        None => json!({"type": "host"}),
    }
}

/// `pair`, to a server: a one-time code for devices that dial `reach`.
pub fn pair(id: &str, reach: &str) -> Value {
    json!({"type": "pair", "id": id, "reach": reach})
}

/// `revoke`, to a server: forget the paired device with this key.
pub fn revoke(key: &str) -> Value {
    json!({"type": "revoke", "key": key})
}

/// `confirm`, to a server: admit the device with this key asking to pair.
pub fn confirm(key: &str) -> Value {
    json!({"type": "confirm", "key": key})
}

/// `deny`, to a server: refuse the device with this key asking to pair.
pub fn deny(key: &str) -> Value {
    json!({"type": "deny", "key": key})
}

/// `hosting`, from a server.
pub fn hosting(status: &Hosting) -> Value {
    let mut message = status.setting.to_json();
    message["type"] = json!("hosting");
    message["listening"] = json!(status.listening.map(|address| address.to_string()));
    message["error"] = json!(status.error);
    message["request"] = json!(status.request.as_ref().map(|request| json!({
        "name": request.name, "key": request.key, "code": request.code
    })));
    let tailnet = status.tailnet.as_ref();
    message["tailnet"] = json!(tailnet.and_then(|tailnet| tailnet.address.as_ref()));
    message["tailnetOn"] = json!(tailnet.is_some());
    message["tailnetError"] = json!(tailnet.and_then(|tailnet| tailnet.error.as_ref()));
    message
}

/// A `hosting` message read back; a `request` missing any of its fields
/// is none.
pub fn parse_hosting(message: &Value) -> Option<Hosting> {
    let request = &message["request"];
    let text = |field: &str| request[field].as_str().map(str::to_string);
    Some(Hosting {
        setting: HostSetting::parse(message).ok()?,
        listening: message["listening"].as_str().and_then(|a| a.parse().ok()),
        error: message["error"].as_str().map(str::to_string),
        request: (|| {
            Some(super::PairingRequest {
                name: text("name")?,
                key: text("key")?,
                code: text("code")?,
            })
        })(),
        // A server from before the switch names only its address.
        tailnet: (message["tailnetOn"] == true || message["tailnet"].is_string()).then(|| {
            TailnetStatus {
                address: message["tailnet"].as_str().map(str::to_string),
                error: message["tailnetError"].as_str().map(str::to_string),
            }
        }),
    })
}

/// `tailnet`, to a server: switch its tailnet listener on or off, or with
/// `None` ask how it stands.
pub fn tailnet(enabled: Option<bool>) -> Value {
    match enabled {
        Some(enabled) => json!({"type": "tailnet", "enabled": enabled}),
        None => json!({"type": "tailnet"}),
    }
}

/// `web`, to a server: switch phone access on or off, or with `None` ask
/// how it stands.
pub fn web(enabled: Option<bool>) -> Value {
    match enabled {
        Some(enabled) => json!({"type": "web", "enabled": enabled}),
        None => json!({"type": "web"}),
    }
}

/// `notify`, to a server: how its notification channels stand.
pub fn notify() -> Value {
    json!({"type": "notify"})
}

/// `notify`, to a server: send through ntfy as `ntfy` says, or with `None`
/// no longer.
pub fn set_ntfy(ntfy: Option<&NtfySetting>) -> Value {
    json!({"type": "notify", "ntfy": ntfy.map(NtfySetting::to_json)})
}

/// `notify_test`, to a server: send a test through `channel`.
pub fn notify_test(channel: NotifyChannel) -> Value {
    json!({"type": "notify_test", "channel": channel.as_str()})
}

/// `notify`, from a server.
pub fn notify_status(status: &NotifyStatus) -> Value {
    json!({
        "type": "notify",
        "ntfy": status.ntfy.as_ref().map(|ntfy| json!({"url": ntfy.url, "tokenSet": ntfy.token_set})),
        "pushPhones": status.push_phones,
    })
}

/// A `notify` message read back.
pub fn parse_notify_status(message: &Value) -> Option<NotifyStatus> {
    let ntfy = &message["ntfy"];
    Some(NotifyStatus {
        ntfy: match ntfy {
            Value::Null => None,
            ntfy => Some(NtfyStatus {
                url: ntfy["url"].as_str()?.to_string(),
                token_set: ntfy["tokenSet"] == true,
            }),
        },
        push_phones: usize::try_from(message["pushPhones"].as_u64()?).ok()?,
    })
}

/// `notify_tested`, from a server: whether the test through `channel` went,
/// and why not.
pub fn notify_tested(channel: NotifyChannel, outcome: &Result<(), String>) -> Value {
    json!({
        "type": "notify_tested",
        "channel": channel.as_str(),
        "ok": outcome.is_ok(),
        "error": outcome.as_ref().err(),
    })
}

/// A `notify_tested` message read back.
pub fn parse_notify_tested(message: &Value) -> Option<(NotifyChannel, Result<(), String>)> {
    let channel = NotifyChannel::parse(message["channel"].as_str())?;
    let outcome = match message["ok"].as_bool()? {
        true => Ok(()),
        false => Err(message["error"].as_str().unwrap_or_default().to_string()),
    };
    Some((channel, outcome))
}

/// `make_host`, to a server: keep `machines` as the host.
pub fn make_host(machines: &[Value]) -> Value {
    json!({"type": "make_host", "machines": machines})
}

/// `machines`, to a server: its machine list.
pub fn machines() -> Value {
    json!({"type": "machines"})
}

/// `put_machines`, to the host: replace its machine list.
pub fn put_machines(machines: &[Value]) -> Value {
    json!({"type": "put_machines", "machines": machines})
}

/// `step_down`, to the host: the machine at `host` is the host now.
pub fn step_down(host: &str) -> Value {
    json!({"type": "step_down", "host": host})
}

/// `machines`, from a server.
pub fn machine_list(list: &MachineList) -> Value {
    json!({"type": "machines", "host": list.host, "hostMoved": list.moved,
        "machines": list.machines})
}

/// A `machines` message read back; `None` when it doesn't say whether the
/// server is the host.
pub fn parse_machine_list(message: &Value) -> Option<MachineList> {
    Some(MachineList {
        host: message["host"].as_bool()?,
        moved: message["hostMoved"].as_str().map(str::to_string),
        machines: message["machines"].as_array().cloned().unwrap_or_default(),
    })
}

/// `pairing`, from a server: the link for `pair` `id`.
pub fn pairing(id: &str, link: &str) -> Value {
    json!({"type": "pairing", "id": id, "link": link})
}

/// `devices`, from a server: its paired devices, oldest first.
pub fn devices(list: &[super::Device]) -> Value {
    json!({"type": "devices", "devices": list})
}

/// A `devices` message read back; entries that can't be read are skipped.
pub fn parse_devices(message: &Value) -> Vec<super::Device> {
    message["devices"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|device| serde_json::from_value(device.clone()).ok())
        .collect()
}

/// `browse`, from a device: list the host's folder `path` (empty or `~`:
/// the home), which the host answers `folder` under `id`.
pub fn browse(id: &str, path: &str) -> Value {
    json!({"type": "browse", "id": id, "path": path})
}

/// One entry of a `folder`: its name, whether it is a folder (links
/// followed) and, for a folder, whether it holds a git repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderEntry {
    pub name: String,
    pub dir: bool,
    pub repo: bool,
}

/// `folder`: what `browse` `id` found in `path`.
pub fn folder(id: &str, path: &str, entries: &[FolderEntry]) -> Value {
    let entries: Vec<Value> = entries
        .iter()
        .take(FOLDER_LIMIT)
        .map(|e| json!({"name": e.name, "dir": e.dir, "repo": e.repo}))
        .collect();
    json!({"type": "folder", "id": id, "path": path, "entries": entries})
}

/// `cwd` as typed, with `~` as `home`, when it is a folder: its absolute
/// path (without Windows' `\\?\` prefix, which tools started there may not
/// take); why not, otherwise.
pub fn resolve_folder(cwd: &str, home: Option<&Path>) -> Result<PathBuf, String> {
    let cwd = cwd.trim();
    let path = match (cwd.strip_prefix('~'), home) {
        (Some(rest), Some(home)) if rest.is_empty() || rest.starts_with(['/', '\\']) => {
            home.join(rest.trim_start_matches(['/', '\\']))
        }
        _ => PathBuf::from(cwd),
    };
    if !path.is_absolute() {
        return Err(format!(
            "{cwd} is not an absolute folder (start it with / or ~)"
        ));
    }
    match dunce::canonicalize(&path) {
        Ok(path) if path.is_dir() => Ok(path),
        Ok(_) => Err(format!("{cwd} is not a folder")),
        Err(error) => Err(format!("{cwd}: {error}")),
    }
}

/// What `browse` answers for `path` (empty is `home`): the folder's
/// absolute path with `/` between its parts, and its entries, at most
/// [`FOLDER_LIMIT`], links followed, folders holding a `.git` marked as
/// repositories.
pub fn read_folder(path: &str, home: Option<&Path>) -> Result<(String, Vec<FolderEntry>), String> {
    let path = if path.trim().is_empty() { "~" } else { path };
    let dir = resolve_folder(path, home)?;
    let entries = std::fs::read_dir(&dir)
        .map_err(|error| format!("{}: {error}", dir.display()))?
        .flatten()
        .take(FOLDER_LIMIT)
        .map(|item| {
            let at = item.path();
            let dir = at.is_dir();
            FolderEntry {
                name: item.file_name().to_string_lossy().into_owned(),
                dir,
                repo: dir && at.join(".git").exists(),
            }
        })
        .collect();
    let shown = dir.to_string_lossy();
    let shown = if cfg!(windows) {
        shown.replace('\\', "/")
    } else {
        shown.into_owned()
    };
    Ok((shown, entries))
}

/// A `folder` message's path and entries; entries without a name are
/// skipped. `None` when it has no path.
pub fn parse_folder(message: &Value) -> Option<(String, Vec<FolderEntry>)> {
    let path = message["path"].as_str()?.to_string();
    let entries = message["entries"]
        .as_array()
        .into_iter()
        .flatten()
        .take(FOLDER_LIMIT)
        .filter_map(|e| {
            Some(FolderEntry {
                name: e["name"].as_str().filter(|n| !n.is_empty())?.to_string(),
                dir: e["dir"].as_bool().unwrap_or(false),
                repo: e["repo"].as_bool().unwrap_or(false),
            })
        })
        .collect();
    Some((path, entries))
}

/// `snapshot` of `session`; `pid`, the agent's process id, only for a
/// client on the server's own machine.
pub fn snapshot(
    session: &str,
    messages: Value,
    state: Value,
    questions: Vec<Value>,
    pid: Option<u32>,
) -> Value {
    let mut snapshot = json!({"type": "snapshot", "session": session, "messages": messages,
        "state": state, "questions": questions});
    if let Some(pid) = pid {
        snapshot["pid"] = json!(pid);
    }
    snapshot
}

/// The agent's process id a `snapshot` names, if it names one.
pub fn snapshot_pid(snapshot: &Value) -> Option<u32> {
    snapshot["pid"]
        .as_u64()
        .and_then(|pid| u32::try_from(pid).ok())
}

pub fn event(session: &str, record: Value) -> Value {
    json!({"type": "event", "session": session, "record": record})
}

/// `response` for the device's request `id`: the backend's `record`, with
/// that id in place of the host's.
pub fn response(session: &str, id: &str, mut record: Value) -> Value {
    record["id"] = json!(id);
    json!({"type": "response", "session": session, "id": id, "record": record})
}

pub fn resolved(session: &str, id: &str) -> Value {
    json!({"type": "resolved", "session": session, "id": id})
}

pub fn detached(session: &str, reason: &str) -> Value {
    json!({"type": "detached", "session": session, "reason": reason})
}

pub fn refused(reason: &str) -> Value {
    json!({"type": "refused", "reason": reason})
}

/// `attach`, from a device.
pub fn attach(session: &str) -> Value {
    json!({"type": "attach", "session": session})
}

/// `attach` from a client on the server's machine that shows the session's
/// `gentle-secret` requests.
pub fn attach_taking_secrets(session: &str) -> Value {
    json!({"type": "attach", "session": session, "secrets": true})
}

/// `detach`, from a device.
pub fn detach(session: &str) -> Value {
    json!({"type": "detach", "session": session})
}

/// `request`, from a device: `command` under the device's `id`.
pub fn request(session: &str, id: &str, command: Value) -> Value {
    json!({"type": "request", "session": session, "id": id, "command": command})
}

/// `desktop`, from a device: the Desktop request `payload` under the
/// device's `id`.
pub fn desktop(session: &str, id: &str, payload: &str) -> Value {
    json!({"type": "desktop", "session": session, "id": id, "payload": payload})
}

/// `answer`, from a device, to the question `id`.
pub fn answer_to(session: &str, id: &str, answer: &UiAnswer) -> Value {
    let mut message = json!({"type": "answer", "session": session, "id": id});
    match answer {
        UiAnswer::Value(value) => message["value"] = json!(value),
        UiAnswer::Confirmed(confirmed) => message["confirmed"] = json!(confirmed),
        UiAnswer::Cancelled => message["cancelled"] = json!(true),
    }
    message
}

/// `error` for the device's `message`, refused for `reason`; it carries the
/// message's `session` and `id` when they are text.
pub fn error(message: &Value, reason: &str) -> Value {
    let mut error = json!({"type": "error", "message": reason});
    for field in ["session", "id"] {
        if let Some(text) = message.get(field).filter(|value| value.is_string()) {
            error[field] = text.clone();
        }
    }
    error
}

/// [`error`] with a `kind`: a refused `secret`, which its `gentle-secret`
/// command prints as `{"error":{"kind",…}}` (`no_session`, `bad_request`).
pub fn error_with_kind(message: &Value, kind: &str, reason: &str) -> Value {
    let mut error = error(message, reason);
    error["kind"] = json!(kind);
    error
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosting_carries_the_device_asking_and_the_tailnet_address() {
        let status = Hosting {
            setting: HostSetting {
                enabled: true,
                address: "0.0.0.0".parse().unwrap(),
                port: 47470,
            },
            listening: Some("0.0.0.0:47470".parse().unwrap()),
            error: None,
            request: Some(super::super::PairingRequest {
                name: "Phone".into(),
                key: "key".into(),
                code: "123 456".into(),
            }),
            tailnet: Some(TailnetStatus {
                address: Some("tailscale://box.tail1234.ts.net:47471".into()),
                error: None,
            }),
        };
        let sent = hosting(&status);
        assert_eq!(
            sent["request"],
            json!({"name": "Phone", "key": "key", "code": "123 456"})
        );
        assert_eq!(sent["tailnet"], "tailscale://box.tail1234.ts.net:47471");
        assert_eq!(parse_hosting(&sent), Some(status.clone()));

        let quiet = Hosting {
            request: None,
            tailnet: None,
            ..status
        };
        let sent = hosting(&quiet);
        assert_eq!(
            (&sent["request"], &sent["tailnet"]),
            (&json!(null), &json!(null))
        );
        assert_eq!(parse_hosting(&sent), Some(quiet));
    }

    #[test]
    fn the_owner_confirms_or_denies_a_device_by_its_key() {
        let Ok(DeviceMessage::Decide { key, confirmed }) = DeviceMessage::parse(&confirm("k"))
        else {
            panic!("confirm is a decision");
        };
        assert_eq!((key.as_str(), confirmed), ("k", true));
        let Ok(DeviceMessage::Decide { key, confirmed }) = DeviceMessage::parse(&deny("k")) else {
            panic!("deny is a decision");
        };
        assert_eq!((key.as_str(), confirmed), ("k", false));
        assert_eq!(confirm("k"), json!({"type": "confirm", "key": "k"}));
        assert_eq!(deny("k"), json!({"type": "deny", "key": "k"}));
        for bad in [
            json!({"type": "confirm"}),
            json!({"type": "deny", "key": ""}),
            json!({"type": "confirm", "key": 7}),
        ] {
            assert!(DeviceMessage::parse(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_tailnet_switch_asks_or_sets_and_hosting_carries_how_it_stands() {
        assert!(matches!(
            DeviceMessage::parse(&tailnet(None)),
            Ok(DeviceMessage::Tailnet { enabled: None })
        ));
        assert!(matches!(
            DeviceMessage::parse(&tailnet(Some(true))),
            Ok(DeviceMessage::Tailnet {
                enabled: Some(true)
            })
        ));
        assert_eq!(
            tailnet(Some(false)),
            json!({"type": "tailnet", "enabled": false})
        );
        assert!(DeviceMessage::parse(&json!({"type": "tailnet", "enabled": "yes"})).is_err());
        let status = Hosting {
            setting: HostSetting {
                enabled: false,
                address: "0.0.0.0".parse().unwrap(),
                port: 47470,
            },
            listening: None,
            error: None,
            request: None,
            tailnet: Some(TailnetStatus {
                address: None,
                error: Some("this machine is tagged in Tailscale".into()),
            }),
        };
        let sent = hosting(&status);
        assert_eq!(
            (&sent["tailnetOn"], &sent["tailnetError"]),
            (&json!(true), &json!("this machine is tagged in Tailscale"))
        );
        assert_eq!(parse_hosting(&sent), Some(status.clone()));
        // Off: none of it.
        let off = Hosting {
            tailnet: None,
            ..status
        };
        assert_eq!(hosting(&off)["tailnetOn"], false);
        assert_eq!(parse_hosting(&hosting(&off)), Some(off.clone()));
        // A server from before the switch only names where it listens.
        let mut older = hosting(&off);
        older["tailnet"] = json!("tailscale://box:47471");
        older.as_object_mut().unwrap().remove("tailnetOn");
        assert_eq!(
            parse_hosting(&older).unwrap().tailnet,
            Some(TailnetStatus {
                address: Some("tailscale://box:47471".into()),
                error: None,
            })
        );
    }

    #[test]
    fn phone_access_is_asked_or_switched_and_hosting_says_how_it_stands() {
        assert!(matches!(
            DeviceMessage::parse(&web(None)),
            Ok(DeviceMessage::Web {
                enabled: None,
                port: None
            })
        ));
        assert!(matches!(
            DeviceMessage::parse(&json!({"type": "web", "enabled": true, "port": 8080})),
            Ok(DeviceMessage::Web {
                enabled: Some(true),
                port: Some(8080)
            })
        ));
        for bad in [
            json!({"type": "web", "enabled": "yes"}),
            json!({"type": "web", "port": 0}),
            json!({"type": "web", "port": 70000}),
        ] {
            assert!(DeviceMessage::parse(&bad).is_err(), "{bad}");
        }
        let status = WebStatus {
            on: true,
            port: 47472,
            error: Some("this machine isn't the host".into()),
            prefix: "ab".repeat(32),
        };
        let hosting = json!({"type": "hosting", "web": status.to_json()});
        assert_eq!(WebStatus::parse(&hosting), Some(status));
        assert_eq!(WebStatus::parse(&json!({"type": "hosting"})), None);
    }

    #[test]
    fn notification_channels_are_asked_set_and_tested_and_the_token_never_comes_back() {
        assert!(matches!(
            DeviceMessage::parse(&notify()),
            Ok(DeviceMessage::Notify { ntfy: None })
        ));
        assert!(matches!(
            DeviceMessage::parse(&set_ntfy(None)),
            Ok(DeviceMessage::Notify { ntfy: Some(None) })
        ));
        let set = NtfySetting {
            url: "https://ntfy.sh/gentle-x1".into(),
            token: Some(Some("tk_abc".into())),
        };
        let Ok(DeviceMessage::Notify {
            ntfy: Some(Some(parsed)),
        }) = DeviceMessage::parse(&set_ntfy(Some(&set)))
        else {
            panic!("ntfy not set");
        };
        assert_eq!(parsed, set);
        // Left out, the token saved is kept; null or empty, none is sent.
        for (token, expected) in [
            (None, None),
            (Some(json!(null)), Some(None)),
            (Some(json!("  ")), Some(None)),
        ] {
            let mut value = json!({"url": "https://ntfy.example.com/alerts"});
            if let Some(token) = token {
                value["token"] = token;
            }
            assert_eq!(NtfySetting::parse(&value).unwrap().token, expected);
        }
        for bad in [
            json!({"type": "notify", "ntfy": "https://ntfy.sh/x"}),
            json!({"type": "notify", "ntfy": {"url": "http://ntfy.sh/x"}}),
            json!({"type": "notify", "ntfy": {"url": "https://ntfy.sh/"}}),
            json!({"type": "notify", "ntfy": {"url": "https://user:pass@ntfy.sh/x"}}),
            json!({"type": "notify", "ntfy": {"url": "https://ntfy.sh/?topic=x"}}),
            json!({"type": "notify", "ntfy": {"url": "https://ntfy.sh"}}),
            json!({"type": "notify", "ntfy": {"url": "https://ntfy.sh/a b"}}),
            json!({"type": "notify", "ntfy": {"url": "https://ntfy.sh/x", "token": "a\r\nX: y"}}),
            json!({"type": "notify", "ntfy": {"url": "https://ntfy.sh/x", "token": 5}}),
            json!({"type": "notify_test", "channel": "moshi"}),
            json!({"type": "notify_test"}),
        ] {
            assert!(DeviceMessage::parse(&bad).is_err(), "{bad}");
        }
        assert!(matches!(
            DeviceMessage::parse(&notify_test(NotifyChannel::Ntfy)),
            Ok(DeviceMessage::NotifyTest {
                channel: NotifyChannel::Ntfy
            })
        ));

        let status = NotifyStatus {
            ntfy: Some(NtfyStatus {
                url: "https://ntfy.sh/gentle-x1".into(),
                token_set: true,
            }),
            push_phones: 2,
        };
        let sent = notify_status(&status);
        assert_eq!(
            sent,
            json!({"type": "notify", "ntfy": {"url": "https://ntfy.sh/gentle-x1", "tokenSet": true}, "pushPhones": 2})
        );
        assert_eq!(parse_notify_status(&sent), Some(status));
        assert_eq!(
            parse_notify_status(&notify_status(&NotifyStatus::default())),
            Some(NotifyStatus::default())
        );

        let failed = notify_tested(NotifyChannel::Ntfy, &Err("ntfy answered 403".into()));
        assert_eq!(
            failed,
            json!({"type": "notify_tested", "channel": "ntfy", "ok": false, "error": "ntfy answered 403"})
        );
        assert_eq!(
            parse_notify_tested(&failed),
            Some((NotifyChannel::Ntfy, Err("ntfy answered 403".into())))
        );
        assert_eq!(
            parse_notify_tested(&notify_tested(NotifyChannel::Push, &Ok(()))),
            Some((NotifyChannel::Push, Ok(())))
        );
    }

    #[test]
    fn the_host_role_messages_carry_the_machines_as_the_app_saves_them() {
        let studio = json!({"name": "studio", "host": "me@studio", "port": 22,
            "fingerprint": "ssh://me@studio", "extra": 1});
        let kept = json!({"name": "studio", "host": "me@studio", "port": 22,
            "fingerprint": "ssh://me@studio"});
        let Ok(DeviceMessage::MakeHost { machines }) =
            DeviceMessage::parse(&make_host(std::slice::from_ref(&studio)))
        else {
            panic!("make_host carries the list");
        };
        // Only the fields a machine has are kept.
        assert_eq!(machines, std::slice::from_ref(&kept));
        let Ok(DeviceMessage::PutMachines { machines }) =
            DeviceMessage::parse(&put_machines(std::slice::from_ref(&kept)))
        else {
            panic!("put_machines carries the list");
        };
        assert_eq!(machines, std::slice::from_ref(&kept));
        assert!(matches!(
            DeviceMessage::parse(&self::machines()),
            Ok(DeviceMessage::Machines)
        ));
        let Ok(DeviceMessage::StepDown { host }) =
            DeviceMessage::parse(&step_down(" tailscale://vps:47471 "))
        else {
            panic!("step_down names the new host");
        };
        assert_eq!(host, "tailscale://vps:47471");
        for bad in [
            json!({"type": "make_host"}),
            json!({"type": "make_host", "machines": {}}),
            json!({"type": "make_host", "machines": [{"name": "x"}]}),
            json!({"type": "put_machines", "machines": [{"name": "", "host": "h",
                "port": 1, "fingerprint": "f"}]}),
            json!({"type": "put_machines", "machines": [{"name": "n", "host": "h",
                "port": 70000, "fingerprint": "f"}]}),
            json!({"type": "put_machines",
                "machines": vec![kept.clone(); MACHINES_LIMIT + 1]}),
            json!({"type": "step_down"}),
            json!({"type": "step_down", "host": " "}),
        ] {
            assert!(DeviceMessage::parse(&bad).is_err(), "{bad}");
        }
        let list = MachineList {
            host: true,
            moved: None,
            machines: vec![kept],
        };
        let sent = machine_list(&list);
        assert_eq!(sent["type"], "machines");
        assert_eq!(parse_machine_list(&sent), Some(list));
        let moved = MachineList {
            host: false,
            moved: Some("ssh://me@vps".into()),
            machines: Vec::new(),
        };
        assert_eq!(parse_machine_list(&machine_list(&moved)), Some(moved));
        assert_eq!(parse_machine_list(&json!({"type": "machines"})), None);
    }

    #[test]
    fn browse_takes_an_optional_path_and_folder_round_trips() {
        let Ok(DeviceMessage::Browse { id, path }) =
            DeviceMessage::parse(&json!({"type": "browse", "id": "b"}))
        else {
            panic!("a browse without a path is the home");
        };
        assert_eq!((id.as_str(), path.as_str()), ("b", ""));
        assert!(DeviceMessage::parse(&json!({"type": "browse", "id": "b", "path": 3})).is_err());
        let entries = [FolderEntry {
            name: "app".into(),
            dir: true,
            repo: true,
        }];
        let sent = folder("b", "/home/me", &entries);
        assert_eq!(
            parse_folder(&sent),
            Some(("/home/me".to_string(), entries.to_vec()))
        );
    }

    #[test]
    fn valid_messages_parse_and_commands_lose_their_id() {
        assert!(matches!(
            DeviceMessage::parse(&json!({"type": "list"})),
            Ok(DeviceMessage::List)
        ));
        let request = json!({"type": "request", "session": "7", "id": "a",
            "command": {"type": "prompt", "message": "hi", "id": "x"}});
        let Ok(DeviceMessage::Request {
            session,
            id,
            command,
        }) = DeviceMessage::parse(&request)
        else {
            panic!("refused");
        };
        assert_eq!((session.as_str(), id.as_str()), ("7", "a"));
        assert_eq!(command, json!({"type": "prompt", "message": "hi"}));
        let answer = json!({"type": "answer", "session": "7", "id": "q", "value": "yes"});
        assert!(matches!(
            DeviceMessage::parse(&answer),
            Ok(DeviceMessage::Answer { answer: UiAnswer::Value(value), .. }) if value == "yes"
        ));
    }

    /// A `gentle-secret` request and its answer parse as sent, an attach
    /// may take secrets, and a refusal echoes only the session and id:
    /// never the token, the request or an answer.
    #[test]
    fn secret_messages_parse_and_a_refusal_never_echoes_their_content() {
        let request = json!({"op": "ask", "title": "Secret requested"});
        let Ok(DeviceMessage::Secret {
            session,
            token,
            id,
            request: asked,
        }) = DeviceMessage::parse(&secret_ask("s1", "t0k", "1", &request))
        else {
            panic!("refused");
        };
        assert_eq!(
            (session.as_str(), token.as_str(), id.as_str()),
            ("s1", "t0k", "1")
        );
        assert_eq!(asked, request);
        let answer = json!({"ok": {"value": "CANARY-ANSWER", "toggle": false}});
        assert!(matches!(
            DeviceMessage::parse(&secret_answer("s1", "x1", &answer)),
            Ok(DeviceMessage::SecretAnswer { answer: given, .. }) if given == answer
        ));
        assert!(matches!(
            DeviceMessage::parse(&attach_taking_secrets("s1")),
            Ok(DeviceMessage::Attach { secrets: true, .. })
        ));
        assert!(matches!(
            DeviceMessage::parse(&attach("s1")),
            Ok(DeviceMessage::Attach { secrets: false, .. })
        ));

        let huge = json!({"op": "ask", "title": "x".repeat(SECRET_LIMIT)});
        for (wrong, why) in [
            (
                json!({"type": "secret", "session": "s1", "id": "1", "request": request}),
                "token must be",
            ),
            (
                json!({"type": "secret", "session": "s1", "token": "t", "id": "1", "request": "ask"}),
                "request must be a JSON object",
            ),
            (
                json!({"type": "secret", "session": "s1", "token": "t", "id": "1", "request": huge}),
                "request must be at most",
            ),
            (
                json!({"type": "secret_answer", "session": "s1", "id": "x1", "answer": "CANARY-ANSWER"}),
                "answer must be a JSON object",
            ),
            (
                json!({"type": "attach", "session": "s1", "secrets": "yes"}),
                "secrets must be true or false",
            ),
        ] {
            let reason = DeviceMessage::parse(&wrong).unwrap_err();
            assert!(reason.starts_with(why), "{wrong}: {reason}");
            let refused = error(&wrong, &reason).to_string();
            for secret in ["t0k", "CANARY-ANSWER", "\"op\""] {
                assert!(!refused.contains(secret), "{refused}");
            }
        }

        let failed = secret_failed("s1", "1", "no_app", "nobody");
        assert_eq!(failed["answer"]["error"]["kind"], "no_app");
        assert_eq!(failed["id"], "1");
        let asked = secret_ask("s1", "t0k", "1", &request);
        assert_eq!(
            error_with_kind(&asked, "no_session", "refused"),
            json!({"type": "error", "session": "s1", "id": "1",
                "message": "refused", "kind": "no_session"})
        );
        assert_eq!(
            secrets_refused("s1", "why"),
            json!({"type": "secrets_refused", "session": "s1", "reason": "why"})
        );
    }

    /// A request or an answer may take up to [`SECRET_LIMIT`] bytes as
    /// JSON, not one more.
    #[test]
    fn a_secret_object_takes_up_to_its_limit() {
        let sized = |bytes: usize| {
            // `{"t":"…"}` is 8 bytes around the text.
            let answer = json!({"t": "x".repeat(bytes - 8)});
            assert_eq!(serde_json::to_vec(&answer).unwrap().len(), bytes);
            DeviceMessage::parse(&secret_answer("s1", "x1", &answer))
        };
        assert!(sized(SECRET_LIMIT).is_ok());
        let refused = sized(SECRET_LIMIT + 1).unwrap_err();
        assert!(refused.starts_with("answer must be at most"), "{refused}");
    }

    /// `GENTLE_SHELL_SERVER_SECRET` read back: the token is what follows the
    /// last `:` (it is hex), both parts non-empty.
    #[test]
    fn a_server_secret_is_a_session_and_the_token_after_its_last_colon() {
        for (value, read) in [
            ("s1:abc", Some(("s1", "abc"))),
            ("a:b:c0", Some(("a:b", "c0"))),
            ("s1::ab", Some(("s1:", "ab"))),
            ("", None),
            ("s1", None),
            (":abc", None),
            ("s1:", None),
            ("s1:abc:", None),
            (":", None),
        ] {
            assert_eq!(server_secret(value), read, "{value:?}");
        }
    }

    /// A client's `{"error"}` answer is it declining, unless the request
    /// itself is wrong (`bad_request`); any `ok` is an answer.
    #[test]
    fn an_error_answer_declines_unless_the_request_is_bad() {
        let error = |kind: Value| json!({"error": {"kind": kind, "message": "m"}});
        for kind in [
            json!("busy"),
            json!("no_session"),
            json!("closed"),
            json!(null),
        ] {
            assert!(declines(&error(kind.clone())), "{kind}");
        }
        assert!(!declines(&error(json!("bad_request"))));
        for answer in [
            json!({"ok": {"value": "v", "toggle": false}}),
            json!({"ok": {"cancelled": true}}),
            json!({"ok": {"approved": false}}),
        ] {
            assert!(!declines(&answer), "{answer}");
        }
    }

    /// An answer may name who gives it (`by`), text only and never
    /// echoed in a refusal; `secret_answered` says who answered and never
    /// carries the answer.
    #[test]
    fn a_secret_answer_may_say_who_answers_and_secret_answered_never_carries_the_value() {
        let answer = json!({"ok": {"value": "CANARY-B2", "toggle": false}});
        assert!(matches!(
            DeviceMessage::parse(&secret_answer_by("s1", "x1", &answer, BY_PHONE)),
            Ok(DeviceMessage::SecretAnswer { by: Some(by), answer: given, .. })
                if by == "Phone" && given == answer
        ));
        assert!(matches!(
            DeviceMessage::parse(&secret_answer("s1", "x1", &answer)),
            Ok(DeviceMessage::SecretAnswer { by: None, .. })
        ));
        let mut null = secret_answer("s1", "x1", &answer);
        null["by"] = Value::Null;
        assert!(matches!(
            DeviceMessage::parse(&null),
            Ok(DeviceMessage::SecretAnswer { by: None, .. })
        ));
        for wrong in [json!(7), json!("x".repeat(ID_LIMIT + 1))] {
            let mut message = secret_answer("s1", "x1", &answer);
            message["by"] = wrong;
            let reason = DeviceMessage::parse(&message).unwrap_err();
            assert!(reason.starts_with("by must be text"), "{reason}");
            let refused = error(&message, &reason).to_string();
            assert!(!refused.contains("CANARY-B2"), "{refused}");
        }

        let answered = secret_answered("s1", "secret-3", "laptop");
        assert_eq!(
            answered,
            json!({"type": "secret_answered", "session": "s1", "id": "secret-3", "by": "laptop"})
        );
        assert_eq!(BY_THIS_COMPUTER, "this computer");
    }

    /// Who answered, as shown: no control, bidi or invisible
    /// characters, spaces collapsed and trimmed, at most
    /// [`ANSWER_LABEL_LIMIT`] characters.
    #[test]
    fn an_answer_label_is_short_and_plain() {
        assert_eq!(answer_label("Phone"), "Phone");
        assert_eq!(answer_label("  Pixel\t 8\n"), "Pixel 8");
        assert_eq!(answer_label("evil\u{202e}txt.exe"), "eviltxt.exe");
        assert_eq!(answer_label("a\u{1b}[31mb\u{200b}c\u{2066}d"), "a[31mbcd");
        assert_eq!(answer_label("\u{7}\u{feff} "), "");
        let long = "ñ".repeat(100);
        assert_eq!(answer_label(&long).chars().count(), ANSWER_LABEL_LIMIT);
        assert_eq!(answer_label(&long), "ñ".repeat(ANSWER_LABEL_LIMIT));
    }

    #[test]
    fn malformed_messages_are_refused_with_a_reason() {
        let long = "x".repeat(ID_LIMIT + 1);
        for message in [
            json!("list"),
            json!({"type": 1}),
            json!({"type": "teleport"}),
            json!({"type": "attach"}),
            json!({"type": "attach", "session": ""}),
            json!({"type": "attach", "session": long}),
            json!({"type": "detach", "session": 7}),
            json!({"type": "request", "session": "7", "id": "1"}),
            json!({"type": "request", "session": "7", "id": "1", "command": {"tag": "x"}}),
            json!({"type": "request", "session": "7", "command": {"type": "abort"}}),
            json!({"type": "request", "session": "7", "id": "1",
                "command": {"type": "extension_ui_response", "id": "q", "cancelled": true}}),
            json!({"type": "request", "session": "7", "id": "1",
                "command": {"type": "prompt", "message": " /gentle:desktop {}"}}),
            json!({"type": "answer", "session": "7", "id": "q"}),
            json!({"type": "answer", "session": "7", "id": "q", "value": 3}),
            json!({"type": "answer", "session": "7", "id": "q", "cancelled": false}),
            json!({"type": "answer", "session": "7", "id": "q", "value": "a", "confirmed": true}),
        ] {
            let refused = DeviceMessage::parse(&message);
            assert!(
                refused.as_ref().is_err_and(|reason| !reason.is_empty()),
                "{message}"
            );
        }
    }

    fn request(command: Value) -> Value {
        json!({"type": "request", "session": "7", "id": "1", "command": command})
    }

    #[test]
    fn commands_that_bypass_the_tab_are_refused_however_they_are_spelled() {
        let mut refused = Vec::new();
        {
            let prefix = PROMPT_COMMAND;
            let spellings = [
                prefix.to_string(),
                prefix.to_uppercase(),
                prefix.replacen("/gentle", "/Gentle", 1),
                format!("{prefix}:2"),
            ];
            for lead in [
                "",
                " ",
                "   ",
                "\t",
                "\n",
                "\u{a0}",
                "\u{feff}",
                " \u{feff}\t",
            ] {
                for spelled in &spellings {
                    for kind in ["prompt", "steer", "follow_up"] {
                        let message = format!("{lead}{spelled} {{}}");
                        refused.push(request(json!({"type": kind, "message": message})));
                    }
                }
            }
        }
        for kind in [
            "extension_ui_response",
            "EXTENSION_UI_RESPONSE",
            "Extension_Ui_Response",
            " extension_ui_response",
            "\textension_ui_response",
            "\u{a0}extension_ui_response",
            "\u{feff}extension_ui_response",
        ] {
            refused.push(request(json!({"type": kind, "id": "q", "cancelled": true})));
        }
        for message in [
            json!(5),
            json!(null),
            json!(true),
            json!(["/gentle:desktop {}"]),
        ] {
            refused.push(request(json!({"type": "prompt", "message": message})));
        }
        let long = "x".repeat(ID_LIMIT + 1);
        let wide = format!("{}é", "x".repeat(ID_LIMIT - 1));
        for id in [long, wide] {
            refused.push(json!({"type": "attach", "session": id}));
            refused.push(json!({"type": "request", "session": "7", "id": id,
                "command": {"type": "abort"}}));
        }
        for message in refused {
            let parsed = DeviceMessage::parse(&message);
            assert!(
                parsed.as_ref().is_err_and(|reason| !reason.is_empty()),
                "{message} was not refused"
            );
        }

        let longest = "x".repeat(ID_LIMIT);
        for message in [
            json!({"type": "attach", "session": longest}),
            json!({"type": "request", "session": longest, "id": longest,
                "command": {"type": "abort"}}),
            request(json!({"type": "prompt", "message": "run /gentle:desktop later"})),
            request(json!({"type": "steer", "message": "/gentle:guide"})),
            request(json!({"type": "abort"})),
        ] {
            assert!(
                DeviceMessage::parse(&message).is_ok(),
                "{message} was refused"
            );
        }
    }

    #[test]
    fn errors_name_what_they_refuse_and_responses_carry_the_device_id() {
        let message = json!({"type": "answer", "session": "7", "id": "q", "value": 1});
        assert_eq!(
            error(&message, "no"),
            json!({"type": "error", "message": "no", "session": "7", "id": "q"})
        );
        assert_eq!(
            error(&json!({"id": 4}), "no"),
            json!({"type": "error", "message": "no"})
        );
        let record = json!({"type": "response", "id": "gs-9", "success": true});
        assert_eq!(
            response("7", "a", record),
            json!({"type": "response", "session": "7", "id": "a",
                "record": {"type": "response", "id": "a", "success": true}})
        );
    }

    #[test]
    fn more_spellings_of_refused_commands_and_non_text_messages_are_refused() {
        let req = |command: Value| json!({"type": "request", "session": "7", "id": "1", "command": command});
        for lead in [
            "\u{2028}",
            "\u{3000}",
            "\u{85}",
            "\u{1680}",
            "\u{202f}",
            "\u{feff}\u{feff} ",
            "\r\n",
        ] {
            for p in ["/gentle:desktop", "/GENTLE:DESKTOP", "/gEnTlE:DeSkToP"] {
                for kind in ["prompt", "steer", "follow_up", "anything"] {
                    let m = req(json!({"type": kind, "message": format!("{lead}{p}")}));
                    assert!(DeviceMessage::parse(&m).is_err(), "{m} accepted");
                }
            }
        }
        for message in [json!({}), json!([]), json!(1.5), json!(false)] {
            let m = req(json!({"type": "prompt", "message": message}));
            assert_eq!(
                DeviceMessage::parse(&m).unwrap_err(),
                "a command's message must be text"
            );
        }
        let multibyte = req(json!({"type": "prompt", "message": "/gentle:deskto\u{e9}"}));
        assert!(DeviceMessage::parse(&multibyte).is_ok());
        let steer = req(json!({"type": "steer", "message": "/gentle:desktop"}));
        assert!(DeviceMessage::parse(&steer).is_err());
    }

    #[test]
    fn a_server_takes_agent_ui_events_but_never_the_desktop_prompt() {
        let req = |message: &str| {
            json!({"type": "request", "session": "7", "id": "1",
                "command": {"type": "prompt", "message": message}})
        };
        let event = req("/gentle-ui:event {\"surface\":\"s\"}");
        assert!(DeviceMessage::parse(&event).is_ok());
        let desktop = req("/gentle:desktop {}");
        assert!(DeviceMessage::parse(&desktop).is_err());
    }

    #[test]
    fn an_agent_ui_outcome_reaches_only_the_attachment_that_sent_the_event() {
        let event =
            json!({"type": "prompt", "message": "/gentle-ui:event {\"id\":\"d1\",\"version\":2}"});
        let sent = tagged_command(event, 4).unwrap();
        let message = sent["message"].as_str().unwrap();
        let body: Value =
            serde_json::from_str(message.strip_prefix("/gentle-ui:event ").unwrap()).unwrap();
        assert_eq!(body["reply"], "relay-4-");
        assert_eq!(body["id"], "d1");
        // Anything else goes as it is; a broken event is refused.
        let other = json!({"type": "prompt", "message": "hi"});
        assert_eq!(tagged_command(other.clone(), 4).unwrap(), other);
        let broken = json!({"type": "prompt", "message": "/gentle-ui:event nope"});
        assert!(tagged_command(broken, 4).is_err());

        let outcome = |line: Value| {
            json!({"type": "extension_ui_request", "id": "w", "method": "setWidget",
                "widgetKey": UI_OUTCOME_WIDGET, "widgetLines": [line.to_string()]})
        };
        let answered = outcome(json!({"id": "d1", "version": 2, "ok": true, "reply": "relay-4-"}));
        let mine = ui_outcome_record(answered.clone(), 4).unwrap();
        let line: Value = serde_json::from_str(mine["widgetLines"][0].as_str().unwrap()).unwrap();
        assert_eq!(line, json!({"id": "d1", "version": 2, "ok": true}));
        assert!(ui_outcome_record(answered, 14).is_none());
        // An outcome nobody tagged (the app's own window) reaches everyone.
        let untagged = outcome(json!({"id": "d1", "version": 2, "ok": true}));
        assert_eq!(ui_outcome_record(untagged.clone(), 14), Some(untagged));
    }

    #[test]
    fn a_launch_round_trips_and_only_allowed_variables_pass() {
        let launch = Launch {
            env: vec![("GENTLE_UI_MODE".into(), "full".into())],
            system_prompt: Some("/app/agent-instructions.md".into()),
            extensions: vec!["/app/extensions/gentle-ui.ts".into()],
            path: vec!["/app/toolchain/bin".into()],
        };
        let Ok(DeviceMessage::Open {
            launch: got,
            resume,
            ..
        }) = DeviceMessage::parse(&open_with("o1", "/home/me/web", &launch, Some("/s.jsonl")))
        else {
            panic!("open refused");
        };
        assert_eq!(got, Some(launch.clone()));
        assert_eq!(resume.as_deref(), Some("/s.jsonl"));
        let Ok(DeviceMessage::Restart {
            session,
            launch: none,
            resume,
            ..
        }) = DeviceMessage::parse(&restart("ab", "/home/me", None, None))
        else {
            panic!("restart refused");
        };
        assert_eq!((session.as_str(), none, resume), ("ab", None, None));

        let bad = |launch: Value| {
            DeviceMessage::parse(&json!({"type": "open", "id": "o", "cwd": "/x", "launch": launch}))
                .unwrap_err()
        };
        for (name, value) in [
            ("NODE_OPTIONS", "--require /x.js"),
            ("LD_PRELOAD", "/x.so"),
            ("PATH", "/x"),
        ] {
            assert_eq!(
                bad(json!({"env": [[name, value]]})),
                format!("{name} is not a variable an agent may be given")
            );
        }
        assert!(bad(json!({"env": [["GENTLE_UI_MODE"]]})).contains("[name, value]"));
        assert!(bad(json!({"extensions": [""]})).contains("extension"));
        assert!(bad(json!({"path": "/x"})).contains("list"));
        // Nothing but the server's own choice.
        assert!(
            DeviceMessage::parse(&json!({"type": "open", "id": "o", "cwd": "/x", "launch": {}}))
                .is_ok()
        );
    }

    /// The widget record the backend writes for one Desktop document.
    fn widget(document: Value) -> Value {
        json!({"type": "extension_ui_request", "id": "w", "method": "setWidget",
            "widgetKey": crate::desktop_rpc::WIDGET_KEY,
            "widgetLines": [document.to_string()]})
    }

    fn line(record: &Value) -> Value {
        serde_json::from_str(record["widgetLines"][0].as_str().unwrap()).unwrap()
    }

    #[test]
    fn a_close_s_undo_is_a_whole_number_of_seconds_from_1_to_600_or_none() {
        let undo = |undo: Option<Value>| {
            let mut message = json!({"type": "close", "session": "s"});
            if let Some(undo) = undo {
                message["undo"] = undo;
            }
            match DeviceMessage::parse(&message) {
                Ok(DeviceMessage::Close { session, undo }) if session == "s" => Ok(undo),
                Ok(other) => panic!("{other:?}"),
                Err(why) => Err(why),
            }
        };
        let refused = Err("undo must be a whole number of seconds from 1 to 600".to_string());
        for bad in [json!(0), json!("x"), json!(601)] {
            assert_eq!(undo(Some(bad.clone())), refused, "{bad}");
        }
        assert_eq!(undo(Some(Value::Null)), Ok(None));
        assert_eq!(undo(None), Ok(None));
        assert_eq!(undo(Some(json!(600))), Ok(Some(600)));
    }

    #[test]
    fn a_desktop_answer_reaches_only_the_attachment_that_asked_with_its_own_id() {
        let payload = json!({"schema": "s", "requestId": "desktop-3", "method": "get_config",
            "params": {"store": "profiles"}})
        .to_string();
        let message = desktop("7", "d-1", &payload);
        let Ok(DeviceMessage::Desktop { payload, .. }) = DeviceMessage::parse(&message) else {
            panic!("refused");
        };
        let command = desktop_command(&payload, 4).unwrap();
        let sent = command["message"].as_str().unwrap();
        let document: Value =
            serde_json::from_str(sent.strip_prefix("/gentle:desktop ").unwrap()).unwrap();
        assert_eq!(document["requestId"], "relay-4-desktop-3");
        assert_eq!(document["params"]["store"], "profiles");

        let answer = widget(json!({"requestId": "relay-4-desktop-3", "ok": true, "data": {}}));
        let mine = desktop_record(answer.clone(), 4).unwrap();
        assert_eq!(line(&mine)["requestId"], "desktop-3");
        // Attachment 14's tag starts like 4's: still not its answer.
        assert!(desktop_record(answer.clone(), 14).is_none());
        assert!(desktop_record(answer, 40).is_none());
        // The window's own answers and unparseable-request errors are no
        // device's.
        let window = widget(json!({"requestId": "desktop-3", "ok": true}));
        assert!(desktop_record(window, 4).is_none());
        let unparsed = widget(json!({"requestId": null, "ok": false}));
        assert!(desktop_record(unparsed, 4).is_none());
        // Events and other records reach every attachment unchanged.
        let event = widget(json!({"seq": 9, "event": "config_changed"}));
        assert_eq!(desktop_record(event.clone(), 4), Some(event));
        let status = json!({"type": "extension_ui_request", "id": "s", "method": "setStatus"});
        assert_eq!(desktop_record(status.clone(), 4), Some(status));
    }

    #[test]
    fn a_desktop_payload_must_be_an_object_with_a_short_request_id() {
        for payload in [
            json!("not json"),
            json!("[]"),
            json!("{}"),
            json!(r#"{"requestId": 3}"#),
            json!(r#"{"requestId": ""}"#),
            json!(format!(r#"{{"requestId": "{}"}}"#, "x".repeat(65))),
            json!(format!(
                r#"{{"requestId": "a", "pad": "{}"}}"#,
                "x".repeat(MAX_REQUEST_BYTES)
            )),
            json!(3),
        ] {
            let message = json!({"type": "desktop", "session": "7", "id": "1", "payload": payload});
            assert!(DeviceMessage::parse(&message).is_err(), "{payload}");
        }
        let longest = format!(r#"{{"requestId": "{}"}}"#, "x".repeat(64));
        assert!(DeviceMessage::parse(&desktop("7", "1", &longest)).is_ok());
    }

    #[test]
    fn session_entries_round_trip_and_unknown_fields_are_dropped() {
        let list = [
            SessionInfo::named("a", "web"),
            SessionInfo {
                id: "b".into(),
                title: "api".into(),
                cwd: Some("/home/me/api".into()),
                activity: Some(Activity::Error),
                since: Some(1_700_000_000_000),
                error: Some("the agent exited with code 1".into()),
                restored: true,
                closed: true,
            },
        ];
        assert_eq!(parse_sessions(&sessions(&list)), list);
        let odd = json!({"type": "sessions", "sessions": [
            {"id": "c", "title": "t", "state": "dreaming", "since": "soon"},
            {"id": 3, "title": "no text id"},
            {"title": "no id"},
        ]});
        assert_eq!(parse_sessions(&odd), [SessionInfo::named("c", "t")]);
    }
}
