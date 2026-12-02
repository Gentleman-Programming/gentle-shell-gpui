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
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    turn: Option<u64>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Code {
    Dispatched, Busy, Disabled, InvalidPrompt, IdConflict, ReceiptLimit, HostError, DispatchUncertain,
    AbortRequested, Idle, StaleTurn, AlreadyStopping,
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
                Code::Disabled => "The original agent disabled external control or is using an older bridge. Enable it in the original terminal or update the bridge in Machines.".into(),
                Code::InvalidPrompt => "The agent rejected this prompt.".into(),
                Code::ReceiptLimit => "The agent's receipt limit was reached. Try again later.".into(),
                _ => "The agent returned an unconfirmed result. Inspect the original terminal.".into(),
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum StopState {
    Pending { id: String, turn: u64 },
    Waiting { turn: u64 },
    Refused(Code),
    Uncertain { id: String, turn: u64 },
}

impl StopState {
    pub(super) fn blocks(&self) -> bool {
        matches!(self, Self::Pending { .. } | Self::Waiting { .. } | Self::Uncertain { .. })
    }

    pub(super) fn finish(id: String, turn: u64, result: Result<Code, String>) -> Self {
        match result {
            Ok(Code::AbortRequested | Code::AlreadyStopping) => Self::Waiting { turn },
            Ok(Code::HostError | Code::DispatchUncertain | Code::IdConflict) | Err(_) => Self::Uncertain { id, turn },
            Ok(code) => Self::Refused(code),
        }
    }

    pub(super) fn completed(&self, status: super::chat_stream::Status, turn: Option<u64>) -> bool {
        let expected = match self {
            Self::Waiting { turn } | Self::Uncertain { turn, .. } => *turn,
            _ => return false,
        };
        status == super::chat_stream::Status::Idle || turn.is_some_and(|turn| turn != expected)
    }

    pub(super) fn message(&self) -> String {
        match self {
            Self::Pending { .. } => "Requesting stop…".into(),
            Self::Waiting { .. } => "Stop requested. Waiting for the original agent to finish.".into(),
            Self::Uncertain { id, .. } => format!("Stop outcome unconfirmed ({id}). Check the original agent before trying again."),
            Self::Refused(Code::Disabled) => "External control is disabled in the original terminal.".into(),
            Self::Refused(Code::StaleTurn | Code::Idle) => "The selected turn has already ended. No later turn was stopped.".into(),
            Self::Refused(_) => "The original agent rejected the stop request.".into(),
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

fn decode(bytes: &[u8], instance: &str, id: &str, abort: bool) -> Result<Code, String> {
    let receipt: Receipt = serde_json::from_slice(bytes).map_err(|_| "Invalid prompt receipt")?;
    if receipt.version != 1 || receipt.kind != "control_result" || receipt.instance_id != instance
        || receipt.id != id || receipt.action != if abort { "abort_turn" } else { "send_prompt" }
        || receipt.ok != (receipt.code == if abort { Code::AbortRequested } else { Code::Dispatched })
        || (!abort && matches!(receipt.code, Code::AbortRequested | Code::Idle | Code::StaleTurn | Code::AlreadyStopping))
        || (abort && matches!(receipt.code, Code::Dispatched | Code::InvalidPrompt)) {
        return Err("Prompt receipt identity or status mismatch".into());
    }
    Ok(receipt.code)
}

pub(super) async fn submit(source: Source, instance: String, id: String, text: String) -> Result<Code, String> {
    if !valid_prompt(&text) { return Err("Invalid prompt".into()); }
    execute(source, instance, id, Some(text), None).await
}

pub(super) async fn abort(source: Source, instance: String, id: String, turn: u64) -> Result<Code, String> {
    if turn == 0 { return Err("Missing turn identity".into()); }
    execute(source, instance, id, None, Some(turn)).await
}

async fn execute(source: Source, instance: String, id: String, text: Option<String>, turn: Option<u64>) -> Result<Code, String> {
    if !source.automatic { return Err("Unsupported source".into()); }
    let abort = turn.is_some();
    let (operation, remote) = if abort { ("abort", "remote-abort") } else { ("prompt", "remote-prompt") };
    future::race(
        async {
            let mut command = source.command(operation, remote, Some(&instance)).await?;
            command.stdin(Stdio::piped()).stdout(Stdio::piped());
            let mut child = command.spawn().map_err(|_| "Could not start prompt transport")?;
            let mut stdin = child.stdin.take().ok_or("Missing prompt input")?;
            let request = serde_json::to_vec(&Request { version: 1, kind: if abort { "abort_turn" } else { "send_prompt" }, id: &id, text: text.as_deref(), turn })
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
            decode(&bytes, &instance, &id, abort)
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
    fn stop_waits_for_authoritative_turn_end() {
        use super::super::chat_stream::Status;
        let pending = StopState::Pending { id: "stop".into(), turn: 4 };
        assert!(pending.blocks());
        assert!(!pending.completed(Status::Idle, None));
        let waiting = StopState::finish("stop".into(), 4, Ok(Code::AbortRequested));
        assert!(waiting.blocks());
        assert!(!waiting.completed(Status::Working, Some(4)));
        assert!(waiting.completed(Status::Idle, None));
        assert!(waiting.completed(Status::Working, Some(5)));
        let uncertain = StopState::finish("stop".into(), 4, Err("lost receipt".into()));
        assert!(uncertain.blocks());
        assert!(!uncertain.completed(Status::Working, Some(4)));
        assert!(!StopState::finish("stop".into(), 4, Ok(Code::StaleTurn)).blocks());
    }

    #[test]
    fn abort_receipts_are_not_interchangeable_with_prompt_receipts() {
        let receipt = serde_json::json!({"version":1,"type":"control_result","instanceId":"runtime","id":"request","action":"abort_turn","ok":true,"code":"abort_requested"});
        let bytes = serde_json::to_vec(&receipt).unwrap();
        assert_eq!(decode(&bytes, "runtime", "request", true), Ok(Code::AbortRequested));
        assert!(decode(&bytes, "runtime", "request", false).is_err());
    }

    #[test]
    fn receipt_must_match_instance_request_and_action() {
        let receipt = serde_json::json!({"version":1,"type":"control_result","instanceId":"runtime","id":"request","action":"send_prompt","ok":true,"code":"dispatched"});
        let bytes = serde_json::to_vec(&receipt).unwrap();
        assert_eq!(decode(&bytes,"runtime","request",false), Ok(Code::Dispatched));
        assert!(decode(&bytes,"other","request",false).is_err());
        assert!(decode(&bytes,"runtime","other",false).is_err());
        let mut bad = receipt;
        bad["ok"] = false.into();
        assert!(decode(&serde_json::to_vec(&bad).unwrap(),"runtime","request",false).is_err());
    }
}
