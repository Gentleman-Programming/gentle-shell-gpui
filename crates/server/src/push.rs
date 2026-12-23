//! Web Push from the host to the phones that asked for it: when a session
//! needs its owner, stops with an error or finishes, each subscribed phone
//! gets a notification with the session's title and its state, nothing of
//! the conversation (the push service, Google's or Apple's, carries it).
//!
//! The server is its own application server (RFC 8292, VAPID): a P-256 key
//! made on first use, owner-only in `<state>/web-push-key.json`, whose
//! public half the phone subscribes with. Subscriptions live owner-only in
//! `<state>/web-push.json`; one the push service says is gone (404, 410) is
//! dropped. Each message is encrypted for its phone as RFC 8291 says
//! (`aes128gcm`, one record), with `ring`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, anyhow};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use ring::rand::{SecureRandom as _, SystemRandom};
use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair as _};
use ring::{aead, agreement, hkdf};
use serde_json::{Value, json};

use pi_rpc::remote::relay::NotifyChannel;

use crate::hub::Hub;

/// Who the push services may contact about this sender (RFC 8292 `sub`).
const CONTACT: &str = "https://github.com/Gentleman-Programming/gentle-shell-gpui";
/// How long a push service keeps a message for a phone that is offline.
const TTL_SECONDS: u64 = 6 * 60 * 60;
/// How long a VAPID token is good for (at most a day, RFC 8292).
const TOKEN_SECONDS: u64 = 12 * 60 * 60;
/// The most subscriptions kept: phones and browsers, re-subscribed ones
/// replacing their old endpoint.
const MAX_SUBSCRIPTIONS: usize = 16;

/// The record size every message declares; one record holds it all.
const RECORD_SIZE: u32 = 4096;

/// One phone's subscription, as its browser's `PushSubscription` gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subscription {
    pub endpoint: String,
    /// The phone's P-256 public key, uncompressed (65 bytes).
    pub p256dh: Vec<u8>,
    /// Its 16-byte authentication secret.
    pub auth: Vec<u8>,
}

impl Subscription {
    /// `{endpoint, keys: {p256dh, auth}}`, base64url, as `toJSON()` gives it.
    pub fn parse(value: &Value) -> Result<Self> {
        let endpoint = value["endpoint"]
            .as_str()
            .ok_or_else(|| anyhow!("no endpoint"))?;
        if !endpoint.starts_with("https://") || endpoint.len() > 2048 {
            return Err(anyhow!("the endpoint must be an https URL"));
        }
        let key = |name: &str| {
            let text = value["keys"][name]
                .as_str()
                .ok_or_else(|| anyhow!("no {name} key"))?;
            B64.decode(text.trim_end_matches('='))
                .map_err(|_| anyhow!("the {name} key is not base64url"))
        };
        let (p256dh, auth) = (key("p256dh")?, key("auth")?);
        if p256dh.len() != 65 || p256dh[0] != 4 || auth.len() != 16 {
            return Err(anyhow!("the subscription's keys have the wrong size"));
        }
        Ok(Self {
            endpoint: endpoint.to_string(),
            p256dh,
            auth,
        })
    }

    /// Whether every message must show a notification: Safari drops the
    /// subscription of a site that keeps pushing without one.
    fn must_show(&self) -> bool {
        origin(&self.endpoint).is_some_and(|origin| origin.ends_with(".push.apple.com"))
    }

    fn to_value(&self) -> Value {
        json!({"endpoint": self.endpoint, "keys": {"p256dh": B64.encode(&self.p256dh), "auth": B64.encode(&self.auth)}})
    }
}

/// `payload` encrypted for `subscription` (RFC 8291, `aes128gcm`), with this
/// message's own `salt` and ephemeral key: the body to POST.
pub fn encrypt(
    payload: &[u8],
    subscription: &Subscription,
    salt: [u8; 16],
    ephemeral: agreement::EphemeralPrivateKey,
) -> Result<Vec<u8>> {
    let ours = ephemeral
        .compute_public_key()
        .map_err(|_| anyhow!("no public key"))?;
    let ours = ours.as_ref().to_vec();
    let theirs = agreement::UnparsedPublicKey::new(&agreement::ECDH_P256, &subscription.p256dh);
    let shared = agreement::agree_ephemeral(ephemeral, &theirs, |secret| secret.to_vec())
        .map_err(|_| anyhow!("the phone's key is not a P-256 point"))?;
    seal(payload, subscription, salt, &shared, &ours)
}

/// The body for `payload` once the ECDH `shared` secret with the phone and
/// the sender's public key `ours` are known.
fn seal(
    payload: &[u8],
    subscription: &Subscription,
    salt: [u8; 16],
    shared: &[u8],
    ours: &[u8],
) -> Result<Vec<u8>> {
    // IKM = HKDF(auth, ECDH, "WebPush: info" || 0 || ua_public || as_public, 32)
    let mut info = b"WebPush: info\0".to_vec();
    info.extend_from_slice(&subscription.p256dh);
    info.extend_from_slice(ours);
    let ikm = expand(&subscription.auth, shared, &info, 32)?;
    let cek = expand(&salt, &ikm, b"Content-Encoding: aes128gcm\0", 16)?;
    let nonce = expand(&salt, &ikm, b"Content-Encoding: nonce\0", 12)?;
    // One record: the payload, then the last record's delimiter.
    let mut record = payload.to_vec();
    record.push(2);
    let key = aead::LessSafeKey::new(
        aead::UnboundKey::new(&aead::AES_128_GCM, &cek).map_err(|_| anyhow!("bad key"))?,
    );
    let nonce = aead::Nonce::try_assume_unique_for_key(&nonce).map_err(|_| anyhow!("bad nonce"))?;
    key.seal_in_place_append_tag(nonce, aead::Aad::empty(), &mut record)
        .map_err(|_| anyhow!("could not encrypt"))?;
    if record.len() > RECORD_SIZE as usize {
        return Err(anyhow!("the message is too long for one record"));
    }
    // Header: salt, record size, the sender's public key as the key id.
    let mut body = salt.to_vec();
    body.extend_from_slice(&RECORD_SIZE.to_be_bytes());
    body.push(u8::try_from(ours.len()).map_err(|_| anyhow!("bad key"))?);
    body.extend_from_slice(ours);
    body.extend_from_slice(&record);
    Ok(body)
}

