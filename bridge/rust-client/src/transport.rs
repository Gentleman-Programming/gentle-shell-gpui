use crate::{Client, Error, Result, Status, instance_id};
use serde::{Deserialize, Serialize};
use std::{path::PathBuf, process::Stdio, time::Duration};
use tokio::{io::AsyncReadExt, process::Command, time::timeout};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Transport {
    Unix,
    Pipe,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessState {
    Running,
    Suspended,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    pub schema_version: u32,
    pub protocol_version: u32,
    pub instance_id: String,
    pub pid: u32,
    pub process_identity: String,
    pub session_id: String,
    pub cwd: String,
    pub model: Option<String>,
    pub status: Status,
    pub started_at: String,
    pub updated_at: String,
    pub transport: Option<Transport>,
    pub process_state: ProcessState,
}
#[derive(Clone, Debug)]
pub struct Remote {
    pub host: String,
    pub cli: String,
    pub node: Option<String>,
}
#[derive(Clone, Debug)]
pub struct Bridge {
    node: PathBuf,
    cli: PathBuf,
    remote: Option<Remote>,
    deadline: Duration,
}
impl Bridge {
    pub fn local(cli: impl Into<PathBuf>) -> Self {
        Self {
            node: "node".into(),
            cli: cli.into(),
            remote: None,
            deadline: Duration::from_secs(30),
        }
    }
    pub fn remote(cli: impl Into<PathBuf>, remote: Remote) -> Self {
        Self {
            remote: Some(remote),
            deadline: Duration::from_secs(90),
            ..Self::local(cli)
        }
    }
    pub fn with_node(mut self, path: impl Into<PathBuf>) -> Self {
        self.node = path.into();
        self
    }
    pub fn with_timeout(mut self, deadline: Duration) -> Self {
        self.deadline = deadline;
        self
    }
    pub(crate) fn is_remote(&self) -> bool {
        self.remote.is_some()
    }
    fn command(&self, operation: &str, id: Option<&str>) -> Command {
        let mut command = Command::new(&self.node);
        #[cfg(windows)]
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
        command.arg("--experimental-strip-types").arg(&self.cli);
        if let Some(remote) = &self.remote {
            command.args(["remote", &remote.host, &remote.cli]);
            if let Some(node) = &remote.node {
                command.env("GENTLE_BRIDGE_REMOTE_NODE", node);
            } else {
                command.env_remove("GENTLE_BRIDGE_REMOTE_NODE");
            }
        }
        command.arg(operation);
        if let Some(id) = id {
            command.arg(id);
        }
        command.kill_on_drop(true).stderr(Stdio::null());
        command
    }
    pub async fn list(&self) -> Result<Vec<Session>> {
        const LIMIT: u64 = 4 * 1024 * 1024;
        let mut child = self
            .command("list", None)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()?;
        let output = child
            .stdout
            .take()
            .ok_or(Error::Protocol("missing helper stdout"))?;
        let bytes = timeout(self.deadline, async {
            let mut bytes = Vec::new();
            output.take(LIMIT + 1).read_to_end(&mut bytes).await?;
            if bytes.len() as u64 > LIMIT {
                return Err(Error::Protocol("discovery output exceeds limit"));
            }
            let status = child.wait().await?;
            if !status.success() {
                return Err(Error::Helper(status));
            }
            Ok(bytes)
        })
        .await
        .map_err(|_| Error::Timeout)??;
        let sessions: Vec<Session> = serde_json::from_slice(&bytes)?;
        let mut seen = std::collections::HashSet::new();
        for session in &sessions {
            instance_id(&session.instance_id)?;
            if session.schema_version != 1
                || session.protocol_version != 1
                || session.pid == 0
                || session.session_id.is_empty()
                || session.cwd.is_empty()
                || !seen.insert(session.instance_id.to_ascii_lowercase())
            {
                return Err(Error::Protocol("invalid session metadata"));
            }
        }
        Ok(sessions)
    }
    pub async fn connect(&self, id: &str) -> Result<Client> {
        instance_id(id)?;
        let mut child = self
            .command("relay", Some(id))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let input = child
            .stdin
            .take()
            .ok_or(Error::Protocol("missing helper stdin"))?;
        let output = child
            .stdout
            .take()
            .ok_or(Error::Protocol("missing helper stdout"))?;
        Client::handshake(id, output, input, Some(child), self.deadline).await
    }
}
