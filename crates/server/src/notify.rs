//! Notification channels besides Web Push (`push.rs`): ntfy, a topic URL
//! on ntfy.sh or a self-hosted server, with an optional access token. The
//! same events as Web Push, with the same privacy: the session's title,
//! its state and its machine, nothing of the conversation.
//!
//! The channels live owner-only in `<state>/notify.json`, set by this
//! machine's own clients or its owner over the tailnet (`notify` in
//! `pi_rpc::remote::relay`); the token is never sent back. A send that
//! fails is logged and the other channels are still tried ([`fan_out`]).

use std::path::Path;

use anyhow::Result;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use pi_rpc::remote::relay::{NotifyChannel, NotifyStatus, NtfySetting, NtfyStatus};
use serde_json::{Value, json};

/// The file the channels are kept in, in the server's state folder.
const FILE: &str = "notify.json";
/// The most of a title sent; ntfy cuts long ones anyway.
const TITLE_CHARS: usize = 200;

/// ntfy, as kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ntfy {
    pub url: String,
    pub token: Option<String>,
}

/// The channels kept in `<state>/notify.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Channels {
    pub ntfy: Option<Ntfy>,
}

impl Channels {
    /// What `state` keeps; none when nothing readable is kept.
    pub fn load(state: &Path) -> Self {
        let saved = std::fs::read_to_string(state.join(FILE))
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .unwrap_or_default();
        // Read by the same rules a client's setting is checked by.
        let ntfy = NtfySetting::parse(&saved["ntfy"]).ok().map(|ntfy| Ntfy {
            url: ntfy.url,
            token: ntfy.token.flatten(),
        });
        Self { ntfy }
    }

    /// Keep these channels, owner-only.
    pub fn save(&self, state: &Path) -> Result<()> {
        let ntfy = self
            .ntfy
            .as_ref()
            .map(|ntfy| json!({"url": ntfy.url, "token": ntfy.token}));
        crate::saved::write_private(&state.join(FILE), &json!({"ntfy": ntfy}).to_string())
    }

    /// These channels with ntfy as `ntfy` says (`None`: off). A token left
    /// out keeps the one kept for the same URL; a new URL keeps none, so a
    /// token never reaches a server it wasn't set for.
    pub fn with_ntfy(self, ntfy: Option<NtfySetting>) -> Self {
        let kept = self.ntfy;
        Self {
            ntfy: ntfy.map(|ntfy| {
                let token = match ntfy.token {
                    Some(token) => token,
                    None => kept
                        .filter(|kept| kept.url == ntfy.url)
                        .and_then(|kept| kept.token),
                };
                Ntfy {
                    url: ntfy.url,
                    token,
                }
            }),
        }
    }

    /// How they stand, for `notify`: the token is never told.
    pub fn status(&self, push_phones: usize) -> NotifyStatus {
        NotifyStatus {
            ntfy: self.ntfy.as_ref().map(|ntfy| NtfyStatus {
                url: ntfy.url.clone(),
                token_set: ntfy.token.is_some(),
            }),
            push_phones,
        }
    }

    /// The channels a notification goes through, Web Push first when a
    /// phone subscribed.
    pub fn targets(&self, phones: bool) -> Vec<NotifyChannel> {
        let mut targets = Vec::new();
        if phones {
            targets.push(NotifyChannel::Push);
        }
        if self.ntfy.is_some() {
            targets.push(NotifyChannel::Ntfy);
        }
        targets
    }
}

/// One ntfy message: where it goes, its headers and its body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Post {
    pub url: String,
    pub headers: Vec<(&'static str, String)>,
    pub body: String,
}

/// The ntfy message for a notification (`push::message`): its title as
/// `Title`, its body (`<state> · <machine>`) alone as the body, `Tags` and
/// `Priority` by its state (high when a session needs you), the token as
/// `Authorization`, and, when the host has a `*.ts.net` name (`tailnet`),
/// `Click` opening the session on the phone.
pub fn ntfy_post(ntfy: &Ntfy, message: &Value, tailnet: Option<&str>) -> Post {
    let state = message["state"].as_str().unwrap_or_default();
    let (tags, priority) = match state {
        "waiting" => ("bell", "high"),
        "error" => ("warning", "default"),
        "idle" => ("white_check_mark", "default"),
        _ => ("bell", "default"),
    };
    let mut headers = vec![
        (
            "Title",
            header_text(message["title"].as_str().unwrap_or_default()),
        ),
        ("Tags", tags.to_string()),
        ("Priority", priority.to_string()),
    ];
    if let Some(token) = &ntfy.token {
        headers.push(("Authorization", format!("Bearer {token}")));
    }
    let session = (message["machine"].as_str(), message["session"].as_str());
    if let (Some(name), (Some(machine), Some(session))) =
        (tailnet.filter(|name| name.ends_with(".ts.net")), session)
    {
        // The phone's own route to a session (`sessionHref` in app.js).
        headers.push((
            "Click",
            format!(
                "https://{name}/#/s/{}/{}",
                uri_component(machine),
                uri_component(session)
            ),
        ));
    }
    Post {
        url: ntfy.url.clone(),
        headers,
        body: message["body"].as_str().unwrap_or_default().to_string(),
    }
}

