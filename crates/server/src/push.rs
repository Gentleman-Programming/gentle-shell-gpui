//! Web Push from the host to the phones that asked for it: when a session
//! needs its owner, stops with an error or finishes, each subscribed phone
//! gets a notification with the session's title and its state, nothing of
//! the conversation (the push service, Google's or Apple's, carries it).
//!
//! The server is its own application server (RFC 8292, VAPID): a P-256 key
//! made on first use, owner-only in `<state>/web-push-key.json`, whose
//! public half the phone subscribes with. Subscriptions live owner-only in
//! `<state>/web-push.json`; one the push service says is gone (404, 410) is
//! dropped. They are of whom phone access let in when they were made
//! ([`Identity`]), and only that one's are ever loaded or sent to. Each
//! message is encrypted for its phone as RFC 8291 says
//! (`aes128gcm`, one record), with `ring`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, anyhow};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use ring::rand::{SecureRandom as _, SystemRandom};
use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair as _};
use ring::{aead, agreement, hkdf};
use serde_json::{Value, json};

use gentle_core::command_center::one_line;
use pi_rpc::remote::proxy::Identity;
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
const DETAIL_TITLE_CHARS: usize = 160;
const DETAIL_PART_CHARS: usize = 60;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Events {
    pub needs_you: bool,
    pub failed: bool,
    pub finished: bool,
}

impl Default for Events {
    fn default() -> Self {
        Self {
            needs_you: true,
            failed: true,
            finished: true,
        }
    }
}

impl Events {
    pub fn parse(value: Option<&Value>) -> Self {
        let on = |name: &str| {
            value
                .and_then(|value| value.get(name))
                .and_then(Value::as_bool)
                .unwrap_or(true)
        };
        Self {
            needs_you: on("needsYou"),
            failed: on("failed"),
            finished: on("finished"),
        }
    }

    pub fn to_value(self) -> Value {
        json!({"needsYou": self.needs_you, "failed": self.failed, "finished": self.finished})
    }

    pub fn allows(self, change: &Change) -> bool {
        match change {
            Change::NeedsYou => self.needs_you,
            Change::Failed => self.failed,
            Change::Finished => self.finished,
        }
    }
}

/// The subscriptions kept in `state` for one identity. In the file, each
/// says whose it is (`"identity"`); one that doesn't, as an older server
/// wrote it, is the default identity's, Tailscale's owner.
pub struct Store {
    file: PathBuf,
    kept: Mutex<Kept>,
}

struct Kept {
    /// Whose `list` is; none while the saved settings can't be used.
    identity: Option<Identity>,
    list: Vec<Entry>,
}

struct Entry {
    subscription: Subscription,
    events: Events,
    details: bool,
}

impl Store {
    /// Those of whom the settings saved in `state` let in.
    pub fn load(state: &Path) -> Self {
        Self::of(state, crate::web::saved_identity(state))
    }

    /// Those of `identity`; the file's others are left out, and dropped
    /// from it when this store is next saved.
    pub fn of(state: &Path, identity: Option<Identity>) -> Self {
        let file = state.join("web-push.json");
        let list = std::fs::read_to_string(&file)
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .and_then(|value| value.as_array().cloned())
            .unwrap_or_default()
            .iter()
            .filter_map(|value| {
                let whose = match value.get("identity") {
                    None => Some(Identity::default()),
                    Some(whose) => Identity::from_json(whose),
                };
                if whose != identity {
                    return None;
                }
                let subscription = Subscription::parse(value).ok()?;
                let events = Events::parse(value.get("events"));
                let details = value["details"] == true;
                Some(Entry {
                    subscription,
                    events,
                    details,
                })
            })
            .collect();
        Self {
            file,
            kept: Mutex::new(Kept { identity, list }),
        }
    }

    pub fn list(&self) -> Vec<Subscription> {
        self.kept
            .lock()
            .unwrap()
            .list
            .iter()
            .map(|e| e.subscription.clone())
            .collect()
    }

    pub fn has(&self, endpoint: &str) -> bool {
        self.kept
            .lock()
            .unwrap()
            .list
            .iter()
            .any(|e| e.subscription.endpoint == endpoint)
    }

    pub fn events(&self, endpoint: &str) -> Option<Events> {
        self.kept
            .lock()
            .unwrap()
            .list
            .iter()
            .find(|e| e.subscription.endpoint == endpoint)
            .map(|e| e.events)
    }

    pub fn details(&self, endpoint: &str) -> Option<bool> {
        self.kept
            .lock()
            .unwrap()
            .list
            .iter()
            .find(|e| e.subscription.endpoint == endpoint)
            .map(|e| e.details)
    }

    pub fn set_events(&self, endpoint: &str, events: Events) -> Result<bool> {
        let mut kept = self.kept.lock().unwrap();
        let Some(at) = kept
            .list
            .iter()
            .position(|e| e.subscription.endpoint == endpoint)
        else {
            return Ok(false);
        };
        let before = kept.list[at].events;
        if before == events {
            return Ok(true);
        }
        kept.list[at].events = events;
        if let Err(error) = self.save(&kept) {
            kept.list[at].events = before;
            return Err(error);
        }
        Ok(true)
    }

