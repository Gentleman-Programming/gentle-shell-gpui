//! One explicit prompt request, over stdin, to an existing authorized runtime.
use std::{process::Stdio, time::Duration};
use serde::{Deserialize, Serialize};
use smol::{future, io::{AsyncReadExt as _, AsyncWriteExt as _}, Timer};

use super::{Source, askpass};

pub(super) fn valid_prompt(text: &str) -> bool {
    let trimmed = text.trim_start();
    !trimmed.is_empty() && text.len() <= 16 * 1024
        && !trimmed.starts_with(['/', '!']) && !text.contains('\0')
}

pub(super) fn request_id() -> Result<String, String> {
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    Ok(URL_SAFE_NO_PAD.encode(askpass::random_token()?))
}

#[derive(Serialize)]
struct Request<'a> {
    version: u32,
    #[serde(rename = "type")]
    kind: &'static str,
    id: &'a str,
    text: &'a str,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Code {
    Dispatched, Busy, Disabled, InvalidPrompt, IdConflict, ReceiptLimit, HostError, DispatchUncertain,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Submission {
    Pending(String),
    Received(Code),
    Uncertain(String),
}

impl Submission {
    pub(super) fn blocks_send(&self) -> bool {
        matches!(self, Self::Pending(_) | Self::Uncertain(_))
    }

    pub(super) fn finish(id: String, result: Result<Code, String>) -> Self {
        match result {
            Ok(Code::HostError | Code::DispatchUncertain | Code::IdConflict) | Err(_) => Self::Uncertain(id),
            Ok(code) => Self::Received(code),
        }
    }

    pub(super) fn message(&self) -> String {
        match self {
            Self::Pending(_) => "Sending to the original agent…".into(),
            Self::Uncertain(id) => format!("Outcome unconfirmed (request {id}). Inspect the original conversation before sending anything again."),
            Self::Received(code) => match code {
                Code::Dispatched => "Accepted by the original agent. Waiting for its transcript.".into(),
                Code::Busy => "The agent is busy. Your draft has been kept.".into(),
                Code::Disabled => "External control is disabled. Enable it in the original terminal with /gentle-session-bridge enable.".into(),
                Code::InvalidPrompt => "The agent rejected this prompt.".into(),
                Code::ReceiptLimit => "The agent's receipt limit was reached. Try again later.".into(),
                _ => "The agent returned an unconfirmed result. Inspect the original terminal.".into(),
            },
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Receipt {
    version: u32,
    #[serde(rename = "type")]
    kind: String,
    instance_id: String,
    id: String,
    action: String,
    ok: bool,
    code: Code,
}

fn decode(bytes: &[u8], instance: &str, id: &str) -> Result<Code, String> {
    let receipt: Receipt = serde_json::from_slice(bytes).map_err(|_| "Invalid prompt receipt")?;
    if receipt.version != 1 || receipt.kind != "control_result" || receipt.instance_id != instance
        || receipt.id != id || receipt.action != "send_prompt" || receipt.ok != (receipt.code == Code::Dispatched) {
        return Err("Prompt receipt identity or status mismatch".into());
    }
    Ok(receipt.code)
}

pub(super) async fn submit(source: Source, instance: String, id: String, text: String) -> Result<Code, String> {
    if !source.automatic || !valid_prompt(&text) { return Err("Invalid prompt or unsupported source".into()); }
    future::race(
        async {
            let mut command = source.command("prompt", "remote-prompt", Some(&instance)).await?;
            command.stdin(Stdio::piped()).stdout(Stdio::piped());
            let mut child = command.spawn().map_err(|_| "Could not start prompt transport")?;
            let mut stdin = child.stdin.take().ok_or("Missing prompt input")?;
            let request = serde_json::to_vec(&Request { version: 1, kind: "send_prompt", id: &id, text: &text })
                .map_err(|_| "Could not encode prompt")?;
            stdin.write_all(&request).await.map_err(|_| "Prompt transport closed")?;
            stdin.flush().await.map_err(|_| "Prompt transport closed")?;
            drop(stdin); // EOF: the bridge now has exactly one complete request.
            let mut bytes = Vec::new();
            child.stdout.take().ok_or("Missing prompt output")?.take(8193)
                .read_to_end(&mut bytes).await.map_err(|_| "Prompt receipt transport closed")?;
            if bytes.len() > 8192 { return Err("Oversized prompt receipt".into()); }
            let status = child.status().await.map_err(|_| "Prompt transport exited")?;
            if !status.success() { return Err("Prompt transport failed".into()); }
            decode(&bytes, &instance, &id)
        },
        async {
            Timer::after(Duration::from_secs(120)).await;
            Err("Prompt request timed out".into())
        },
    ).await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_plain_text_without_shell_or_slash_commands() {
        assert!(valid_prompt("hola\nmundo"));
        for text in ["", " ", " /quit", "\t!ls", "a\0b"] { assert!(!valid_prompt(text)); }
        assert!(!valid_prompt(&"é".repeat(8193)));
    }
    #[test]
    fn uncertain_dispatch_blocks_until_explicit_acknowledgment() {
        for code in [Code::HostError, Code::DispatchUncertain, Code::IdConflict] {
            assert!(Submission::finish("id".into(), Ok(code)).blocks_send());
        }
        assert!(Submission::finish("id".into(), Err("disconnected".into())).blocks_send());
        assert!(Submission::Pending("id".into()).blocks_send());
        assert!(!Submission::finish("id".into(), Ok(Code::Dispatched)).blocks_send());
        assert!(!Submission::finish("id".into(), Ok(Code::Disabled)).blocks_send());
    }

    #[test]
    fn receipt_must_match_instance_request_and_action() {
        let receipt = serde_json::json!({"version":1,"type":"control_result","instanceId":"runtime","id":"request","action":"send_prompt","ok":true,"code":"dispatched"});
        let bytes = serde_json::to_vec(&receipt).unwrap();
        assert_eq!(decode(&bytes,"runtime","request"), Ok(Code::Dispatched));
        assert!(decode(&bytes,"other","request").is_err());
        assert!(decode(&bytes,"runtime","other").is_err());
        let mut bad = receipt;
        bad["ok"] = false.into();
        assert!(decode(&serde_json::to_vec(&bad).unwrap(),"runtime","request").is_err());
    }
}