struct Len(usize);
impl hkdf::KeyType for Len {
    fn len(&self) -> usize {
        self.0
    }
}

/// HKDF-SHA256: extract with `salt`, expand with `info` to `len` bytes.
fn expand(salt: &[u8], ikm: &[u8], info: &[u8], len: usize) -> Result<Vec<u8>> {
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, salt).extract(ikm);
    let mut out = vec![0; len];
    prk.expand(&[info], Len(len))
        .and_then(|okm| okm.fill(&mut out))
        .map_err(|_| anyhow!("HKDF failed"))?;
    Ok(out)
}

/// This server's VAPID key.
pub struct Vapid {
    pair: EcdsaKeyPair,
}

impl Vapid {
    /// The key kept in `state`, made the first time.
    pub fn load(state: &Path) -> Result<Self> {
        let file = state.join("web-push-key.json");
        let rng = SystemRandom::new();
        let saved = std::fs::read_to_string(&file)
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .and_then(|value| value["pkcs8"].as_str().and_then(|k| B64.decode(k).ok()));
        let pkcs8 = match saved {
            Some(pkcs8) => pkcs8,
            None => {
                let made = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng)
                    .map_err(|_| anyhow!("could not make a push key"))?;
                let pkcs8 = made.as_ref().to_vec();
                crate::saved::write_private(
                    &file,
                    &json!({"pkcs8": B64.encode(&pkcs8)}).to_string(),
                )
                .context("could not save the push key")?;
                pkcs8
            }
        };
        let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &pkcs8, &rng)
            .map_err(|_| anyhow!("the saved push key is unreadable"))?;
        Ok(Self { pair })
    }

    /// The public key a phone subscribes with, base64url.
    pub fn public(&self) -> String {
        B64.encode(self.pair.public_key().as_ref())
    }

    /// `Authorization` for a message to `endpoint`, good until `now` + 12 h.
    pub fn authorization(&self, endpoint: &str, now: u64) -> Result<String> {
        let audience = origin(endpoint).ok_or_else(|| anyhow!("no origin in {endpoint}"))?;
        let header = B64.encode(br#"{"typ":"JWT","alg":"ES256"}"#);
        let claims = B64.encode(
            json!({"aud": audience, "exp": now + TOKEN_SECONDS, "sub": CONTACT}).to_string(),
        );
        let signed = format!("{header}.{claims}");
        let signature = self
            .pair
            .sign(&SystemRandom::new(), signed.as_bytes())
            .map_err(|_| anyhow!("could not sign"))?;
        Ok(format!(
            "vapid t={signed}.{}, k={}",
            B64.encode(signature.as_ref()),
            self.public()
        ))
    }
}

/// `https://host[:port]` of `url`.
fn origin(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://")?;
    let host = rest.split(['/', '?', '#']).next()?;
    (!host.is_empty()).then(|| format!("https://{host}"))
}

/// The subscriptions kept in `state`.
pub struct Store {
    file: PathBuf,
    list: Mutex<Vec<Subscription>>,
}

impl Store {
    pub fn load(state: &Path) -> Self {
        let file = state.join("web-push.json");
        let list = std::fs::read_to_string(&file)
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .and_then(|value| value.as_array().cloned())
            .unwrap_or_default()
            .iter()
            .filter_map(|value| Subscription::parse(value).ok())
            .collect();
        Self {
            file,
            list: Mutex::new(list),
        }
    }

    pub fn list(&self) -> Vec<Subscription> {
        self.list.lock().unwrap().clone()
    }

    pub fn has(&self, endpoint: &str) -> bool {
        self.list
            .lock()
            .unwrap()
            .iter()
            .any(|s| s.endpoint == endpoint)
    }

    /// Keep `subscription`, newest last; the oldest go past the limit.
    pub fn add(&self, subscription: Subscription) -> Result<()> {
        let mut list = self.list.lock().unwrap();
        list.retain(|s| s.endpoint != subscription.endpoint);
        list.push(subscription);
        let extra = list.len().saturating_sub(MAX_SUBSCRIPTIONS);
        list.drain(..extra);
        self.save(&list)
    }

    pub fn remove(&self, endpoint: &str) -> Result<()> {
        let mut list = self.list.lock().unwrap();
        let before = list.len();
        list.retain(|s| s.endpoint != endpoint);
        if list.len() == before {
            return Ok(());
        }
        self.save(&list)
    }

    fn save(&self, list: &[Subscription]) -> Result<()> {
        let value = Value::Array(list.iter().map(Subscription::to_value).collect());
        crate::saved::write_private(&self.file, &value.to_string())
    }
}

/// What a session became that its owner hears of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    NeedsYou,
    Failed,
    Finished,
}

impl Change {
    /// The state a session is in while this is true of it.
    fn state(&self) -> &'static str {
        match self {
            Self::NeedsYou => "waiting",
            Self::Failed => "error",
            Self::Finished => "idle",
        }
    }
}