    pub fn set_details(&self, endpoint: &str, details: bool) -> Result<bool> {
        let mut kept = self.kept.lock().unwrap();
        let Some(at) = kept
            .list
            .iter()
            .position(|e| e.subscription.endpoint == endpoint)
        else {
            return Ok(false);
        };
        let before = kept.list[at].details;
        if before == details {
            return Ok(true);
        }
        kept.list[at].details = details;
        if let Err(error) = self.save(&kept) {
            kept.list[at].details = before;
            return Err(error);
        }
        Ok(true)
    }

    fn hearing(&self, change: &Change) -> Vec<(Subscription, bool)> {
        self.kept
            .lock()
            .unwrap()
            .list
            .iter()
            .filter(|e| e.events.allows(change))
            .map(|e| (e.subscription.clone(), e.details))
            .collect()
    }

    /// Keep `subscription`, asked for by a request let in as `from`, newest
    /// last; the oldest go past the limit. `false`: this store is another
    /// identity's by now ([`Self::hand_over`]), so it isn't kept.
    pub fn add_from(&self, from: Option<&Identity>, subscription: Subscription) -> Result<bool> {
        let mut kept = self.kept.lock().unwrap();
        if kept.identity.as_ref() != from {
            return Ok(false);
        }
        let (events, details) = kept
            .list
            .iter()
            .find(|e| e.subscription.endpoint == subscription.endpoint)
            .map(|e| (e.events, e.details))
            .unwrap_or_default();
        let list = &mut kept.list;
        list.retain(|e| e.subscription.endpoint != subscription.endpoint);
        list.push(Entry {
            subscription,
            events,
            details,
        });
        let extra = list.len().saturating_sub(MAX_SUBSCRIPTIONS);
        list.drain(..extra);
        self.save(&kept)?;
        Ok(true)
    }

    /// Keep `subscription` as this store's own identity.
    #[cfg(test)]
    pub fn add(&self, subscription: Subscription) -> Result<()> {
        let own = self.kept.lock().unwrap().identity.clone();
        self.add_from(own.as_ref(), subscription).map(|_| ())
    }

    pub fn remove(&self, endpoint: &str) -> Result<()> {
        let mut kept = self.kept.lock().unwrap();
        let before = kept.list.len();
        kept.list.retain(|e| e.subscription.endpoint != endpoint);
        if kept.list.len() == before {
            return Ok(());
        }
        self.save(&kept)
    }

    /// Be `identity`'s from now on: what another one subscribed goes, and a
    /// request let in as another subscribes nothing more. One that can't be
    /// dropped from the file still says there whose it is, so it is never
    /// loaded for `identity`.
    pub fn hand_over(&self, identity: Identity) {
        let mut kept = self.kept.lock().unwrap();
        if kept.identity.as_ref() == Some(&identity) {
            return;
        }
        let dropped = !std::mem::take(&mut kept.list).is_empty();
        kept.identity = Some(identity);
        if dropped && let Err(error) = self.save(&kept) {
            eprintln!("could not drop the previous owner's push subscriptions: {error:#}");
        }
    }

    /// Drop every subscription: the list goes empty in memory and in the
    /// file, which is replaced with an empty one, atomically and owner
    /// only. When the saved owner changes, the phones enrolled for the old
    /// one hear no more. A save that cannot land changes nothing: the list
    /// stays as it was and the error says so — the revocation counts only
    /// once it is durable, so a restart can never reload what it could not
    /// drop.
    pub fn clear(&self) -> Result<()> {
        let mut kept = self.kept.lock().unwrap();
        let before = std::mem::take(&mut kept.list);
        if let Err(error) = self.save(&kept) {
            kept.list = before;
            return Err(error);
        }
        Ok(())
    }

    fn save(&self, kept: &Kept) -> Result<()> {
        let entry = |entry: &Entry| {
            let mut value = entry.subscription.to_value();
            if entry.events != Events::default() {
                value["events"] = entry.events.to_value();
            }
            if entry.details {
                value["details"] = json!(true);
            }
            if kept.identity != Some(Identity::default()) {
                value["identity"] = json!(kept.identity.as_ref().map(Identity::to_json));
            }
            value
        };
        let value = Value::Array(kept.list.iter().map(entry).collect());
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
    pub fn urgent(&self) -> bool {
        matches!(self, Self::NeedsYou)
    }
}

/// The sessions' states in a `machines` list: (machine, session) → what alerts read.
pub type States = std::collections::HashMap<(String, String), Seen>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    pub state: String,
    pub title: String,
    pub machine: String,
    pub cwd: String,
    pub task: Option<String>,
    pub reference: Option<String>,
    pub named: bool,
    /// Whether its last turn failed, while the session it leaves is `idle`.
    pub failed: bool,
    /// Whether it runs on this host: only its folders have its saved names.
    pub host: bool,
}