/// `text` on one line, at most [`TITLE_CHARS`], as RFC 2047 when it isn't
/// ASCII (ntfy decodes it).
fn header_text(text: &str) -> String {
    let line: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(TITLE_CHARS)
        .collect();
    let line = line.trim();
    if line.is_ascii() {
        line.to_string()
    } else {
        format!("=?UTF-8?B?{}?=", STANDARD.encode(line))
    }
}

/// `text` as JavaScript's `encodeURIComponent` gives it.
fn uri_component(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// What ntfy's answer means: 2xx went; anything else is why not, in
/// ntfy's words (its JSON `error`) when it gave them.
pub fn answered(status: u16, body: &str) -> Result<(), String> {
    if (200..300).contains(&status) {
        return Ok(());
    }
    let said = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|value| value["error"].as_str().map(str::to_string))
        .unwrap_or_else(|| body.trim().chars().take(200).collect());
    Err(format!("ntfy answered {status}: {said}"))
}

/// Post `post` to ntfy.
pub fn send(agent: &ureq::Agent, post: &Post) -> Result<(), String> {
    let mut request = agent
        .post(&post.url)
        .header("Content-Type", "text/plain; charset=utf-8");
    for (name, value) in &post.headers {
        request = request.header(*name, value);
    }
    let mut response = request
        .send(post.body.as_bytes())
        .map_err(|error| format!("could not reach ntfy: {error}"))?;
    let status = response.status().as_u16();
    let body = response
        .body_mut()
        .with_config()
        .limit(4096)
        .read_to_string()
        .unwrap_or_default();
    answered(status, &body)
}

/// This host's MagicDNS name when it is a `*.ts.net` one, for `Click`.
/// Name-only read: the owner-login `whois` enrichment of `status()`
/// would only widen the window between a waiting transition and
/// the question read that follows in `push::notify`.
pub fn tailnet_name() -> Option<String> {
    crate::tailnet::Tailscale::find()
        .and_then(|tailscale| tailscale.status_for_name())
        .ok()?
        .name
        .filter(|name| name.ends_with(".ts.net"))
}

/// Send through each of `channels`, in order: one that fails is logged and
/// the next is still tried. Which failed, and why.
pub fn fan_out(
    channels: &[NotifyChannel],
    mut send: impl FnMut(NotifyChannel) -> Result<(), String>,
) -> Vec<(NotifyChannel, String)> {
    let mut failed = Vec::new();
    for &channel in channels {
        if let Err(why) = send(channel) {
            eprintln!(
                "notifications: could not send through {}: {why}",
                channel.as_str()
            );
            failed.push((channel, why));
        }
    }
    failed
}