/// The sessions' states in a `machines` list: (machine, session) → (state,
/// title, machine name, generation). The generation counts the changes of the
/// session's activity: the hub may hand over only the latest of several
/// states, and `since` also moves with activity that is not a change.
pub type States = std::collections::HashMap<(String, String), (String, String, String, u64)>;

/// Whether `machine` says nothing of its sessions as they are now: out of
/// reach, or back and yet to list them (the hub shows its last known ones).
fn silent(machine: &Value) -> bool {
    machine["status"] != "connected" || machine["sessionsKnown"] == false
}

pub fn states(machines: &Value) -> States {
    let mut out = States::new();
    for machine in machines.as_array().into_iter().flatten() {
        let (id, name) = (
            machine["id"].as_str().unwrap_or_default(),
            machine["name"].as_str().unwrap_or_default(),
        );
        if silent(machine) {
            continue;
        }
        for session in machine["sessions"].as_array().into_iter().flatten() {
            let state = match session["state"].as_str().unwrap_or_default() {
                // Idle since its server started again: what ran was
                // interrupted, not finished. It stays so until it runs.
                "idle" if session["restored"] == true => "restored",
                state => state,
            };
            let title = session["title"]
                .as_str()
                .filter(|t| !t.trim().is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| {
                    let cwd = session["cwd"].as_str().unwrap_or_default();
                    cwd.rsplit(['/', '\\'])
                        .find(|p| !p.is_empty())
                        .unwrap_or("Session")
                        .to_string()
                });
            out.insert(
                (
                    id.to_string(),
                    session["id"].as_str().unwrap_or_default().to_string(),
                ),
                (
                    state.to_string(),
                    title,
                    name.to_string(),
                    session["generation"].as_u64().unwrap_or_default(),
                ),
            );
        }
    }
    out
}

/// What changed between `before` and `after` that is worth a notification:
/// a session now waiting for its owner (or again, on another question), stopped
/// with an error, or done working. A session first seen says nothing.
pub fn changes(before: &States, after: &States) -> Vec<((String, String), Change)> {
    let mut out = Vec::new();
    for (key, (state, .., now)) in after {
        let Some((was, .., then)) = before.get(key) else {
            continue;
        };
        let change = match (was.as_str(), state.as_str()) {
            (was, "waiting") if was != "waiting" || now != then => Change::NeedsYou,
            (was, "error") if was != "error" => Change::Failed,
            ("working", "idle") => Change::Finished,
            _ => continue,
        };
        out.push((key.clone(), change));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// How long a session must stay idle before "Finished" is sent, or waiting
/// for its owner before "Needs you" is. A turn that ends and starts again
/// within it (a background agent's result waking the agent) never finished,
/// and a question answered within it needs nobody. The desktop alert holds
/// "Finished" the same time (`gentle_core::alert_timing::FINISHED_GRACE`; the
/// server has no core).
pub const GRACE: Duration = Duration::from_secs(10);

/// "Finished" and "Needs you" changes waiting out [`GRACE`]: which, when each
/// is due (none while its machine is silent), and the generation of the state
/// that armed it.
#[derive(Default)]
pub struct Held(HashMap<(String, String), (Change, Option<Instant>, u64)>);

impl Held {
    /// Takes the `found` changes of the `after` states, sampled between
    /// `began` and `ended`, and returns those to send now, "Finished" last:
    /// "Failed" at once, a held one once its window ends with the session
    /// still in its state. One whose session left it is dropped; one of a
    /// machine in `silent` waits its whole window again once the machine
    /// lists the session.
    pub fn settle(
        &mut self,
        found: Vec<((String, String), Change)>,
        after: &States,
        silent: &HashSet<String>,
        (began, ended): (Instant, Instant),
    ) -> Vec<((String, String), Change)> {
        let mut out = Vec::new();
        // A window starts once the state was seen, and is over only if it was
        // before the sample: a deadline that falls during it is judged on the
        // next wake.
        let due_at = Some(ended + GRACE);
        for (key, change) in found {
            if change == Change::Failed {
                self.0.remove(&key);
                out.push((key, change));
            } else {
                let generation = after.get(&key).map_or(0, |state| state.3);
                self.0.insert(key, (change, due_at, generation));
            }
        }
        self.0.retain(|key, (change, due, armed)| {
            if silent.contains(&key.0) {
                *due = None;
                return true;
            }
            let Some((state, .., generation)) = after.get(key) else {
                return false;
            };
            if state != change.state() {
                return false;
            }
            // In that state again after more changes than it was armed at: it
            // worked in between, unseen.
            if generation != armed || due.is_none() {
                (*due, *armed) = (due_at, *generation);
            }
            let over = due.is_some_and(|due| due <= began);
            if over {
                out.push((key.clone(), change.clone()));
            }
            !over
        });
        out.sort_by(|(a, x), (b, y)| (*x == Change::Finished, a).cmp(&(*y == Change::Finished, b)));
        out
    }

    /// When the earliest held change is due.
    pub fn next_due(&self) -> Option<Instant> {
        self.0.values().filter_map(|(_, due, _)| *due).min()
    }
}

/// What the notifier knows of the sessions between two samples.
struct Watch {
    /// As last listed; a silent machine's stay, to compare with when it lists
    /// them again.
    known: States,
    held: Held,
    /// The sessions said to need their owner and not answered yet, with the
    /// title and machine name said and the generation that waited.
    asked: HashMap<(String, String), (String, String, u64)>,
}

impl Watch {
    fn new(machines: &Value) -> Self {
        Self {
            known: states(machines),
            held: Held::default(),
            asked: HashMap::new(),
        }
    }

    /// What to send now that `machines` were sampled between the `sampled`
    /// instants.
    fn take(
        &mut self,
        machines: &Value,
        sampled: (Instant, Instant),
    ) -> Vec<((String, String), Change)> {
        let after = states(machines);
        let silent: HashSet<String> = machines
            .as_array()
            .into_iter()
            .flatten()
            .filter(|machine| silent(machine))
            .map(|machine| machine["id"].as_str().unwrap_or_default().to_string())
            .collect();
        let found = changes(&self.known, &after);
        let out = self.held.settle(found, &after, &silent, sampled);
        self.known
            .retain(|(machine, _), _| silent.contains(machine));
        self.known.extend(after);
        out
    }

    /// The [`withdrawal`] of each "Needs you" said whose session no longer
    /// waits on it, once each. A silent machine's still does, as last known.
    fn answered(&mut self) -> Vec<Value> {
        let known = &self.known;
        let mut out = Vec::new();
        self.asked.retain(|key, (title, machine_name, asked)| {
            let waits = known
                .get(key)
                .is_some_and(|state| state.0 == Change::NeedsYou.state() && state.3 == *asked);
            if !waits {
                out.push(withdrawal(key, (title, machine_name), *asked));
            }
            waits
        });
        out
    }
}

/// The notification for `change` of a session: its title and state only.
pub fn message(
    (machine, session): &(String, String),
    (title, machine_name): (&str, &str),
    change: &Change,
    question: Option<&str>,
) -> Value {
    let state = match change {
        Change::NeedsYou => "Needs you",
        Change::Failed => "Stopped with an error",
        Change::Finished => "Finished",
    };
    json!({
        "title": title,
        "body": format!("{state} · {machine_name}"),
        "state": change.state(),
        "machine": machine,
        "session": session,
        // The yes/no question Approve and Deny answer, that one alone.
        "confirm": question.is_some(),
        "question": question,
    })
}

/// What takes a session's "Needs you" off the phone (`sw.js`), the one whose
/// message carried this `asked`; its title and state only. A phone whose
/// service worker is from before this shows it.
fn withdrawal(
    (machine, session): &(String, String),
    (title, machine_name): (&str, &str),
    asked: u64,
) -> Value {
    json!({
        "title": title,
        "body": format!("Answered · {machine_name}"),
        "state": "answered",
        "machine": machine,
        "session": session,
        "asked": asked,
    })
}

/// Sends to every subscription, dropping the ones the service says are gone.
pub struct Sender {
    pub vapid: Vapid,
    pub store: Store,
    agent: ureq::Agent,
}

/// The HTTPS client notifications go out with: the platform's roots, 20 s
/// at most, a status that isn't 2xx answered rather than failed.
pub fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(20)))
        .build()
        .into()
}

