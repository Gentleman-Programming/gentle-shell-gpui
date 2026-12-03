//! Opt-in discovery of already-running external agents. No RPC, pane, or
//! conversation lifecycle is owned here.
use std::{
    collections::{BTreeMap, HashSet},
    path::PathBuf,
    process::Stdio,
    sync::Arc,
    time::Duration,
};

use gpui_kit::{App, BorrowAppContext as _, Global, Task};
use serde::{Deserialize, Serialize};
use smol::{future, io::AsyncReadExt as _, process::Command, Timer};

pub(crate) mod askpass;
mod agent_tab;
mod advanced;
mod prompt;
mod transcript_view;
mod attachment;
mod chat_stream;
mod config;
mod diagnostics;
mod installation;
mod ssh_auto;
mod remote_git;
mod ssh_config;
mod installer;
mod view;
mod workspaces;
use config::Config;
pub use agent_tab::{ExternalAgentDescriptor, ExternalAgentRequest, ExternalAgentView};
pub(crate) use agent_tab::{OpenRemoteProject, CloseRemoteProject, OpenRemoteProviders, OpenRemoteUsage};
pub(crate) use advanced::{Action as RemoteAction, RemoteSession, PlanLimit as RemotePlanLimit};
pub use view::{ExternalSessionsView, OpenAgent};
pub use workspaces::WorkspaceKey;
pub use remote_git::RemoteGitTarget;