/// Send a test through `channel` with what `state` keeps: its real error
/// when it doesn't go.
pub fn test(state: &Path, channel: NotifyChannel) -> Result<(), String> {
    let message = json!({"title": "Gentle Shell", "body": "Notifications work.", "state": "test"});
    match channel {
        NotifyChannel::Ntfy => {
            let ntfy = Channels::load(state)
                .ntfy
                .ok_or("ntfy isn't set up on this machine")?;
            send(&crate::push::agent(), &ntfy_post(&ntfy, &message, None))
        }
        NotifyChannel::Push => {
            let sender = crate::push::Sender::new(state).map_err(|error| format!("{error:#}"))?;
            let phones = sender.store.list();
            if phones.is_empty() {
                return Err("no phone is subscribed: on the phone, Settings → Notifications → Notify this phone".into());
            }
            let failed: Vec<String> = phones
                .iter()
                .filter_map(|phone| sender.send_to(&phone.endpoint, &message).err())
                .collect();
            match failed.first() {
                None => Ok(()),
                Some(why) => Err(format!(
                    "{} of {} phones: {why}",
                    failed.len(),
                    phones.len()
                )),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::push::{Change, message};

    fn ntfy(token: Option<&str>) -> Ntfy {
        Ntfy {
            url: "https://ntfy.sh/gentle-x1".into(),
            token: token.map(str::to_string),
        }
    }

    fn needs_you() -> Value {
        let key = ("this".to_string(), "19a3 f/1".to_string());
        message(
            &key,
            ("Fix the build", "mac"),
            &Change::NeedsYou,
            Some("q1"),
        )
    }

    fn header<'a>(post: &'a Post, name: &str) -> Option<&'a str> {
        post.headers
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, v)| v.as_str())
    }

    #[test]
    fn an_ntfy_message_carries_title_and_state_only_and_opens_the_session_on_the_tailnet() {
        let post = ntfy_post(
            &ntfy(Some("tk_1")),
            &needs_you(),
            Some("box.tail1234.ts.net"),
        );
        assert_eq!(post.url, "https://ntfy.sh/gentle-x1");
        assert_eq!(post.body, "Needs you · mac");
        assert_eq!(header(&post, "Title"), Some("Fix the build"));
        assert_eq!(header(&post, "Priority"), Some("high"));
        assert_eq!(header(&post, "Tags"), Some("bell"));
        assert_eq!(header(&post, "Authorization"), Some("Bearer tk_1"));
        assert_eq!(
            header(&post, "Click"),
            Some("https://box.tail1234.ts.net/#/s/this/19a3%20f%2F1")
        );
        // Nothing of the conversation: not even the question's id.
        let everything = format!("{post:?}");
        assert!(!everything.contains("q1"), "{everything}");

        // No ts.net name, no link; no token, no Authorization.
        let key = ("this".to_string(), "s1".to_string());
        let finished = message(&key, ("Fix the build", "mac"), &Change::Finished, None);
        for tailnet in [None, Some("box.example.com")] {
            let post = ntfy_post(&ntfy(None), &finished, tailnet);
            assert_eq!(header(&post, "Click"), None);
            assert_eq!(header(&post, "Authorization"), None);
            assert_eq!(header(&post, "Priority"), Some("default"));
            assert_eq!(header(&post, "Tags"), Some("white_check_mark"));
        }
        let failed = message(&key, ("x", "mac"), &Change::Failed, None);
        assert_eq!(
            header(&ntfy_post(&ntfy(None), &failed, None), "Tags"),
            Some("warning")
        );
        // A title that isn't ASCII goes as RFC 2047, on one line.
        let accented = message(&key, ("Café\nlatte", "mac"), &Change::Finished, None);
        assert_eq!(
            header(&ntfy_post(&ntfy(None), &accented, None), "Title"),
            Some(format!("=?UTF-8?B?{}?=", STANDARD.encode("Café latte")).as_str())
        );
    }

    #[test]
    fn only_a_2xx_answer_is_a_notification_sent() {
        assert_eq!(answered(200, ""), Ok(()));
        assert_eq!(
            answered(403, r#"{"code":40301,"error":"forbidden"}"#),
            Err("ntfy answered 403: forbidden".into())
        );
        assert_eq!(
            answered(502, "bad gateway"),
            Err("ntfy answered 502: bad gateway".into())
        );
    }

    #[test]
    fn the_channels_are_kept_owner_only_and_the_token_is_never_told() {
        let state = std::env::temp_dir().join(format!("gss-notify-{}", std::process::id()));
        std::fs::create_dir_all(&state).unwrap();
        assert_eq!(Channels::load(&state), Channels::default());
        let set = |url: &str, token: Option<Option<&str>>| NtfySetting {
            url: url.into(),
            token: token.map(|token| token.map(str::to_string)),
        };
        let channels = Channels::default()
            .with_ntfy(Some(set("https://ntfy.sh/gentle-x1", Some(Some("tk_1")))));
        channels.save(&state).unwrap();
        assert_eq!(Channels::load(&state), channels);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(state.join(FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let status = channels.status(3);
        assert_eq!(
            status,
            NotifyStatus {
                ntfy: Some(NtfyStatus {
                    url: "https://ntfy.sh/gentle-x1".into(),
                    token_set: true
                }),
                push_phones: 3
            }
        );
        let told = pi_rpc::remote::relay::notify_status(&status).to_string();
        assert!(!told.contains("tk_1"), "{told}");

        // Left out, the token stays for the same URL, not for another one.
        let same = channels
            .clone()
            .with_ntfy(Some(set("https://ntfy.sh/gentle-x1", None)));
        assert_eq!(same.ntfy.unwrap().token.as_deref(), Some("tk_1"));
        let moved = channels
            .clone()
            .with_ntfy(Some(set("https://ntfy.example.com/x", None)));
        assert_eq!(moved.ntfy.unwrap().token, None);
        let cleared = channels
            .clone()
            .with_ntfy(Some(set("https://ntfy.sh/gentle-x1", Some(None))));
        assert_eq!(cleared.ntfy.unwrap().token, None);
        assert_eq!(channels.with_ntfy(None), Channels::default());

        // What isn't valid is not kept.
        std::fs::write(
            state.join(FILE),
            r#"{"ntfy":{"url":"http://x/y","token":"t"}}"#,
        )
        .unwrap();
        assert_eq!(Channels::load(&state), Channels::default());
        let _ = std::fs::remove_dir_all(state);
    }

    #[test]
    fn a_channel_that_fails_does_not_stop_the_others() {
        let mut tried = Vec::new();
        let failed = fan_out(&[NotifyChannel::Push, NotifyChannel::Ntfy], |channel| {
            tried.push(channel);
            match channel {
                NotifyChannel::Push => Err("the push service answered 500".into()),
                NotifyChannel::Ntfy => Ok(()),
            }
        });
        assert_eq!(tried, [NotifyChannel::Push, NotifyChannel::Ntfy]);
        assert_eq!(
            failed,
            [(
                NotifyChannel::Push,
                "the push service answered 500".to_string()
            )]
        );
    }
}