impl Sender {
    pub fn new(state: &Path) -> Result<Self> {
        Ok(Self {
            vapid: Vapid::load(state)?,
            store: Store::load(state),
            agent: agent(),
        })
    }

    /// `message` to every phone; how many took it.
    pub fn send_all(&self, message: &Value, urgent: bool) -> usize {
        self.send_each(self.store.list(), message, urgent)
    }

    /// A [`withdrawal`] to every phone that may take one.
    fn withdraw(&self, message: &Value) {
        let mut phones = self.store.list();
        phones.retain(|phone| !phone.must_show());
        self.send_each(phones, message, false);
    }

    fn send_each(&self, phones: Vec<Subscription>, message: &Value, urgent: bool) -> usize {
        let payload = message.to_string();
        let mut sent = 0;
        for subscription in phones {
            match self.send(&subscription, payload.as_bytes(), urgent) {
                Delivery::Delivered => sent += 1,
                Delivery::Gone => {
                    eprintln!("phone access: a push subscription is gone; dropped");
                    let _ = self.store.remove(&subscription.endpoint);
                }
                Delivery::Failed(why) => eprintln!("phone access: could not push: {why}"),
            }
        }
        sent
    }

    /// `message` to the subscription at `endpoint` alone: a phone's test.
    pub fn send_to(&self, endpoint: &str, message: &Value) -> Result<(), String> {
        let subscription = self
            .store
            .list()
            .into_iter()
            .find(|s| s.endpoint == endpoint)
            .ok_or("this phone isn't subscribed")?;
        match self.send(&subscription, message.to_string().as_bytes(), false) {
            Delivery::Delivered => Ok(()),
            Delivery::Gone => {
                let _ = self.store.remove(endpoint);
                Err("the push service says this subscription is gone; turn notifications off and on".into())
            }
            Delivery::Failed(why) => Err(why),
        }
    }

    fn send(&self, subscription: &Subscription, payload: &[u8], urgent: bool) -> Delivery {
        let attempt = || -> Result<u16> {
            let rng = SystemRandom::new();
            let mut salt = [0u8; 16];
            rng.fill(&mut salt).map_err(|_| anyhow!("no randomness"))?;
            let ephemeral = agreement::EphemeralPrivateKey::generate(&agreement::ECDH_P256, &rng)
                .map_err(|_| anyhow!("no key"))?;
            let body = encrypt(payload, subscription, salt, ephemeral)?;
            let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
            let response = self
                .agent
                .post(&subscription.endpoint)
                .header(
                    "Authorization",
                    self.vapid.authorization(&subscription.endpoint, now)?,
                )
                .header("TTL", TTL_SECONDS.to_string())
                .header("Urgency", if urgent { "high" } else { "normal" })
                .header("Content-Encoding", "aes128gcm")
                .header("Content-Type", "application/octet-stream")
                .send(&body[..])?;
            Ok(response.status().as_u16())
        };
        match attempt() {
            Ok(200..=299) => Delivery::Delivered,
            Ok(404 | 410) => Delivery::Gone,
            Ok(status) => Delivery::Failed(format!("the push service answered {status}")),
            Err(error) => Delivery::Failed(format!("{error:#}")),
        }
    }
}