const INTERVAL: Duration = Duration::from_secs(10);
const OUTPUT_LIMIT: u64 = 8 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct Session {
    schema_version: u32,
    protocol_version: u32,
    instance_id: String,
    pid: u32,
    session_id: String,
    cwd: String,
    model: Option<String>,
    status: AgentStatus,
    process_state: ProcessState,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum AgentStatus {
    Idle,
    Working,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum ProcessState {
    Running,
    Suspended,
}

#[derive(Deserialize)]
struct Envelope {
    version: u32,
    sessions: Vec<Session>,
}

fn decode(bytes: &[u8]) -> Result<Vec<Session>, String> {
    let mut envelope: Envelope =
        serde_json::from_slice(bytes).map_err(|_| "Invalid discovery JSON".to_string())?;
    if envelope.version != 1 {
        return Err("Unsupported discovery version".into());
    }
    let mut seen = HashSet::new();
    for row in &envelope.sessions {
        let id = row.instance_id.as_bytes();
        let uuid = id.len() == 36
            && id.iter().enumerate().all(|(i, c)| {
                if matches!(i, 8 | 13 | 18 | 23) {
                    *c == b'-'
                } else {
                    c.is_ascii_hexdigit()
                }
            });
        if row.schema_version != 1
            || row.protocol_version != 1
            || !uuid
            || row.pid == 0
            || row.session_id.is_empty()
            || row.cwd.is_empty()
            || !seen.insert(row.instance_id.to_ascii_lowercase())
        {
            return Err("Invalid or duplicate discovery row".into());
        }
    }
    envelope.sessions.sort_by(|a, b| a.instance_id.cmp(&b.instance_id));
    Ok(envelope.sessions)
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
struct Remote {
    id: String,
    host: String,
    #[serde(default)]
    cli: String,
    #[serde(default)]
    node: Option<String>,
    #[serde(default)]
    password_auth: bool,
    #[serde(default)]
    remember_password: bool,
}

#[derive(Clone)]
struct Source {
    automatic: bool,
    bin: PathBuf,
    cli: PathBuf,
    node: Option<PathBuf>,
    remote: Option<Remote>,
    password: Option<Arc<askpass::Secret>>,
}

impl Source {
    fn id(&self) -> &str {
        self.remote
            .as_ref()
            .map_or("local", |remote| remote.id.as_str())
    }

    fn automatic_local() -> Self {
        Self {
            automatic: true,
            bin: PathBuf::new(),
            cli: PathBuf::new(),
            node: None,
            remote: None,
            password: None,
        }
    }

    async fn command(
        &self,
        local: &str,
        remote_operation: &str,
        instance: Option<&str>,
    ) -> Result<askpass::PreparedCommand, String> {
        if self.automatic && let Some(remote) = &self.remote {
            let password = if remote.password_auth {
                Some(self.password.as_ref().ok_or("Password required. Edit this machine and enter its password.")?)
            } else { None };
            return ssh_auto::command(&remote.host, local, instance, password).await;
        }
        let installation = if self.automatic {
            Some(installation::resolve().await?)
        } else {
            None
        };
        let bin = installation.as_ref().map_or(&self.bin, |locator| &locator.node);
        let mut native = std::process::Command::new(bin);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            native.creation_flags(0x08000000); // CREATE_NO_WINDOW
        }
        let mut command = Command::from(native);
        if let Some(locator) = installation {
            command
                .arg("--experimental-strip-types")
                .arg(locator.cli)
                .arg(format!("desktop-{local}"))
                .env("GENTLE_BRIDGE_DESKTOP_REGISTRY", locator.registry)
                .stderr(Stdio::null())
                .kill_on_drop(true);
            if let Some(instance) = instance {
                command.arg(instance);
            }
            return Ok(command.into());
        }
        command.env("GENTLE_BRIDGE_CLI", &self.cli);
        if let Some(node) = &self.node {
            command.env("GENTLE_BRIDGE_NODE", node);
        } else {
            command.env_remove("GENTLE_BRIDGE_NODE");
        }
        if let Some(remote) = &self.remote {
            command.args([remote_operation, &remote.host, &remote.cli]);
            if let Some(node) = &remote.node {
                command.env("GENTLE_BRIDGE_REMOTE_NODE", node);
            } else {
                command.env_remove("GENTLE_BRIDGE_REMOTE_NODE");
            }
        } else {
            command.arg(local);
        }
        if let Some(instance) = instance {
            command.arg(instance);
        }
        command.stderr(Stdio::null()).kill_on_drop(true);
        Ok(command.into())
    }

    fn password_mode(&self) -> bool {
        self.remote.as_ref().is_some_and(|remote| remote.password_auth)
    }

    async fn list(&self) -> Result<Vec<Session>, String> {
        let mut command = self.command("list", "remote-list", None).await?;
        command.stdin(Stdio::null()).stdout(Stdio::piped());
        let deadline = Duration::from_secs(if self.remote.is_some() { 100 } else { 40 });
        future::race(
            async {
                let mut child = command
                    .spawn()
                    .map_err(|e| format!("Discovery helper could not start: {e}"))?;
                let stdout = child.stdout.take().ok_or("Missing discovery stdout")?;
                let mut bytes = Vec::new();
                stdout
                    .take(OUTPUT_LIMIT + 1)
                    .read_to_end(&mut bytes)
                    .await
                    .map_err(|e| e.to_string())?;
                if bytes.len() as u64 > OUTPUT_LIMIT {
                    return Err("Discovery response exceeds limit".into());
                }
                let status = child.status().await.map_err(|e| e.to_string())?;
                if !status.success() {
                    if self.password_mode() && status.code() == Some(255) {
                        return Err("SSH connection failed. Verify password, host key and network; save settings to retry.".into());
                    }
                    return Err(format!("Discovery helper exited: {status}"));
                }
                decode(&bytes)
            },
            async {
                Timer::after(deadline).await;
                Err("Discovery helper timed out".into())
            },
        )
        .await
    }
}

fn configured_sources(
    bin: PathBuf,
    cli: PathBuf,
    remotes: &[Remote],
    automatic_local: bool,
) -> Result<Vec<Source>, String> {
    let needs_legacy = !automatic_local || remotes.iter().any(|r| !r.cli.is_empty());
    if needs_legacy && (!bin.is_absolute() || !cli.is_absolute()) {
        return Err("GENTLE_BRIDGE_DISCOVERY_BIN and GENTLE_BRIDGE_CLI must be absolute paths".into());
    }
    let mut ids = HashSet::from(["local"]);
    let mut password_hosts = HashSet::new();
    for remote in remotes.iter().filter(|remote| remote.password_auth) {
        if !password_hosts.insert(remote.host.as_str()) {
            return Err("Duplicate password-authenticated SSH destination".into());
        }
    }
    let mut sources = vec![if automatic_local {
        Source::automatic_local()
    } else {
        Source {
            automatic: false,
            bin: bin.clone(),
            cli: cli.clone(),
            node: None,
            remote: None,
            password: None,
        }
    }];
    for remote in remotes {
        if remote.id.is_empty()
            || !remote
                .id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
            || !ids.insert(remote.id.as_str())
            || !ssh_auto::valid_host(&remote.host)
            || (remote.cli.is_empty() && remote.node.is_some())
            || (remote.password_auth && (!remote.cli.is_empty() || !remote.host.contains('@')))
            || (remote.remember_password && !remote.password_auth)
        {
            return Err("Invalid or duplicate external discovery source".into());
        }
        sources.push(Source {
            automatic: remote.cli.is_empty(),
            bin: bin.clone(),
            cli: cli.clone(),
            node: None,
            remote: Some(remote.clone()),
            password: None,
        });
    }
    Ok(sources)
}

#[derive(Clone, Default, Debug, PartialEq, Eq)]
enum State {
    #[default]
    Loading,
    Ready,
    Unavailable(String),
}

#[derive(Default)]
struct Snapshot {
    label: String,
    state: State,
    sessions: Vec<Session>,
}

impl Snapshot {
    /// An unchanged poll must not wake the workspace navigator.
    fn matches_result(&self, result: &Result<Vec<Session>, String>) -> bool {
        match result {
            Ok(rows) => self.state == State::Ready && self.sessions == *rows,
            Err(error) => matches!(&self.state, State::Unavailable(current) if current == error),
        }
    }

    fn finish(&mut self, result: Result<Vec<Session>, String>) -> bool {
        match result {
            Ok(rows) => {
                let changed = self.state != State::Ready || self.sessions != rows;
                self.state = State::Ready;
                self.sessions = rows;
                changed
            }
            Err(error) => {
                let next = State::Unavailable(error);
                let changed = self.state != next;
                self.state = next;
                changed
            }
        }
    }

    fn counts(&self) -> (usize, usize, usize) {
        let workspaces = self
            .sessions
            .iter()
            .map(|row| &row.cwd)
            .collect::<HashSet<_>>()
            .len();
        let working = self
            .sessions
            .iter()
            .filter(|row| {
                row.status == AgentStatus::Working && row.process_state == ProcessState::Running
            })
            .count();
        (self.sessions.len(), workspaces, working)
    }
}

/// Global app state. Source identity is independent of remote cwd and agent
/// session ID. Unavailable rows are retained for display only, not attachment.
#[derive(Default)]
pub struct ExternalDiscovery {
    sources: BTreeMap<String, Snapshot>,
    configuration_error: Option<String>,
    config: Config,
    generation: u64,
    attachments: BTreeMap<attachment::Key, attachment::Entry>,
    attachment_token: u64,
    chats: BTreeMap<attachment::Key, chat_stream::Entry>,
    chat_token: u64,
    prompt_requests: BTreeMap<attachment::Key, prompt::Submission>,
    stop_requests: BTreeMap<attachment::Key, prompt::StopState>,
    passwords: BTreeMap<String, Arc<askpass::Secret>>,
    installing: bool,
    bridge_status: BTreeMap<String, diagnostics::BridgeStatus>,
    bridge_checks: BTreeMap<String, Task<()>>,
    bridge_check_epoch: u64,
    bridge_check_tokens: BTreeMap<String, u64>,
    saving_settings: bool,
    install_notice: Option<String>,
    _tasks: BTreeMap<String, Task<()>>,
    source_epochs: BTreeMap<String, u64>,
    next_source_epoch: u64,
}

impl Global for ExternalDiscovery {}

impl ExternalDiscovery {
    pub fn enabled(&self) -> bool {
        self.config.enabled
    }

    fn is_current_source(&self, id: &str, generation: u64, epoch: u64) -> bool {
        self.generation == generation && self.source_epochs.get(id) == Some(&epoch)
    }
}

/// A saved configuration is an explicit opt-in; no helper runs by default.
pub fn init(cx: &mut App) {
    cx.set_global(ExternalDiscovery::default());
    match config::load() {
        Ok(config) => {
            let sources = config.sources();
            cx.global_mut::<ExternalDiscovery>().config = config;
            match sources {
                Ok(sources) => start_sources(sources, cx),
                Err(error) => cx.global_mut::<ExternalDiscovery>().configuration_error = Some(error),
            }
        }
        Err(error) => cx.global_mut::<ExternalDiscovery>().configuration_error = Some(error),
    }
}

fn save_config(
    config: Config,
    pending: BTreeMap<String, Arc<askpass::Secret>>,
    cx: &mut App,
) -> Result<(), String> {
    let config = config.into_automatic();
    let sources = config.sources()?;
    config::save(&config)?;
    let catalog = cx.global_mut::<ExternalDiscovery>();
    catalog.passwords.retain(|host, _| {
        config.remotes.iter().any(|r| r.password_auth && &r.host == host)
    });
    catalog.passwords.extend(pending.into_iter().filter(|(host, _)| {
        config.remotes.iter().any(|r| r.password_auth && &r.host == host)
    }));
    catalog.config = config;
    start_sources(sources, cx);
    Ok(())
}

fn start_sources(sources: Vec<Source>, cx: &mut App) {
    let generation = cx.update_global::<ExternalDiscovery, _>(|catalog, _| {
        catalog.generation = catalog.generation.checked_add(1).expect("discovery generation exhausted");
        catalog._tasks.clear();
        catalog.bridge_checks.clear();
        catalog.bridge_status.clear();
        catalog.bridge_check_tokens.clear();
        catalog.source_epochs.clear();
        catalog.attachments.clear();
        catalog.chats.clear();
        catalog.sources.clear();
        catalog.configuration_error = None;
        catalog.generation
    });
    for source in sources {
        start_source(source, generation, cx);
    }
}

/// Retry only this machine, without resetting other sources or their streams.
fn reconnect_source(id: &str, cx: &mut App) -> Result<(), String> {
    let catalog = cx.global::<ExternalDiscovery>();
    let generation = catalog.generation;
    let source = catalog.config.sources()?.into_iter().find(|source| source.id() == id)
        .ok_or_else(|| "Machine discovery is disabled or the connection no longer exists.".to_owned())?;
    start_source(source, generation, cx);
    Ok(())
}

/// Explicit and automatic first checks share one in-flight probe per machine.
fn check_bridge(id: &str, cx: &mut App) -> Result<(), String> {
    let catalog = cx.global::<ExternalDiscovery>();
    if catalog.installing { return Err("Installation is in progress.".into()); }
    if catalog.bridge_checks.contains_key(id) { return Ok(()); }
    let mut source = catalog.config.sources()?.into_iter().find(|source| source.id() == id)
        .ok_or("Enable discovery and save the machine before checking.")?;
    if let Some(remote) = &source.remote {
        source.password = catalog.passwords.get(&remote.host).cloned();
        if remote.password_auth && source.password.is_none() { return Err("Enter the SSH password before checking.".into()); }
    }
    let id = id.to_owned();
    let token = cx.update_global::<ExternalDiscovery, _>(|catalog, _| {
        catalog.bridge_check_epoch = catalog.bridge_check_epoch.checked_add(1).expect("bridge check token exhausted");
        let token = catalog.bridge_check_epoch;
        catalog.bridge_check_tokens.insert(id.clone(), token);
        catalog.bridge_status.insert(id.clone(), diagnostics::BridgeStatus::Checking);
        token
    });
    let task_id = id.clone();
    let task = cx.spawn(async move |cx| {
        let status = cx.background_executor().spawn(async move { diagnostics::inspect(&source).await }).await;
        cx.update(|cx| cx.update_global::<ExternalDiscovery, _>(|catalog, _| {
            if catalog.bridge_check_tokens.get(&id) == Some(&token) {
                catalog.bridge_status.insert(id.clone(), status);
                catalog.bridge_check_tokens.remove(&id);
                catalog.bridge_checks.remove(&id);
            }
        }));
    });
    cx.global_mut::<ExternalDiscovery>().bridge_checks.insert(task_id, task);
    Ok(())
}

fn start_source(mut source: Source, generation: u64, cx: &mut App) {
    let log = std::env::var_os("GENTLE_BRIDGE_DISCOVERY_LOG").is_some_and(|v| v == "1");
    if let Some(remote) = &source.remote {
        source.password = cx.global::<ExternalDiscovery>().passwords.get(&remote.host).cloned();
    }
    let id = source.id().to_owned();
    let label = source.remote.as_ref().map_or_else(
        || "This computer".to_string(),
        |remote| remote.host.clone(),
    );
    let epoch = cx.update_global::<ExternalDiscovery, _>(|catalog, _| {
        catalog._tasks.remove(&id);
        catalog.bridge_checks.remove(&id);
        catalog.bridge_check_tokens.remove(&id);
        catalog.bridge_status.remove(&id);
        catalog.next_source_epoch = catalog.next_source_epoch.checked_add(1).expect("discovery source epoch exhausted");
        let epoch = catalog.next_source_epoch;
        catalog.source_epochs.insert(id.clone(), epoch);
        let snapshot = catalog.sources.entry(id.clone()).or_default();
        snapshot.label = label;
        snapshot.state = State::Loading;
        epoch
    });
    let task_id = id.clone();
    let task = cx.spawn(async move |cx| {
        if let Some(remote) = &source.remote
            && remote.password_auth && remote.remember_password && source.password.is_none()
        {
            let host = remote.host.clone();
            let key = askpass::credential_key(&host);
            if let Ok(Some((account, bytes))) = cx.update(|cx| cx.read_credentials(&key)).await
                && account == host
                && let Ok(secret) = askpass::Secret::new(bytes)
            {
                let secret = Arc::new(secret);
                let current = cx.update(|cx| {
                    let catalog = cx.global_mut::<ExternalDiscovery>();
                    if !catalog.is_current_source(&id, generation, epoch) { return false; }
                    catalog.passwords.insert(host, secret.clone());
                    true
                });
                if !current { return; }
                source.password = Some(secret);
            }
        }
        let mut checked_bridge = false;
        loop {
            let worker_source = source.clone();
            let result = cx
                .background_executor()
                .spawn(async move { worker_source.list().await })
                .await;
            // Password auth can cause account lockout. Any failed poll
            // stops this source until the user explicitly reconnects or saves again.
            let stop_password_retry = source.password_mode() && result.is_err();
            // A first successful list, or a missing locator after successful
            // authentication, can be diagnosed without needing an active agent.
            let inspect = !checked_bridge && (result.is_ok() || result.as_ref().err().is_some_and(|error| diagnostics::missing_locator(error)));
            let source_exists = cx.update(|cx| {
                let catalog = cx.global::<ExternalDiscovery>();
                if !catalog.is_current_source(&id, generation, epoch) {
                    return false;
                }
                if !catalog.sources.contains_key(&id) { return false; }
                // Recheck once the first registered agent becomes visible
                // after a previously unregistered package was installed.
                let became_ready = result.is_ok() && catalog.sources[&id].state != State::Ready;
                if inspect || became_ready {
                    let _ = check_bridge(&id, cx);
                }
                // Reborrow after a diagnostic may have updated global state.
                let snapshot = &cx.global::<ExternalDiscovery>().sources[&id];
                if snapshot.matches_result(&result) {
                    if result.is_ok() { chat_stream::recover_source(&id, cx); }
                    return true;
                }
                let ready = result.is_ok();
                let current = cx.update_global::<ExternalDiscovery, _>(|catalog, _| {
                    if !catalog.is_current_source(&id, generation, epoch) {
                        return false;
                    }
                    if let Ok(rows) = &result {
                        catalog.retain_discovered(&id, rows);
                    }
                    let Some(snapshot) = catalog.sources.get_mut(&id) else {
                        return false;
                    };
                    let result = if stop_password_retry {
                        result.map_err(|error| format!("{error} · Reconnect to retry."))
                    } else {
                        result
                    };
                    if snapshot.finish(result) && log {
                        let (sessions, workspaces, working) = snapshot.counts();
                        eprintln!(
                            "external discovery [{id}]: {:?}; {sessions} sessions, {workspaces} workspaces, {working} working",
                            snapshot.state
                        );
                    }
                    true
                });
                if current && ready { chat_stream::recover_source(&id, cx); }
                current
            });
            checked_bridge |= inspect;
            if !source_exists || stop_password_retry {
                break;
            }
            cx.background_executor().timer(INTERVAL).await;
        }
    });
    cx.global_mut::<ExternalDiscovery>()._tasks.insert(task_id, task);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reconnect_epoch_invalidates_only_the_restarted_machine() {
        let mut catalog = ExternalDiscovery {
            generation: 7,
            ..Default::default()
        };
        catalog.source_epochs.insert("local".into(), 1);
        catalog.source_epochs.insert("remote".into(), 2);
        assert!(catalog.is_current_source("local", 7, 1));
        assert!(catalog.is_current_source("remote", 7, 2));
        catalog.source_epochs.insert("remote".into(), 3);
        assert!(catalog.is_current_source("local", 7, 1));
        assert!(!catalog.is_current_source("remote", 7, 2));
        assert!(catalog.is_current_source("remote", 7, 3));
        assert!(!catalog.is_current_source("remote", 6, 3));
    }

    fn row(id: &str) -> serde_json::Value {
        json!({"schemaVersion":1,"protocolVersion":1,"instanceId":id,"pid":42,
            "sessionId":"persisted","cwd":"/same/path","model":null,
            "status":"idle","processState":"running"})
    }

    const ID: &str = "00000000-0000-4000-8000-000000000001";
    const ID2: &str = "00000000-0000-4000-8000-000000000002";

    fn envelope(version: u32, rows: Vec<serde_json::Value>) -> Vec<u8> {
        serde_json::to_vec(&json!({"version":version,"sessions":rows})).unwrap()
    }

    #[test]
    fn rejects_bad_versions_duplicate_and_invalid_instances() {
        assert!(decode(&envelope(2, vec![])).is_err());
        assert!(decode(&envelope(1, vec![row(ID), row(ID)])).is_err());
        assert!(decode(&envelope(1, vec![row("not-an-id")])).is_err());
        assert!(decode(&envelope(1, vec![row(ID)])).is_ok());
    }

    #[test]
    fn failure_retains_last_rows_and_empty_success_clears_them() {
        let mut snapshot = Snapshot::default();
        assert!(snapshot.finish(decode(&envelope(1, vec![row(ID2), row(ID)]))));
        assert_eq!(snapshot.sessions[0].instance_id, ID);
        assert_eq!(snapshot.counts(), (2, 1, 0));
        assert!(snapshot.matches_result(&decode(&envelope(1, vec![row(ID), row(ID2)]))));
        assert!(snapshot.finish(Err("offline".into())));
        assert!(snapshot.matches_result(&Err("offline".into())));
        assert!(matches!(snapshot.state, State::Unavailable(_)));
        assert_eq!(snapshot.sessions.len(), 2);
        assert!(snapshot.finish(Ok(vec![])));
        assert_eq!(snapshot.state, State::Ready);
        assert!(snapshot.sessions.is_empty());
    }

    #[test]
    fn source_ids_cannot_collide() {
        let remote = Remote {
            id: "local".into(),
            host: "host".into(),
            cli: "/bridge/cli.ts".into(),
            node: None,
            password_auth: false,
            remember_password: false,
        };
        let root = std::env::current_dir().unwrap();
        assert!(configured_sources(root.join("helper"), root.join("cli.ts"), &[remote], false).is_err());
        assert!(configured_sources("relative".into(), root.join("cli.ts"), &[], false).is_err());
    }
}
