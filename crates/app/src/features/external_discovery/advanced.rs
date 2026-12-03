//! Stage 11: bounded typed requests to the original agent, not local actions.
use std::{process::Stdio, time::Duration};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use smol::{Timer, future, io::{AsyncReadExt as _, AsyncWriteExt as _}};

use super::{Source, prompt};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Action {
    State, SetModel, SetEffort, Files, ReadFile, WriteFile, GitStatus, GitLog, GitDiff, GitBranches, GitStage, GitUnstage, Rename, Compact, Launch, DialogAnswer, ShellAgents, ShellProfiles, Providers, ProfileApply, ProfileClear, RefreshCredentials, RefreshUsage, Engram, SessionHistory, SessionTree, SessionNew, SessionResume, SessionFork, SessionNavigate, SessionClose, SessionExport,
}
impl Action {
    pub(super) fn replaces_session(self) -> bool { matches!(self, Self::SessionNew | Self::SessionResume | Self::SessionFork | Self::SessionClose) }
    pub(super) fn session_lifecycle(self) -> bool { self.replaces_session() || self == Self::SessionNavigate }
    pub(super) fn mutates(self) -> bool {
        matches!(self, Self::SetModel | Self::SetEffort | Self::Rename | Self::Compact | Self::Launch | Self::WriteFile | Self::GitStage | Self::GitUnstage | Self::DialogAnswer | Self::ProfileApply | Self::ProfileClear | Self::RefreshCredentials | Self::RefreshUsage | Self::SessionNew | Self::SessionResume | Self::SessionFork | Self::SessionNavigate | Self::SessionClose | Self::SessionExport)
    }
}