/// What became of one message.
enum Delivery {
    Delivered,
    /// The push service says this subscription no longer exists.
    Gone,
    Failed(String),
}

/// Watch `hub` and notify every phone, and every channel `state` keeps
/// (`notify.rs`), of what needs its owner, until the hub stops.
pub fn notify(hub: Arc<Hub>, sender: Arc<Sender>, state: PathBuf) {
    let changes_seen = hub.watch();
    let mut watch = Watch::new(&hub.machines());
    loop {
        // Wake for a change, or when a held one is due.
        let alive = match watch.held.next_due() {
            Some(due) => !matches!(
                changes_seen.recv_timeout(due.saturating_duration_since(Instant::now())),
                Err(mpsc::RecvTimeoutError::Disconnected)
            ),
            None => changes_seen.recv().is_ok(),
        };
        if !alive {
            break;
        }
        let began = Instant::now();
        let machines = hub.machines();
        let found = watch.take(&machines, (began, Instant::now()));
        let answered = watch.answered();
        // Read as they are now: the owner may have changed them.
        let channels = crate::notify::Channels::load(&state);
        let targets = channels.targets(!sender.store.list().is_empty());
        if !found.is_empty() && !targets.is_empty() {
            // For ntfy's link to the session; read once for them all.
            let tailnet = channels
                .ntfy
                .as_ref()
                .and_then(|_| crate::notify::tailnet_name());
            for (key, change) in found {
                let (_, title, machine_name, generation) = &watch.known[&key];
                // Approve and Deny on the notification for a yes/no question.
                let question = (change == Change::NeedsYou)
                    .then(|| hub.confirm_question(&key.0, &key.1))
                    .flatten();
                let mut message =
                    message(&key, (title, machine_name), &change, question.as_deref());
                let urgent = change == Change::NeedsYou;
                if urgent {
                    message["asked"] = json!(generation);
                    let said = (title.clone(), machine_name.clone(), *generation);
                    watch.asked.insert(key.clone(), said);
                }
                crate::notify::fan_out(&targets, |channel| match channel {
                    NotifyChannel::Push => {
                        sender.send_all(&message, urgent);
                        Ok(())
                    }
                    NotifyChannel::Ntfy => match &channels.ntfy {
                        Some(ntfy) => crate::notify::send(
                            &sender.agent,
                            &crate::notify::ntfy_post(ntfy, &message, tailnet.as_deref()),
                        ),
                        None => Ok(()),
                    },
                });
            }
        }
        // Last: nobody waits for these.
        for message in answered {
            sender.withdraw(&message);
        }
    }
}