pub fn states(machines: &Value) -> States {
    let mut out = States::new();
    let text =
        |value: &Value| Some(value.as_str()?.trim().to_string()).filter(|text| !text.is_empty());
    for machine in machines.as_array().into_iter().flatten() {
        let (id, name) = (
            machine["id"].as_str().unwrap_or_default(),
            machine["name"].as_str().unwrap_or_default(),
        );
        let host = machine["host"] == true;
        // A machine out of reach says nothing new of its sessions.
        if machine["status"] != "connected" {
            continue;
        }
        for session in machine["sessions"].as_array().into_iter().flatten() {
            let cwd = session["cwd"].as_str().unwrap_or_default().to_string();
            let state = session["state"].as_str().unwrap_or_default();
            // Why its last turn failed, while it is idle: a failed turn
            // leaves the session idle, as ever.
            let failed = session["failed"].is_string();
            let title = session["title"]
                .as_str()
                .filter(|t| !t.trim().is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| {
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
                Seen {
                    state: state.to_string(),
                    title,
                    machine: name.to_string(),
                    task: text(&session["todo"]["now"]).or_else(|| text(&session["task"])),
                    reference: text(&session["reference"]),
                    named: session["named"] == true,
                    cwd,
                    failed,
                    host,
                },
            );
        }
    }
    out
}

/// What changed between `before` and `after` that is worth a notification:
/// a session now waiting for its owner, stopped with an error, or done
/// working. A turn that ended in a failure is one of the last, though the
/// session it leaves is `idle`. A session first seen says nothing.
pub fn changes(before: &States, after: &States) -> Vec<((String, String), Change)> {
    let mut out = Vec::new();
    for (key, now) in after {
        let Some(was) = before.get(key) else {
            continue;
        };
        let change = match (was.state.as_str(), now.state.as_str()) {
            (was, "waiting") if was != "waiting" => Change::NeedsYou,
            (was, "error") if was != "error" => Change::Failed,
            ("working", "idle") if now.failed => Change::Failed,
            ("working", "idle") => Change::Finished,
            _ => continue,
        };
        out.push((key.clone(), change));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// A literal `PR #N`, `pull request #N`, `issue #N` or `owner/repo#N` in `text`;
/// never a bare `#N`.
pub fn reference(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let tokens: Vec<&str> = lower
        .split(|c: char| !(c.is_ascii_alphanumeric() || "#/._-".contains(c)))
        .map(|token| token.trim_end_matches('.'))
        .filter(|token| !token.is_empty())
        .collect();
    let part = |text: &str| {
        !text.is_empty()
            && text
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
    };
    let digits = |text: &str| !text.is_empty() && text.chars().all(|c| c.is_ascii_digit());
    for (at, token) in tokens.iter().enumerate() {
        let words = &tokens[..at];
        let issue = matches!(words, [.., "issue"]);
        if let Some(number) = token.strip_prefix('#')
            && digits(number)
            && (issue || matches!(words, [.., "pr"] | [.., "pull", "request"]))
        {
            return Some(format!("{} #{number}", if issue { "Issue" } else { "PR" }));
        }
        if let Some((repo, number)) = token.rsplit_once('#')
            && let Some((owner, name)) = repo.split_once('/')
            && digits(number)
            && part(owner)
            && part(name)
        {
            return Some(format!("{owner}/{name}#{number}"));
        }
    }
    None
}

pub fn workspace_label(saved: &[(String, String)], cwd: &str) -> String {
    let key = gentle_core::paths::absolute_folder(cwd).unwrap_or_else(|| cwd.to_string());
    let name = saved.iter().find_map(|(root, name)| {
        let root = gentle_core::paths::absolute_folder(root).unwrap_or_else(|| root.clone());
        same_folder(&root, &key).then(|| name.clone())
    });
    name.unwrap_or_else(|| gentle_core::paths::folder_name(&key).to_string())
}

/// Whether two folders, each spelled as [`gentle_core::paths::absolute_folder`]
/// spells them, are the same one: spelled alike, or one what the other
/// points at (a session reports the folder a link leads to).
fn same_folder(one: &str, other: &str) -> bool {
    one == other
        || matches!(
            (dunce::canonicalize(one), dunce::canonicalize(other)),
            (Ok(one), Ok(other)) if one == other
        )
}

/// `message` for a phone that opted into the workspace, task and reference title.
pub fn detailed(
    mut message: Value,
    seen: &Seen,
    saved: &[(String, String)],
    change: &Change,
) -> Value {
    let part = |text: &str| one_line(text, DETAIL_PART_CHARS);
    // Another machine's folders are its own, whatever they are called here.
    let saved = if seen.host { saved } else { &[] };
    let workspace = part(&workspace_label(saved, &seen.cwd));
    let task = seen.task.as_deref().map(part).unwrap_or_default();
    let name = if seen.named {
        part(&seen.title)
    } else {
        String::new()
    };
    // The bot assignment's reference goes with the task it names: an automatic
    // title comes from the first prompt, so a reference in it is not what a
    // later task is about. A name its owner wrote is the owner's own: the
    // reference in it stays even when the clip cuts it off the name, and is
    // dropped when the clipped name still spells it.
    let written = if seen.named {
        reference(&seen.title)
            .filter(|found| {
                !name
                    .to_ascii_lowercase()
                    .contains(&found.to_ascii_lowercase())
            })
            .unwrap_or_default()
    } else {
        String::new()
    };
    let assigned = part(seen.reference.as_deref().unwrap_or_default());
    let reference = if assigned.is_empty() {
        written
    } else {
        assigned
    };
    let fallback = if !seen.named && task.is_empty() {
        part(&seen.title)
    } else {
        String::new()
    };
    let mut parts: Vec<String> = [workspace, reference, name, task, fallback]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect();
    parts.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    message["title"] = json!(one_line(&parts.join(" · "), DETAIL_TITLE_CHARS));
    let state = match change {
        Change::NeedsYou => "Needs you",
        Change::Failed => "Stopped with an error",
        Change::Finished => "Turn finished",
    };
    let machine = part(&seen.machine);
    message["body"] = json!(if machine.is_empty() {
        state.to_string()
    } else {
        format!("{state} · {machine}")
    });
    message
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
        "state": match change { Change::NeedsYou => "waiting", Change::Failed => "error", Change::Finished => "idle" },
        "machine": machine,
        "session": session,
        // The yes/no question Approve and Deny answer, that one alone.
        "confirm": question.is_some(),
        "question": question,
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

    /// `message` to every phone that chose to hear of `change`, with `detailed` for the ones that
    /// asked for it; how many took it.
    pub fn send_all(&self, message: &Value, detailed: &Value, change: &Change) -> usize {
        let (plain, detailed) = (message.to_string(), detailed.to_string());
        let urgent = change.urgent();
        let mut sent = 0;
        for (subscription, wants_details) in self.store.hearing(change) {
            let payload = if wants_details { &detailed } else { &plain };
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
    let mut before = states(&hub.machines());
    while changes_seen.recv().is_ok() {
        let after = states(&hub.machines());
        let found = changes(&before, &after);
        // Read as they are now: the owner may have changed them.
        let channels = crate::notify::Channels::load(&state);
        let targets = channels.targets(!sender.store.list().is_empty());
        if !found.is_empty() && !targets.is_empty() {
            // For ntfy's link to the session; read once for them all.
            let tailnet = channels
                .ntfy
                .as_ref()
                .and_then(|_| crate::notify::tailnet_name());
            let saved = crate::web::workspaces::labels(&state);
            for (key, change) in found {
                let mut now = after[&key].clone();
                now.task = now
                    .task
                    .or_else(|| before.get(&key).and_then(|was| was.task.clone()));
                // Approve and Deny on the notification for a yes/no question.
                let question = (change == Change::NeedsYou)
                    .then(|| hub.confirm_question(&key.0, &key.1))
                    .flatten();
                let message = message(
                    &key,
                    (&now.title, &now.machine),
                    &change,
                    question.as_deref(),
                );
                let detailed = detailed(message.clone(), &now, &saved, &change);
                crate::notify::fan_out(&targets, |channel| match channel {
                    NotifyChannel::Push => {
                        sender.send_all(&message, &detailed, &change);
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
        before = after;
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

    /// A machine's list with one session of it, `state`, and why its last
    /// turn failed when one did.
    fn machines(state: &str, failed: Option<&str>) -> Value {
        let mut session =
            json!({"id": "s1", "title": "", "cwd": "/Users/me/work/gentle-pi", "state": state});
        if let Some(why) = failed {
            session["failed"] = json!(why);
        }
        json!([{"id": "mac", "name": "mac", "status": "connected", "sessions": [session]}])
    }

    #[test]
    fn a_session_that_needs_you_fails_or_finishes_is_worth_a_notification() {
        let key = ("mac".to_string(), "s1".to_string());
        let at = |state| states(&machines(state, None));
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
        let seen = &after[&key];
        let message = message(
            &key,
            (&seen.title, &seen.machine),
            &Change::NeedsYou,
            Some("q1"),
        );
        assert_eq!(message["title"], "gentle-pi");
        assert_eq!(message["body"], "Needs you · mac");
        assert_eq!(
            (&message["confirm"], &message["question"]),
            (&json!(true), &json!("q1"))
        );
        // An unreachable machine says nothing of its sessions.
        let mut gone = machines("waiting", None);
        gone[0]["status"] = json!("unreachable");
        assert_eq!(changes(&at("working"), &states(&gone)), vec![]);
    }

    #[test]
    fn clearing_drops_every_subscription_in_memory_and_in_the_file() {
        let dir = std::env::temp_dir().join(format!("gss-push-clear-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = Store::load(&dir);
        let phone = |n: u8| Subscription {
            endpoint: format!("https://push.invalid/send/{n}"),
            p256dh: vec![4u8; 65],
            auth: vec![7u8; 16],
        };
        store.add(phone(1)).unwrap();
        store.add(phone(2)).unwrap();
        assert_eq!(store.list().len(), 2);
        assert!(store.has("https://push.invalid/send/1"));
        store.clear().unwrap();
        assert!(store.list().is_empty());
        assert!(!store.has("https://push.invalid/send/1"));
        // The file is empty too, and a store loaded from it has none.
        assert_eq!(
            std::fs::read_to_string(dir.join("web-push.json")).unwrap(),
            "[]"
        );
        assert!(Store::load(&dir).list().is_empty());
        // And it takes new subscriptions again.
        store.add(phone(3)).unwrap();
        assert_eq!(Store::load(&dir).list().len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn handing_over_drops_what_the_previous_owner_subscribed_and_refuses_more() {
        let dir = std::env::temp_dir().join(format!("gss-push-over-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let phone = |n: u8| Subscription {
            endpoint: format!("https://push.invalid/send/{n}"),
            p256dh: vec![4u8; 65],
            auth: vec![7u8; 16],
        };
        let old = Identity::default();
        let new = Identity::from_json(&json!({"header": "x-auth-email", "owner": "b@x"})).unwrap();
        let store = Store::of(&dir, Some(old.clone()));
        store.add(phone(1)).unwrap();
        // The same owner's stay.
        store.hand_over(old.clone());
        assert_eq!(store.list(), [phone(1)]);
        store.hand_over(new.clone());
        assert_eq!(store.list(), []);
        assert_eq!(Store::of(&dir, Some(old.clone())).list(), []);
        assert!(!store.add_from(Some(&old), phone(2)).unwrap());
        assert!(store.add_from(Some(&new), phone(3)).unwrap());
        assert_eq!(Store::of(&dir, Some(new)).list(), [phone(3)]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_clearing_that_cannot_be_persisted_leaves_the_store_as_it_was() {
        let dir = std::env::temp_dir().join(format!("gss-push-clear-fail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = Store::load(&dir);
        store
            .add(Subscription {
                endpoint: "https://push.invalid/send/1".into(),
                p256dh: vec![4u8; 65],
                auth: vec![7u8; 16],
            })
            .unwrap();
        // A directory stands where the subscriptions are saved: the
        // atomic replace of the file cannot land.
        let file = dir.join("web-push.json");
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        assert!(
            store.clear().is_err(),
            "a clearing that cannot be saved is not a clearing"
        );
        assert_eq!(
            store.list().len(),
            1,
            "nothing changes until the clearing is durable"
        );
        // Once the file can be written again, the clearing lands.
        std::fs::remove_dir(&file).unwrap();
        store.clear().unwrap();
        assert!(store.list().is_empty());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "[]");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_subscription_is_read_as_the_browser_gives_it() {
        let rng = SystemRandom::new();
        let phone = agreement::EphemeralPrivateKey::generate(&agreement::ECDH_P256, &rng).unwrap();
        let key = phone.compute_public_key().unwrap();
        let value = json!({"endpoint": "https://fcm.googleapis.com/fcm/send/abc", "keys": {"p256dh": B64.encode(key.as_ref()), "auth": B64.encode([7u8; 16])}});
        let parsed = Subscription::parse(&value).unwrap();
        assert_eq!(parsed.to_value(), value);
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

    fn choices_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gss-push-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn phone_at(endpoint: &str) -> Subscription {
        Subscription {
            endpoint: endpoint.into(),
            p256dh: vec![4u8; 65],
            auth: vec![7u8; 16],
        }
    }

    fn heard(store: &Store, change: &Change) -> Vec<String> {
        store
            .hearing(change)
            .into_iter()
            .map(|(subscription, _)| subscription.endpoint)
            .collect()
    }

    #[test]
    fn a_subscription_saved_before_choices_hears_of_every_event() {
        let dir = choices_dir("legacy-events");
        let endpoint = "https://push.invalid/send/1";
        std::fs::write(
            dir.join("web-push.json"),
            json!([{"endpoint": endpoint, "keys": {
                "p256dh": B64.encode([4u8; 65]), "auth": B64.encode([7u8; 16])}}])
            .to_string(),
        )
        .unwrap();
        let store = Store::load(&dir);
        assert_eq!(store.events(endpoint), Some(Events::default()));
        assert_eq!(store.events("https://push.invalid/send/other"), None);
        for change in [Change::NeedsYou, Change::Failed, Change::Finished] {
            assert_eq!(heard(&store, &change), [endpoint], "{change:?}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn each_subscription_keeps_its_own_events_across_a_restart() {
        let dir = choices_dir("events-persist");
        let (a, b) = ("https://push.invalid/send/a", "https://push.invalid/send/b");
        let store = Store::load(&dir);
        store.add(phone_at(a)).unwrap();
        store.add(phone_at(b)).unwrap();
        let only_needs_you = Events {
            failed: false,
            finished: false,
            ..Events::default()
        };
        assert!(store.set_events(a, only_needs_you).unwrap());
        assert!(
            !store
                .set_events("https://push.invalid/send/none", only_needs_you)
                .unwrap()
        );
        assert_eq!(store.events(a), Some(only_needs_you));
        assert_eq!(store.events(b), Some(Events::default()));
        let saved: Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("web-push.json")).unwrap())
                .unwrap();
        assert_eq!(
            saved[0]["events"],
            json!({"needsYou": true, "failed": false, "finished": false})
        );
        assert!(saved[1].get("events").is_none(), "{saved}");
        store.add(phone_at(a)).unwrap();
        let loaded = Store::load(&dir);
        assert_eq!(loaded.events(a), Some(only_needs_you));
        assert_eq!(loaded.events(b), Some(Events::default()));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_turn_that_failed_reaches_the_device_that_chose_failures_not_the_one_that_chose_finished() {
        let dir = choices_dir("events-failed");
        let failed_only = "https://push.invalid/send/failed";
        let finished_only = "https://push.invalid/send/finished";
        let store = Store::load(&dir);
        for endpoint in [failed_only, finished_only] {
            store.add(phone_at(endpoint)).unwrap();
        }
        let choose = |endpoint: &str, needs_you: bool, is_failed: bool, is_finished: bool| {
            store
                .set_events(
                    endpoint,
                    Events {
                        needs_you,
                        failed: is_failed,
                        finished: is_finished,
                    },
                )
                .unwrap();
        };
        choose(failed_only, false, true, false);
        choose(finished_only, false, false, true);
        let key = ("mac".to_string(), "s1".to_string());
        // A turn that ended well finishes; one whose last turn failed did
        // not, and only the device that chose failures hears of it.
        for (failed, change, hears) in [
            (None, Change::Finished, finished_only),
            (Some("529 overloaded"), Change::Failed, failed_only),
        ] {
            let after = states(&machines("idle", failed));
            assert_eq!(
                changes(&states(&machines("working", None)), &after),
                vec![(key.clone(), change.clone())],
                "{failed:?}"
            );
            assert_eq!(heard(&store, &change), [hears], "{change:?}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn each_device_hears_only_of_the_events_it_chose_and_needs_you_keeps_its_actions() {
        let dir = choices_dir("events-filter");
        let all = "https://push.invalid/send/all";
        let needs = "https://push.invalid/send/needs";
        let failed = "https://push.invalid/send/failed";
        let finished = "https://push.invalid/send/finished";
        let none = "https://push.invalid/send/none";
        let store = Store::load(&dir);
        for endpoint in [all, needs, failed, finished, none] {
            store.add(phone_at(endpoint)).unwrap();
        }
        let choose = |endpoint: &str, needs_you: bool, is_failed: bool, is_finished: bool| {
            store
                .set_events(
                    endpoint,
                    Events {
                        needs_you,
                        failed: is_failed,
                        finished: is_finished,
                    },
                )
                .unwrap();
        };
        choose(needs, true, false, false);
        choose(failed, false, true, false);
        choose(finished, false, false, true);
        choose(none, false, false, false);
        assert_eq!(heard(&store, &Change::NeedsYou), [all, needs]);
        assert_eq!(heard(&store, &Change::Failed), [all, failed]);
        assert_eq!(heard(&store, &Change::Finished), [all, finished]);
        assert!(Change::NeedsYou.urgent());
        assert!(!Change::Failed.urgent());
        assert!(!Change::Finished.urgent());
        let key = ("mac".to_string(), "s1".to_string());
        let needs_you = message(
            &key,
            ("Fix the build", "mac"),
            &Change::NeedsYou,
            Some("q1"),
        );
        assert_eq!(
            (
                &needs_you["state"],
                &needs_you["confirm"],
                &needs_you["question"]
            ),
            (&json!("waiting"), &json!(true), &json!("q1"))
        );
        for change in [Change::Failed, Change::Finished] {
            let other = message(&key, ("Fix the build", "mac"), &change, None);
            assert_eq!(&other["confirm"], &json!(false), "{change:?}");
            assert_eq!(&other["question"], &Value::Null, "{change:?}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_reference_needs_a_literal_issue_or_pr_form_and_never_guesses() {
        assert_eq!(reference("Fixes PR #42").as_deref(), Some("PR #42"));
        assert_eq!(reference("pull request #7 ready").as_deref(), Some("PR #7"));
        assert_eq!(reference("issue #12").as_deref(), Some("Issue #12"));
        assert_eq!(
            reference("see owner/repo#42").as_deref(),
            Some("owner/repo#42")
        );
        assert_eq!(
            reference("issue #5 then PR #9").as_deref(),
            Some("Issue #5")
        );
        for none in [
            "#42",
            "PR 42",
            "review #42",
            "PR #42abc",
            "https://github.com/o/r/pull/42",
            "",
            "no refs",
        ] {
            assert_eq!(reference(none), None, "{none}");
        }
    }

    fn seen_of(named: bool, title: &str, task: Option<&str>, reference: Option<&str>) -> Seen {
        Seen {
            state: "waiting".into(),
            title: title.into(),
            machine: "Example host".into(),
            cwd: "/work/Example App".into(),
            task: task.map(str::to_string),
            reference: reference.map(str::to_string),
            named,
            failed: false,
            host: true,
        }
    }

    #[test]
    fn the_detailed_format_names_workspace_reference_task_and_keeps_state_and_actions() {
        let key = ("mac".to_string(), "s1".to_string());
        let base = |change: &Change| message(&key, ("Fix the build", "mac"), change, Some("q1"));
        let review = seen_of(
            false,
            "Fix the build",
            Some("Review checkout"),
            Some("PR #42"),
        );
        let out = detailed(base(&Change::NeedsYou), &review, &[], &Change::NeedsYou);
        assert_eq!(out["title"], "Example App · PR #42 · Review checkout");
        assert_eq!(out["body"], "Needs you · Example host");
        assert_eq!(
            (
                &out["state"],
                &out["machine"],
                &out["session"],
                &out["confirm"],
                &out["question"]
            ),
            (
                &json!("waiting"),
                &json!("mac"),
                &json!("s1"),
                &json!(true),
                &json!("q1")
            )
        );
        let manual = seen_of(true, "Auth refactor", Some("Review checkout"), None);
        let out = detailed(base(&Change::NeedsYou), &manual, &[], &Change::NeedsYou);
        assert_eq!(
            out["title"],
            "Example App · Auth refactor · Review checkout"
        );
        let bare = Seen {
            cwd: String::new(),
            ..seen_of(false, "Fix the build", None, None)
        };
        let out = detailed(base(&Change::NeedsYou), &bare, &[], &Change::NeedsYou);
        assert_eq!(out["title"], "Fix the build");
        let untitled = seen_of(false, "Example App", None, None);
        let out = detailed(base(&Change::NeedsYou), &untitled, &[], &Change::NeedsYou);
        assert_eq!(out["title"], "Example App");
    }

    #[test]
    fn a_finished_turn_is_not_a_successful_task_and_stale_references_clear() {
        let key = ("mac".to_string(), "s1".to_string());
        let base = || message(&key, ("Review PR #42", "mac"), &Change::Finished, None);
        let first = seen_of(false, "Review PR #42", Some("Review checkout"), None);
        let out = detailed(base(), &first, &[], &Change::Finished);
        // Its title says PR #42, but that is its name, not what its task is.
        assert_eq!(out["title"], "Example App · Review checkout");
        assert_eq!(out["body"], "Turn finished · Example host");
        assert_eq!(out["state"], "idle");
        let second = Seen {
            title: "Review auth".into(),
            task: Some("Write tests".into()),
            ..first
        };
        let out = detailed(base(), &second, &[], &Change::Finished);
        assert_eq!(out["title"], "Example App · Write tests");
    }

    #[test]
    fn the_detailed_format_clips_the_task_and_leaks_no_path_or_prompt() {
        let key = ("mac".to_string(), "s1".to_string());
        let base = || message(&key, ("Fix", "mac"), &Change::Failed, None);
        let long = format!("{}SECRET", "word ".repeat(500));
        let seen = Seen {
            state: "idle".into(),
            title: "Fix".into(),
            machine: "mac".into(),
            cwd: "/Users/me/private/Example App".into(),
            task: Some(long),
            reference: None,
            named: false,
            failed: false,
            host: true,
        };
        let out = detailed(base(), &seen, &[], &Change::Failed);
        let title = out["title"].as_str().unwrap();
        assert!(title.chars().count() <= DETAIL_TITLE_CHARS + 1, "{title}");
        assert!(out["body"].as_str().unwrap().chars().count() <= 200);
        let text = out.to_string();
        for leak in ["/Users/me", "SECRET"] {
            assert!(!text.contains(leak), "{text}");
        }
    }

    #[test]
    fn the_hosts_workspace_labels_stay_on_its_own_sessions() {
        let list = |host: bool| {
            json!([{"id": "mac", "name": "mac", "host": host, "status": "connected",
                "sessions": [{"id": "s1", "title": "Fix the build", "cwd": "/work/Example App",
                    "state": "working"}]}])
        };
        let saved = [("/work/Example App".to_string(), "Payments".to_string())];
        let key = ("mac".to_string(), "s1".to_string());
        let base = || message(&key, ("Fix the build", "mac"), &Change::NeedsYou, None);
        // The host's own workspace, saved here under that name.
        let here = states(&list(true));
        let out = detailed(base(), &here[&key], &saved, &Change::NeedsYou);
        assert_eq!(out["title"], "Payments · Fix the build");
        // Another machine's folder of the same name is not this host's.
        let away = states(&list(false));
        let out = detailed(base(), &away[&key], &saved, &Change::NeedsYou);
        assert_eq!(out["title"], "Example App · Fix the build");
    }

    #[test]
    fn an_old_automatic_title_does_not_lend_its_reference_to_a_new_task() {
        let key = ("mac".to_string(), "s1".to_string());
        let base = || message(&key, ("Fix the build", "mac"), &Change::NeedsYou, None);
        // The automatic title came from the first prompt; the to-do moved on.
        let moved = seen_of(false, "Review PR #42", Some("Fix issue #7"), None);
        let out = detailed(base(), &moved, &[], &Change::NeedsYou);
        assert_eq!(out["title"], "Example App · Fix issue #7");
        // The bot assignment's own reference stays with its task.
        let assigned = seen_of(
            false,
            "Review PR #42",
            Some("Review checkout"),
            Some("PR #42"),
        );
        let out = detailed(base(), &assigned, &[], &Change::NeedsYou);
        assert_eq!(out["title"], "Example App · PR #42 · Review checkout");
        // A name its owner wrote stays as it is, reference and all.
        let named = seen_of(true, "PR #42 review", None, None);
        let out = detailed(base(), &named, &[], &Change::NeedsYou);
        assert_eq!(out["title"], "Example App · PR #42 review");
    }

    #[test]
    fn a_manual_name_keeps_the_reference_the_clip_cuts_off() {
        let key = ("mac".to_string(), "s1".to_string());
        let base = || message(&key, ("Fix the build", "mac"), &Change::NeedsYou, None);
        // A name its owner wrote, long enough that the clip cuts `PR #42` off.
        let long = "Review checkout integration and payment retry behavior for PR #42";
        let named = seen_of(true, long, None, None);
        let out = detailed(base(), &named, &[], &Change::NeedsYou);
        assert_eq!(
            out["title"],
            "Example App · PR #42 · Review checkout integration and payment retry behavior for P…"
        );
        // The bot assignment's reference still goes with its task.
        let assigned = seen_of(true, long, Some("Fix issue #7"), Some("Issue #7"));
        let out = detailed(base(), &assigned, &[], &Change::NeedsYou);
        assert_eq!(
            out["title"],
            "Example App · Issue #7 · Review checkout integration and payment retry behavior for P… · Fix issue #7"
        );
        // An automatic title says nothing of a later task, long or short.
        let auto = seen_of(false, long, Some("Fix issue #7"), None);
        let out = detailed(base(), &auto, &[], &Change::NeedsYou);
        assert_eq!(out["title"], "Example App · Fix issue #7");
    }

    #[test]
    fn a_workspace_label_matches_the_saved_folder_through_its_canonical_path() {
        let dir = std::env::temp_dir().join(format!("gss-push-label-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("folder")).unwrap();
        std::fs::create_dir_all(dir.join("work")).unwrap();
        let work = dir.join("work");
        // Saved through a path that is not the canonical one, as a link is.
        let saved = [(
            format!("{}", dir.join("folder").join("..").join("work").display()),
            "Payments".to_string(),
        )];
        let cwd = work.display().to_string();
        assert_eq!(workspace_label(&saved, &cwd), "Payments");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_workspace_label_uses_the_saved_name_else_the_folder_name_only() {
        let saved = vec![("/work/acme".to_string(), "Example App".to_string())];
        assert_eq!(workspace_label(&saved, "/work/acme"), "Example App");
        assert_eq!(workspace_label(&saved, "/work/acme/"), "Example App");
        assert_eq!(workspace_label(&saved, "/work/other/repo"), "repo");
        assert_eq!(workspace_label(&[], "C:\\work\\example-app"), "example-app");
        assert_eq!(
            workspace_label(&[], "/Users/me/private/example-app"),
            "example-app"
        );
    }

    #[test]
    fn each_device_keeps_its_own_detailed_format_opt_in_across_a_restart() {
        let dir = choices_dir("details");
        let (a, b) = ("https://push.invalid/send/a", "https://push.invalid/send/b");
        let store = Store::load(&dir);
        store.add(phone_at(a)).unwrap();
        store.add(phone_at(b)).unwrap();
        assert_eq!(store.details(a), Some(false));
        assert!(store.set_details(a, true).unwrap());
        assert!(
            !store
                .set_details("https://push.invalid/send/none", true)
                .unwrap()
        );
        let heard: Vec<(String, bool)> = store
            .hearing(&Change::NeedsYou)
            .into_iter()
            .map(|(subscription, details)| (subscription.endpoint, details))
            .collect();
        assert_eq!(
            heard,
            [
                ("https://push.invalid/send/a".to_string(), true),
                ("https://push.invalid/send/b".to_string(), false),
            ]
        );
        let saved: Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("web-push.json")).unwrap())
                .unwrap();
        assert_eq!(saved[0]["details"], json!(true));
        assert!(saved[1].get("details").is_none(), "{saved}");
        store.add(phone_at(a)).unwrap();
        let loaded = Store::load(&dir);
        assert_eq!(
            (loaded.details(a), loaded.details(b)),
            (Some(true), Some(false))
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_machines_list_carries_manual_name_task_reference_and_folder() {
        let machines = json!([{"id": "mac", "name": "mac", "status": "connected", "sessions": [
            {"id": "s1", "title": "Manual PR #42", "cwd": "/work/example-app", "state": "working",
             "named": true, "todo": {"done": 0, "doing": 1, "blocked": 0, "total": 1, "rev": 1, "now": "Review checkout"}},
            {"id": "s2", "title": "Helper", "cwd": "/work/other", "state": "idle",
             "task": "Fix issue #7", "reference": "Issue #7"},
        ]}]);
        let seen = states(&machines);
        let s1 = &seen[&("mac".to_string(), "s1".to_string())];
        assert_eq!(
            (
                s1.named,
                s1.cwd.as_str(),
                s1.task.as_deref(),
                s1.reference.as_deref()
            ),
            (true, "/work/example-app", Some("Review checkout"), None)
        );
        let s2 = &seen[&("mac".to_string(), "s2".to_string())];
        assert_eq!(s2.task.as_deref(), Some("Fix issue #7"));
        assert_eq!(s2.reference.as_deref(), Some("Issue #7"));
    }
}