#[derive(Clone, Debug, Deserialize)]
pub(super) struct ModelChoice {
    pub provider: String,
    pub id: String,
    pub name: String,
    pub reasoning: bool,
    #[serde(default, rename = "contextWindow")] pub context_window: Option<u64>,
}
impl ModelChoice {
    pub(super) fn key(&self) -> String { format!("{}/{}", self.provider, self.id) }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub(super) struct Capabilities {
    pub model: bool,
    pub effort: bool,
    pub rename: bool,
    pub compact: bool,
    pub files: bool,
    pub git: bool,
    pub launch: bool,
    pub sessions: Option<SessionCapabilities>,
}
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub(super) struct SessionCapabilities {
    pub history: bool, pub tree: bool, pub lifecycle: bool, pub export: bool, pub close: bool,
}
#[derive(Clone, Debug, Deserialize)]
pub(super) struct SessionOperation { pub action: String, pub status: String, pub message: Option<String> }
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct HistoricalSession { pub id: String, pub name: String, pub modified: String, pub message_count: usize, pub active: bool, pub current: bool }
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct TreeEntry { pub id: String, pub depth: usize, pub role: String, #[serde(rename="type")] pub kind: String, pub preview: String, pub active: bool, pub leaf: bool, pub forkable: bool }
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SessionPage<T> { pub session_id: String, pub rows: Vec<T>, pub offset: usize, pub total: usize }
#[derive(Clone, Debug, Deserialize)]
pub(super) struct ContextUsage {
    pub percent: Option<f32>,
    pub tokens: Option<u64>,
    #[serde(rename = "contextWindow")]
    pub context_window: Option<u64>,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Usage { pub input: u64, pub output: u64, pub cache_read: u64, pub cache_write: u64, pub cost: Option<f64> }
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PlanLimit {
    pub provider: String, pub label: String, pub percent: f32, pub reset_at: Option<u64>,
    pub plan: Option<String>, pub fetched_at: Option<u64>, pub window_seconds: Option<f64>, pub status: Option<String>,
}
impl PlanLimit {
    pub(crate) fn window(&self) -> gentle_core::usage::subscription::UsageWindow {
        gentle_core::usage::subscription::UsageWindow {
            label: self.label.clone(), used_percent: f64::from(self.percent), window_seconds: self.window_seconds.unwrap_or(0.),
            reset_at: self.reset_at.and_then(|at| i64::try_from(at).ok()), used: None, budget: None,
        }
    }
}
#[derive(Clone, Debug, Deserialize)]
pub(super) struct FormQuestion {
    pub title: String,
    pub options: Vec<String>,
    #[serde(default)] pub descriptions: Vec<String>,
    pub multi: bool,
    pub custom: bool,
}
#[derive(Clone, Debug, Deserialize)]
pub(super) struct PendingDialog {
    pub id: String, pub kind: String, pub title: String, pub message: String, pub options: Vec<String>,
    #[serde(default)] pub descriptions: Vec<String>,
    #[serde(default)] pub custom: bool,
    #[serde(default)] pub questions: Vec<FormQuestion>,
    #[serde(default)] pub cancellable: bool,
}
#[derive(Clone, Debug, Deserialize)]
pub(super) struct HostPrompt { pub kind: String, pub title: Option<String> }
#[derive(Clone, Debug, Deserialize)]
pub(super) struct State {
    pub enabled: bool,
    #[serde(default)] pub models: Vec<ModelChoice>,
    pub model: Option<String>,
    pub effort: Option<String>,
    #[serde(default)] pub levels: Vec<String>,
    #[serde(default)] pub commands: Vec<String>,
    pub context: Option<ContextUsage>,
    #[serde(default)] pub capabilities: Capabilities,
    #[serde(default)] pub usage: Option<Usage>,
    #[serde(default, rename = "planLimits")] pub plan_limits: Vec<PlanLimit>,
    #[serde(default)] pub dialog: Option<PendingDialog>,
    #[serde(default, rename = "hostPrompt")] pub host_prompt: Option<HostPrompt>,
    #[serde(default, rename = "sessionOperation")] pub session_operation: Option<SessionOperation>,
}
impl State {
    pub(super) fn permits(&self, action: Action) -> bool {
        if action == Action::State { return true; }
        self.enabled && match action {
            Action::State => true,
            Action::SetModel => self.capabilities.model,
            Action::SetEffort => self.capabilities.effort,
            Action::Rename => self.capabilities.rename,
            Action::Compact => self.capabilities.compact,
            Action::Launch => self.capabilities.launch,
            Action::SessionHistory => self.capabilities.sessions.as_ref().is_some_and(|c| c.history),
            Action::SessionTree => self.capabilities.sessions.as_ref().is_some_and(|c| c.tree),
            Action::SessionNew | Action::SessionResume | Action::SessionFork | Action::SessionNavigate => self.capabilities.sessions.as_ref().is_some_and(|c| c.lifecycle),
            Action::SessionClose => self.capabilities.sessions.as_ref().is_some_and(|c| c.close),
            Action::SessionExport => self.capabilities.sessions.as_ref().is_some_and(|c| c.export),
            Action::DialogAnswer => self.dialog.is_some(),
            Action::ShellAgents | Action::ShellProfiles | Action::Providers | Action::ProfileApply | Action::ProfileClear | Action::RefreshCredentials | Action::RefreshUsage | Action::Engram => true,
            Action::Files | Action::ReadFile | Action::WriteFile => self.capabilities.files,
            Action::GitStatus | Action::GitLog | Action::GitDiff | Action::GitBranches | Action::GitStage | Action::GitUnstage => self.capabilities.git,
        }
    }
}

#[derive(Debug, Deserialize)]
pub(super) struct FileEntry { pub name: String, pub directory: bool }
#[derive(Debug, Deserialize)]
pub(super) struct Directory { pub path: String, pub entries: Vec<FileEntry>, pub truncated: bool }
#[derive(Debug, Deserialize)]
pub(super) struct TextResult { pub text: String }
#[derive(Debug, Deserialize)]
pub(super) struct FileText { pub path: String, pub text: String, pub truncated: bool, pub revision: Option<String> }

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Receipt {
    version: u32,
    #[serde(rename = "type")]
    kind: String,
    instance_id: String,
    id: String,
    action: String,
    ok: bool,
    data: Option<Value>,
    error: Option<String>,
}

fn decode(bytes: &[u8], instance: &str, id: &str, action: Action) -> Result<Value, String> {
    let receipt: Receipt = serde_json::from_slice(bytes).map_err(|_| "Invalid advanced receipt")?;
    if receipt.version != 1 || receipt.kind != "advanced_result" || receipt.instance_id != instance
        || receipt.id != id || serde_json::to_value(action).ok().as_ref().and_then(Value::as_str) != Some(receipt.action.as_str())
    {
        return Err("Advanced receipt identity mismatch".into());
    }
    if receipt.ok {
        receipt.data.ok_or_else(|| "Missing advanced result".into())
    } else {
        Err(receipt.error.unwrap_or_else(|| "Operation refused by original agent".into()))
    }
}

pub(super) async fn request(source: Source, instance: String, action: Action, value: Option<String>) -> Result<Value, String> {
    if !source.automatic { return Err("Unsupported source".into()); }
    let limit = if matches!(action, Action::WriteFile | Action::DialogAnswer) { 32000 } else { 2048 };
    if value.as_ref().is_some_and(|v| v.len() > limit || v.contains('\0')) { return Err("Invalid request value".into()); }
    let id = prompt::request_id()?;
    let data = serde_json::to_vec(&serde_json::json!({"version":1,"type":"advanced","id":id,"action":action,"value":value}))
        .map_err(|_| "Could not encode advanced request")?;
    // Null is not a protocol value: omit the optional field for no-argument actions.
    let data = if value.is_none() {
        serde_json::to_vec(&serde_json::json!({"version":1,"type":"advanced","id":id,"action":action}))
            .map_err(|_| "Could not encode advanced request")?
    } else { data };
    if data.len() > 64000 { return Err("Advanced request exceeds frame limit".into()); }
    future::race(
        async {
            let mut command = source.command("advanced", "remote-advanced", Some(&instance)).await?;
            command.stdin(Stdio::piped()).stdout(Stdio::piped());
            let mut child = command.spawn().map_err(|_| "Could not start advanced transport")?;
            let mut stdin = child.stdin.take().ok_or("Missing advanced input")?;
            stdin.write_all(&data).await.map_err(|_| "Advanced transport closed")?;
            stdin.flush().await.map_err(|_| "Advanced transport closed")?;
            drop(stdin);
            let mut bytes = Vec::new();
            child.stdout.take().ok_or("Missing advanced output")?.take(65537)
                .read_to_end(&mut bytes).await.map_err(|_| "Advanced response transport closed")?;
            if bytes.len() > 65536 { return Err("Oversized advanced receipt".into()); }
            if !child.status().await.map_err(|_| "Advanced transport exited")?.success() {
                return Err("Advanced request unavailable (check bridge revision and connection)".into());
            }
            decode(&bytes, &instance, &id, action)
        },
        async { Timer::after(Duration::from_secs(120)).await; Err("Advanced request timed out; check the original agent before retrying".into()) },
    ).await
}

/// A tool session is pinned to the original source and instance, never the active local tab.
#[derive(Clone)]
pub(crate) struct RemoteSession { source: Source, instance: String, label: String }
impl RemoteSession {
    pub(super) fn new(source: Source, instance: String, label: String) -> Self { Self { source, instance, label } }
    pub(crate) fn label(&self) -> &str { &self.label }
    pub(crate) async fn request(&self, action: Action, value: Option<String>) -> Result<Value, String> {
        request(self.source.clone(), self.instance.clone(), action, value).await
    }
}

/// Only typed commands are routed; never forward raw slash or shell commands.
pub(super) fn slash(text: &str) -> Option<Result<(Action, Option<String>), &'static str>> {
    let text = text.trim();
    if !text.starts_with('/') { return None; }
    let (name, arg) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
    let arg = arg.trim();
    let required = |action| if arg.is_empty() { Err("This command requires an argument") } else { Ok((action, Some(arg.to_owned()))) };
    let empty = |action| if arg.is_empty() { Ok((action, None)) } else { Err("Unexpected command arguments") };
    Some(match name {
        "/model" => required(Action::SetModel),
        "/thinking" => required(Action::SetEffort),
        "/name" | "/rename" => required(Action::Rename),
        "/compact" => empty(Action::Compact),
        "/session" | "/help" => empty(Action::State),
        "/resume" => empty(Action::SessionHistory),
        "/new" => empty(Action::SessionNew),
        "/export" => empty(Action::SessionExport),
        "/quit" | "/exit" => empty(Action::SessionClose),
        "/tree" | "/fork" => empty(Action::SessionTree),
        "/files" => Ok((Action::Files, Some(arg.to_owned()))),
        "/git" | "/git-status" => empty(Action::GitStatus),
        "/git-history" => empty(Action::GitLog),
        "/git-diff" => empty(Action::GitDiff),
        "/git-branches" => empty(Action::GitBranches),
        _ => Err("This slash command is not supported remotely. Use the original terminal."),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn slash_commands_are_typed_and_fail_closed() {
        assert_eq!(slash("/model provider/model"), Some(Ok((Action::SetModel, Some("provider/model".into())))));
        assert_eq!(slash("/compact"), Some(Ok((Action::Compact, None))));
        assert!(slash("/compact extra").unwrap().is_err());
        assert_eq!(slash("/quit"), Some(Ok((Action::SessionClose, None))));
        assert_eq!(slash("/new"), Some(Ok((Action::SessionNew, None))));
        assert!(slash("/export /arbitrary/path").unwrap().is_err());
        assert_eq!(slash("/resume"), Some(Ok((Action::SessionHistory, None))));
        assert_eq!(slash("/fork"), Some(Ok((Action::SessionTree, None))));
        assert!(slash("/resume /arbitrary/path").unwrap().is_err());
        assert!(slash("hello").is_none());
    }
    #[test]
    fn advanced_receipts_require_exact_runtime_and_action() {
        let receipt = serde_json::json!({"version":1,"type":"advanced_result","instanceId":"a","id":"id","action":"set_model","ok":true,"data":{"accepted":true}});
        let bytes = serde_json::to_vec(&receipt).unwrap();
        assert!(decode(&bytes, "a", "id", Action::SetModel).is_ok());
        assert!(decode(&bytes, "b", "id", Action::SetModel).is_err());
        assert!(decode(&bytes, "a", "other", Action::SetModel).is_err());
        assert!(decode(&bytes, "a", "id", Action::SetEffort).is_err());
    }
}