/// Run [`notify`] on its own thread.
pub fn start(
    hub: Arc<Hub>,
    sender: Arc<Sender>,
    state: PathBuf,
) -> Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name("web-push".into())
        .spawn(move || notify(hub, sender, state))
        .context("could not start notifications")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn machines(state: &str) -> Value {
        json!([{"id": "mac", "name": "mac", "status": "connected", "sessions": [
            {"id": "s1", "title": "", "cwd": "/Users/me/work/gentle-pi", "state": state},
        ]}])
    }

    /// Settled at one instant, every machine listing its sessions.
    fn settle(
        held: &mut Held,
        found: Vec<((String, String), Change)>,
        after: &States,
        at: Instant,
    ) -> Vec<((String, String), Change)> {
        held.settle(found, after, &HashSet::new(), (at, at))
    }

    #[test]
    fn a_session_that_needs_you_fails_or_finishes_is_worth_a_notification() {
        let key = ("mac".to_string(), "s1".to_string());
        let at = |state| states(&machines(state));
        assert_eq!(
            changes(&at("working"), &at("waiting")),
            vec![(key.clone(), Change::NeedsYou)]
        );
        assert_eq!(
            changes(&at("waiting"), &at("error")),
            vec![(key.clone(), Change::Failed)]
        );
        assert_eq!(
            changes(&at("working"), &at("idle")),
            vec![(key.clone(), Change::Finished)]
        );
        assert_eq!(changes(&at("waiting"), &at("working")), vec![]);
        assert_eq!(changes(&at("idle"), &at("idle")), vec![]);
        assert_eq!(
            changes(&States::new(), &at("waiting")),
            vec![],
            "first seen"
        );
        // Its title is its folder's name when it has none; title and state only.
        let after = at("waiting");
        let (_, title, name, _) = &after[&key];
        let message = message(&key, (title, name), &Change::NeedsYou, Some("q1"));
        assert_eq!(message["title"], "gentle-pi");
        assert_eq!(message["body"], "Needs you · mac");
        assert_eq!(
            (&message["confirm"], &message["question"]),
            (&json!(true), &json!("q1"))
        );
        // An unreachable machine says nothing of its sessions.
        let mut gone = machines("waiting");
        gone[0]["status"] = json!("unreachable");
        assert_eq!(changes(&at("working"), &states(&gone)), vec![]);
    }

    #[test]
    fn a_finished_session_is_announced_only_if_it_stays_idle_for_the_grace() {
        let key = ("mac".to_string(), "s1".to_string());
        let at = |state| states(&machines(state));
        let t = Instant::now();
        let step = |held: &mut Held, from, to, secs| {
            let after = at(to);
            settle(
                held,
                changes(&at(from), &after),
                &after,
                t + Duration::from_secs(secs),
            )
        };
        // Back to working within the window: nothing is ever sent.
        let mut held = Held::default();
        assert_eq!(step(&mut held, "working", "idle", 0), vec![]);
        assert_eq!(step(&mut held, "idle", "working", 1), vec![]);
        assert_eq!(step(&mut held, "working", "working", 11), vec![]);
        assert_eq!(held.next_due(), None);
        // Still idle when the window ends: sent once, then never again.
        let mut held = Held::default();
        assert_eq!(step(&mut held, "working", "idle", 0), vec![]);
        assert_eq!(held.next_due(), Some(t + GRACE));
        assert_eq!(step(&mut held, "idle", "idle", 9), vec![]);
        assert_eq!(
            step(&mut held, "idle", "idle", 10),
            vec![(key.clone(), Change::Finished)]
        );
        assert_eq!(step(&mut held, "idle", "idle", 20), vec![]);
        // An error while held: only that, at once.
        let mut held = Held::default();
        assert_eq!(step(&mut held, "working", "idle", 0), vec![]);
        assert_eq!(
            step(&mut held, "working", "error", 1),
            vec![(key, Change::Failed)]
        );
        assert_eq!(held.next_due(), None);
    }

    #[test]
    fn a_question_is_announced_only_if_it_stays_unanswered_for_the_grace() {
        let key = ("mac".to_string(), "s1".to_string());
        let at = |state| states(&machines(state));
        let t = Instant::now();
        let step = |held: &mut Held, from, to, secs| {
            let after = at(to);
            settle(
                held,
                changes(&at(from), &after),
                &after,
                t + Duration::from_secs(secs),
            )
        };
        // Answered within the window: nothing is ever sent.
        let mut held = Held::default();
        assert_eq!(step(&mut held, "working", "waiting", 0), vec![]);
        assert_eq!(step(&mut held, "waiting", "working", 9), vec![]);
        assert_eq!(step(&mut held, "working", "working", 11), vec![]);
        assert_eq!(held.next_due(), None);
        // Asked while a "Finished" is held, and still waiting when its own
        // window ends: that alone, once.
        assert_eq!(step(&mut held, "working", "idle", 20), vec![]);
        assert_eq!(step(&mut held, "idle", "waiting", 25), vec![]);
        assert_eq!(step(&mut held, "waiting", "waiting", 34), vec![]);
        assert_eq!(
            step(&mut held, "waiting", "waiting", 35),
            vec![(key.clone(), Change::NeedsYou)]
        );
        assert_eq!(step(&mut held, "waiting", "waiting", 50), vec![]);
        // Failed while it waits: at once, and only that.
        assert_eq!(step(&mut held, "working", "waiting", 60), vec![]);
        assert_eq!(
            step(&mut held, "waiting", "error", 61),
            vec![(key, Change::Failed)]
        );
        assert_eq!(held.next_due(), None);
    }

    #[test]
    fn a_question_said_is_taken_back_once_it_is_answered() {
        let key = ("mac".to_string(), "s1".to_string());
        let t = Instant::now();
        // Waiting for the `generation`th time.
        let waiting = |generation: u64| {
            let mut list = machines("waiting");
            list[0]["sessions"][0]["generation"] = json!(generation);
            list
        };
        let asked = || {
            let mut watch = Watch::new(&waiting(7));
            let said = ("gentle-pi".to_string(), "mac".to_string(), 7);
            watch.asked.insert(key.clone(), said);
            assert_eq!(watch.answered(), Vec::<Value>::new(), "still waiting");
            watch
        };
        let taken_back = vec![json!({
            "title": "gentle-pi", "body": "Answered · mac", "state": "answered",
            "machine": "mac", "session": "s1", "asked": 7,
        })];
        let mut closed = machines("idle");
        closed[0]["sessions"] = json!([]);
        for list in [machines("working"), machines("idle"), closed, json!([])] {
            let mut watch = asked();
            watch.take(&list, (t, t));
            assert_eq!(watch.answered(), taken_back, "{list}");
            assert_eq!(watch.answered(), Vec::<Value>::new(), "once: {list}");
        }
        // Out of reach: it may still wait.
        let mut gone = machines("working");
        gone[0]["status"] = json!("unreachable");
        let mut watch = asked();
        watch.take(&gone, (t, t));
        assert_eq!(watch.answered(), Vec::<Value>::new());
        watch.take(&machines("working"), (t, t));
        assert_eq!(watch.answered(), taken_back);
        // Answered and asked again unseen: the first one goes, the second is
        // said once it waited its own window.
        let mut watch = asked();
        assert_eq!(watch.take(&waiting(7), (t, t)), vec![]);
        assert_eq!(watch.answered(), Vec::<Value>::new());
        assert_eq!(watch.take(&waiting(9), (t, t)), vec![]);
        assert_eq!(watch.answered(), taken_back);
        let due = t + GRACE;
        assert_eq!(
            watch.take(&waiting(9), (due, due)),
            vec![(key.clone(), Change::NeedsYou)]
        );
    }

    #[test]
    fn a_finished_session_that_worked_unseen_waits_its_grace_again() {
        let key = ("mac".to_string(), "s1".to_string());
        // Its state, how many times it changed state, and its `since`.
        let at = |state, generation: u64, since: u64| {
            let mut list = machines(state);
            list[0]["sessions"][0]["generation"] = json!(generation);
            list[0]["sessions"][0]["since"] = json!(since);
            states(&list)
        };
        let t = Instant::now();
        let secs = Duration::from_secs;
        let mut held = Held::default();
        let after = at("idle", 2, 100);
        assert_eq!(
            settle(&mut held, changes(&at("working", 1, 50), &after), &after, t),
            vec![]
        );
        // Idle-only activity moves `since`, not the generation: the deadline
        // stands.
        let after = at("idle", 2, 7_000);
        assert_eq!(settle(&mut held, vec![], &after, t + secs(6)), vec![]);
        assert_eq!(held.next_due(), Some(t + GRACE));
        // The hub handed over idle again, its working interval never seen
        // (two changes in the same millisecond): the old deadline no longer
        // counts.
        let after = at("idle", 4, 7_000);
        assert_eq!(settle(&mut held, vec![], &after, t + secs(8)), vec![]);
        assert_eq!(settle(&mut held, vec![], &after, t + secs(10)), vec![]);
        assert_eq!(held.next_due(), Some(t + secs(8) + GRACE));
        assert_eq!(
            settle(&mut held, vec![], &after, t + secs(18)),
            vec![(key, Change::Finished)]
        );
    }

    #[test]
    fn a_finish_held_while_its_machine_is_silent_waits_until_it_lists_the_session() {
        let key = ("mac".to_string(), "s1".to_string());
        let at = |state, status, current: bool| {
            let mut list = machines(state);
            list[0]["status"] = json!(status);
            list[0]["sessionsKnown"] = json!(current);
            list
        };
        let listed = |state| at(state, "connected", true);
        let t = Instant::now();
        let secs = Duration::from_secs;
        let take =
            |watch: &mut Watch, list: &Value, s| watch.take(list, (t + secs(s), t + secs(s)));
        // Lost during the window, and back with the hub still showing the
        // last known list: nothing is due until the machine lists it.
        let held = || {
            let mut watch = Watch::new(&listed("working"));
            assert_eq!(take(&mut watch, &listed("idle"), 0), vec![]);
            assert_eq!(
                take(&mut watch, &at("idle", "unreachable", false), 5),
                vec![]
            );
            assert_eq!(watch.held.next_due(), None);
            assert_eq!(
                take(&mut watch, &at("idle", "connected", false), 20),
                vec![]
            );
            assert_eq!(watch.held.next_due(), None);
            watch
        };
        // Still idle: the whole window again, then sent once.
        let mut watch = held();
        assert_eq!(take(&mut watch, &listed("idle"), 21), vec![]);
        assert_eq!(watch.held.next_due(), Some(t + secs(21) + GRACE));
        assert_eq!(
            take(&mut watch, &listed("idle"), 31),
            vec![(key.clone(), Change::Finished)]
        );
        // Working again, restored, or gone: it never finished.
        let mut restored = listed("idle");
        restored[0]["sessions"][0]["restored"] = json!(true);
        let mut closed = listed("idle");
        closed[0]["sessions"] = json!([]);
        for list in [listed("working"), restored, closed, json!([])] {
            let mut watch = held();
            assert_eq!(take(&mut watch, &list, 21), vec![], "{list}");
            assert_eq!(watch.held.next_due(), None, "{list}");
        }
        // What changed while it was silent is said once it lists it.
        let mut watch = Watch::new(&listed("working"));
        assert_eq!(
            take(&mut watch, &at("idle", "unreachable", false), 0),
            vec![]
        );
        assert_eq!(
            take(&mut watch, &listed("error"), 5),
            vec![(key.clone(), Change::Failed)]
        );
        // A question once it stays unanswered for its whole window.
        assert_eq!(take(&mut watch, &listed("waiting"), 6), vec![]);
        assert_eq!(
            take(&mut watch, &at("waiting", "unreachable", false), 7),
            vec![]
        );
        assert_eq!(take(&mut watch, &listed("waiting"), 20), vec![]);
        assert_eq!(
            take(&mut watch, &listed("waiting"), 30),
            vec![(key, Change::NeedsYou)]
        );
    }

    #[test]
    fn the_window_starts_after_the_sample_and_ends_before_it() {
        let key = ("mac".to_string(), "s1".to_string());
        let t = Instant::now();
        let secs = Duration::from_secs;
        let mut watch = Watch::new(&machines("working"));
        let idle = machines("idle");
        // The sample took nine seconds: idle may be only as old as its end.
        assert_eq!(watch.take(&idle, (t, t + secs(9))), vec![]);
        assert_eq!(watch.held.next_due(), Some(t + secs(9) + GRACE));
        // Due during this one: judged on the next.
        assert_eq!(watch.take(&idle, (t + secs(18), t + secs(20))), vec![]);
        assert_eq!(
            watch.take(&idle, (t + secs(20), t + secs(20))),
            vec![(key, Change::Finished)]
        );
    }

    #[test]
    fn a_session_that_needs_you_is_said_before_one_that_finished() {
        let list = |first: &str, second: &str| {
            let mut list = machines(first);
            let mut other = list[0]["sessions"][0].clone();
            other["id"] = json!("s2");
            other["state"] = json!(second);
            list[0]["sessions"].as_array_mut().unwrap().push(other);
            list
        };
        let t = Instant::now();
        let mut watch = Watch::new(&list("working", "working"));
        assert_eq!(watch.take(&list("idle", "waiting"), (t, t)), vec![]);
        let due = t + GRACE;
        let key = |id: &str| ("mac".to_string(), id.to_string());
        assert_eq!(
            watch.take(&list("idle", "waiting"), (due, due)),
            vec![(key("s2"), Change::NeedsYou), (key("s1"), Change::Finished)]
        );
    }

    #[test]
    fn a_session_restored_after_a_restart_never_finished() {
        let key = ("mac".to_string(), "s1".to_string());
        // Listed as `state`, restored or not (the server clears it when the
        // session runs again).
        let at = |state, restored: bool| {
            let mut list = machines(state);
            list[0]["sessions"][0]["restored"] = json!(restored);
            states(&list)
        };
        let t = Instant::now();
        let secs = Duration::from_secs;
        let step = |held: &mut Held, before: &States, after: &States, at| {
            settle(held, changes(before, after), after, t + secs(at))
        };
        // Its machine's server restarted while it worked.
        let mut held = Held::default();
        let (working, restored) = (at("working", false), at("idle", true));
        assert_eq!(step(&mut held, &working, &restored, 0), vec![]);
        assert_eq!(step(&mut held, &restored, &restored, 10), vec![]);
        // A "Finished" held from before the restart is dropped.
        let idle = at("idle", false);
        assert_eq!(step(&mut held, &working, &idle, 20), vec![]);
        assert_eq!(step(&mut held, &idle, &restored, 25), vec![]);
        assert_eq!(step(&mut held, &restored, &restored, 30), vec![]);
        assert_eq!(held.next_due(), None);
        // Awake again without a run: still nothing. Then it works and ends.
        assert_eq!(step(&mut held, &restored, &idle, 40), vec![]);
        assert_eq!(step(&mut held, &idle, &working, 41), vec![]);
        assert_eq!(step(&mut held, &working, &idle, 42), vec![]);
        assert_eq!(
            step(&mut held, &idle, &idle, 52),
            vec![(key.clone(), Change::Finished)]
        );
        // A restored session that failed or waits is still said.
        assert_eq!(
            step(&mut held, &restored, &at("error", true), 60),
            vec![(key.clone(), Change::Failed)]
        );
        let waiting = at("waiting", true);
        assert_eq!(step(&mut held, &restored, &waiting, 70), vec![]);
        assert_eq!(
            step(&mut held, &waiting, &waiting, 80),
            vec![(key, Change::NeedsYou)]
        );
    }

    #[test]
    fn a_subscription_is_read_as_the_browser_gives_it() {
        let rng = SystemRandom::new();
        let phone = agreement::EphemeralPrivateKey::generate(&agreement::ECDH_P256, &rng).unwrap();
        let key = phone.compute_public_key().unwrap();
        let value = json!({"endpoint": "https://fcm.googleapis.com/fcm/send/abc", "keys": {"p256dh": B64.encode(key.as_ref()), "auth": B64.encode([7u8; 16])}});
        let parsed = Subscription::parse(&value).unwrap();
        assert_eq!(parsed.to_value(), value);
        // Safari's must show a notification for every message.
        assert!(!parsed.must_show());
        let mut safari = value.clone();
        safari["endpoint"] = json!("https://web.push.apple.com/abc");
        assert!(Subscription::parse(&safari).unwrap().must_show());
        let mut plain = value.clone();
        plain["endpoint"] = json!("http://example.com/x");
        assert!(Subscription::parse(&plain).is_err());
        let mut short = value;
        short["keys"]["auth"] = json!(B64.encode([1u8; 8]));
        assert!(Subscription::parse(&short).is_err());
    }

    // RFC 8291 §5: the example's secret, keys, salt and message give its body.
    #[test]
    fn a_message_is_encrypted_as_rfc_8291_says() {
        let d = |text: &str| B64.decode(text).unwrap();
        let subscription = Subscription {
            endpoint: "https://push.example.net/x".into(),
            p256dh: d(
                "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4",
            ),
            auth: d("BTBZMqHH6r4Tts7J_aSIgg"),
        };
        let salt: [u8; 16] = d("DGv6ra1nlYgDCS1FRnbzlw").try_into().unwrap();
        let shared = d("kyrL1jIIOHEzg3sM2ZWRHDRB62YACZhhSlknJ672kSs");
        let ours = d(
            "BP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A8",
        );
        let body = seal(
            b"When I grow up, I want to be a watermelon",
            &subscription,
            salt,
            &shared,
            &ours,
        )
        .unwrap();
        assert_eq!(
            B64.encode(body),
            "DGv6ra1nlYgDCS1FRnbzlwAAEABBBP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A_yl95bQpu6cVPTpK4Mqgkf1CXztLVBSt2Ks3oZwbuwXPXLWyouBWLVWGNWQexSgSxsj_Qulcy4a-fN"
        );
    }

    #[test]
    fn a_vapid_token_names_the_push_service_and_is_signed_by_our_key() {
        let state = std::env::temp_dir().join(format!("gss-push-{}", std::process::id()));
        std::fs::create_dir_all(&state).unwrap();
        let vapid = Vapid::load(&state).unwrap();
        // The same key the next time.
        assert_eq!(Vapid::load(&state).unwrap().public(), vapid.public());
        let header = vapid
            .authorization("https://fcm.googleapis.com/fcm/send/abc", 1000)
            .unwrap();
        let token = header
            .strip_prefix("vapid t=")
            .unwrap()
            .split(", k=")
            .next()
            .unwrap();
        let parts: Vec<_> = token.split('.').collect();
        let claims: Value = serde_json::from_slice(&B64.decode(parts[1]).unwrap()).unwrap();
        assert_eq!(claims["aud"], "https://fcm.googleapis.com");
        assert_eq!(claims["exp"], 1000 + TOKEN_SECONDS);
        let public = B64.decode(vapid.public()).unwrap();
        ring::signature::UnparsedPublicKey::new(&ring::signature::ECDSA_P256_SHA256_FIXED, public)
            .verify(
                format!("{}.{}", parts[0], parts[1]).as_bytes(),
                &B64.decode(parts[2]).unwrap(),
            )
            .unwrap();
        let _ = std::fs::remove_dir_all(state);
    }
}
