use crate::{Error, MAX_FRAME, MAX_SAFE_INTEGER, Result, instance_id, new_request_id, request_id};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader},
    process::Child,
    time::timeout,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Idle,
    Working,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Streaming,
    Complete,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HistoryRow {
    Message {
        id: String,
        phase: Phase,
        message: Value,
    },
    Tool {
        id: String,
        phase: Phase,
        event: Value,
    },
}
impl HistoryRow {
    pub fn id(&self) -> &str {
        match self {
            Self::Message { id, .. } | Self::Tool { id, .. } => id,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub seq: u64,
    pub rows: Vec<HistoryRow>,
    pub status: Status,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Event {
    #[serde(rename = "type")]
    pub frame_type: String,
    pub instance_id: String,
    pub seq: u64,
    pub kind: String,
    pub data: Value,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlAction {
    SendPrompt,
    Abort,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlCode {
    Dispatched,
    AbortRequested,
    Busy,
    Idle,
    Disabled,
    InvalidPrompt,
    IdConflict,
    ReceiptLimit,
    HostError,
    DispatchUncertain,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlReceipt {
    #[serde(rename = "type")]
    pub frame_type: String,
    pub id: String,
    pub action: ControlAction,
    pub ok: bool,
    pub code: ControlCode,
}

type Reader = Box<dyn AsyncRead + Unpin + Send>;
type Writer = Box<dyn AsyncWrite + Unpin + Send>;

struct Wire {
    reader: BufReader<Reader>,
    writer: Writer,
    pending: Vec<u8>,
}
impl Wire {
    async fn read(&mut self) -> Result<Value> {
        loop {
            let chunk = self.reader.fill_buf().await?;
            if chunk.is_empty() {
                return if self.pending.is_empty() {
                    Err(Error::Disconnected)
                } else {
                    Err(Error::Protocol("unterminated frame"))
                };
            }
            let newline = chunk.iter().position(|&b| b == b'\n');
            let length = newline.unwrap_or(chunk.len());
            if self.pending.len() + length > MAX_FRAME {
                return Err(Error::Protocol("oversized frame"));
            }
            self.pending.extend_from_slice(&chunk[..length]);
            self.reader
                .consume(length + if newline.is_some() { 1 } else { 0 });
            if newline.is_some() {
                let frame = std::mem::take(&mut self.pending);
                let value: Value = serde_json::from_slice(&frame)?;
                if !value.is_object() {
                    return Err(Error::Protocol("expected JSON object"));
                }
                return Ok(value);
            }
        }
    }
    async fn write(&mut self, value: &Value) -> Result<()> {
        let mut bytes = serde_json::to_vec(value)?;
        if bytes.len() > MAX_FRAME {
            return Err(Error::Input("oversized frame"));
        }
        bytes.push(b'\n');
        self.writer.write_all(&bytes).await?;
        self.writer.flush().await?;
        Ok(())
    }
}

/// A request connection. Use a separate connection for streaming events.
/// A timed-out or cancelled request must not be reused; dropping kills only its helper.
pub struct Client {
    wire: Wire,
    child: Option<Child>,
    instance: String,
    deadline: Duration,
    ready: bool,
}
impl Client {
    pub(crate) async fn handshake(
        id: &str,
        reader: impl AsyncRead + Unpin + Send + 'static,
        writer: impl AsyncWrite + Unpin + Send + 'static,
        child: Option<Child>,
        deadline: Duration,
    ) -> Result<Self> {
        instance_id(id)?;
        let mut client = Self {
            wire: Wire {
                reader: BufReader::new(Box::new(reader)),
                writer: Box::new(writer),
                pending: Vec::new(),
            },
            child,
            instance: id.into(),
            deadline,
            ready: true,
        };
        let hello = client.exchange(json!({"type":"hello","version":1})).await?;
        if hello["type"] != "hello_ok" || hello["version"] != 1 || hello["instanceId"] != id {
            return Err(Error::Protocol("unexpected handshake identity or version"));
        }
        Ok(client)
    }
    pub fn instance_id(&self) -> &str {
        &self.instance
    }
    fn invalidate(&mut self) {
        self.ready = false;
        if let Some(child) = &mut self.child {
            let _ = child.start_kill();
        }
    }
    async fn exchange(&mut self, request: Value) -> Result<Value> {
        if !self.ready {
            return Err(Error::Closed);
        }
        self.ready = false; // remains false if this future is cancelled
        let result = timeout(self.deadline, async {
            self.wire.write(&request).await?;
            self.wire.read().await
        })
        .await
        .map_err(|_| Error::Timeout)
        .and_then(|v| v);
        match result {
            Ok(response) if response["type"] == "error" => {
                self.invalidate();
                Err(Error::Rejected(
                    response["code"].as_str().unwrap_or("unknown").to_owned(),
                ))
            }
            Ok(response) => {
                self.ready = true;
                Ok(response)
            }
            Err(error) => {
                self.invalidate();
                Err(error)
            }
        }
    }
    fn checked<T>(&mut self, result: Result<T>) -> Result<T> {
        if result.is_err() {
            self.invalidate();
        }
        result
    }
    pub async fn ping(&mut self) -> Result<()> {
        let id = new_request_id();
        let response = self.exchange(json!({"type":"ping","id":id})).await?;
        self.checked(if response["type"] == "pong" && response["id"] == id {
            Ok(())
        } else {
            Err(Error::Protocol("invalid pong"))
        })
    }
    pub async fn history(&mut self) -> Result<Snapshot> {
        let id = new_request_id();
        let header = self.exchange(json!({"type":"snapshot","id":id})).await?;
        let result = (|| {
            if header["type"] != "snapshot_ok" || header["id"] != id {
                return Err(Error::Protocol("invalid snapshot header"));
            }
            let seq = cursor(&header["seq"])?;
            let count = cursor(&header["count"])?;
            if count > 50_000 {
                return Err(Error::Protocol("snapshot row limit exceeded"));
            }
            let status: Status = serde_json::from_value(header["status"].clone())?;
            Ok((seq, count, status))
        })();
        let (seq, count, status) = self.checked(result)?;
        let mut rows = Vec::new();
        let mut bytes = 0usize;
        let mut seen = std::collections::HashSet::new();
        for index in 0..count {
            let item_id = new_request_id();
            let item = self
                .exchange(json!({"type":"history_item","id":item_id,"index":index}))
                .await?;
            let result = (|| {
                if item["type"] != "history_item_ok"
                    || item["id"] != item_id
                    || item["index"] != index
                {
                    return Err(Error::Protocol("invalid history item"));
                }
                let row: HistoryRow = serde_json::from_value(item["row"].clone())?;
                if row.id().is_empty() || !seen.insert(row.id().to_owned()) {
                    return Err(Error::Protocol("invalid or duplicate row ID"));
                }
                bytes += serde_json::to_vec(&row)?.len();
                if bytes > 64 * 1024 * 1024 {
                    return Err(Error::Protocol("snapshot byte limit exceeded"));
                }
                Ok(row)
            })();
            rows.push(self.checked(result)?);
        }
        Ok(Snapshot { seq, rows, status })
    }
    async fn control(
        &mut self,
        request: Value,
        id: &str,
        action: ControlAction,
    ) -> Result<ControlReceipt> {
        request_id(id)?;
        if !self.ready {
            return Err(Error::Closed);
        }
        let result = async {
            let response = self.exchange(request).await?;
            let receipt: ControlReceipt = serde_json::from_value(response)?;
            let success = match action {
                ControlAction::SendPrompt => ControlCode::Dispatched,
                ControlAction::Abort => ControlCode::AbortRequested,
            };
            if receipt.frame_type != "control_result"
                || receipt.id != id
                || receipt.action != action
                || receipt.ok != (receipt.code == success)
                || (receipt.code == ControlCode::Dispatched && action != ControlAction::SendPrompt)
                || (receipt.code == ControlCode::AbortRequested && action != ControlAction::Abort)
            {
                return Err(Error::Protocol("invalid control receipt"));
            }
            Ok(receipt)
        }
        .await;
        self.checked(result).map_err(|error| Error::Unconfirmed {
            id: id.to_owned(),
            source: Box::new(error),
        })
    }
    /// Supply a stable request ID. A receipt confirms admission, not model completion.
    pub async fn send_prompt(&mut self, id: &str, text: &str) -> Result<ControlReceipt> {
        let trimmed = text.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
        if trimmed.is_empty()
            || text.len() > 16 * 1024
            || trimmed.starts_with('/')
            || trimmed.starts_with('!')
            || text.contains('\0')
        {
            return Err(Error::Input("invalid plain-text prompt"));
        }
        self.control(
            json!({"type":"send_prompt","id":id,"text":text}),
            id,
            ControlAction::SendPrompt,
        )
        .await
    }
    pub async fn abort(&mut self, id: &str) -> Result<ControlReceipt> {
        self.control(json!({"type":"abort","id":id}), id, ControlAction::Abort)
            .await
    }
    /// Consume the request connection and turn it into a dedicated event stream.
    /// None means replay is unavailable; reconnect and obtain a fresh snapshot.
    pub async fn subscribe(mut self, after: u64) -> Result<Option<Subscription>> {
        if after > MAX_SAFE_INTEGER {
            return Err(Error::Input("invalid event cursor"));
        }
        let id = new_request_id();
        let reply = self
            .exchange(json!({"type":"subscribe","id":id,"after":after}))
            .await?;
        if reply["id"] != id {
            return Err(Error::Protocol("invalid subscription ID"));
        }
        if reply["type"] == "resync_required" {
            return Ok(None);
        }
        if reply["type"] != "subscribed" || reply["after"] != after {
            return Err(Error::Protocol("invalid subscription acknowledgement"));
        }
        Ok(Some(Subscription {
            client: self,
            cursor: after,
            failed: false,
        }))
    }
}
fn cursor(value: &Value) -> Result<u64> {
    value
        .as_u64()
        .filter(|v| *v <= MAX_SAFE_INTEGER)
        .ok_or(Error::Protocol("invalid cursor"))
}

/// Dedicated event connection. Idle waits are not request timeouts.
/// Reading is cancellation-safe: partial frame bytes remain in the connection.
pub struct Subscription {
    client: Client,
    cursor: u64,
    failed: bool,
}
impl Subscription {
    pub fn cursor(&self) -> u64 {
        self.cursor
    }
    pub async fn next_event(&mut self) -> Result<Event> {
        if self.failed {
            return Err(Error::Closed);
        }
        let result = async {
            let frame = self.client.wire.read().await?;
            if frame["type"] == "error" {
                return Err(Error::Rejected(
                    frame["code"].as_str().unwrap_or("unknown").to_owned(),
                ));
            }
            let event: Event = serde_json::from_value(frame)?;
            if event.frame_type != "event"
                || event.instance_id != self.client.instance
                || event.seq > MAX_SAFE_INTEGER
                || event.seq != self.cursor + 1
                || event.kind.is_empty()
            {
                return Err(Error::Protocol("event identity or sequence mismatch"));
            }
            Ok(event)
        }
        .await;
        match result {
            Ok(event) => {
                self.cursor = event.seq;
                Ok(event)
            }
            Err(error) => {
                self.failed = true;
                self.client.invalidate();
                Err(error)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{duplex, split};
    const ID: &str = "12345678-1234-1234-1234-123456789abc";
    async fn fixture() -> (Client, tokio::task::JoinHandle<()>) {
        let (local, remote) = duplex(128 * 1024);
        let (read, write) = split(local);
        let (read_peer, mut write_peer) = split(remote);
        let task = tokio::spawn(async move {
            let mut reader = BufReader::new(read_peer);
            let mut line = String::new();
            while reader.read_line(&mut line).await.unwrap() != 0 {
                let req: Value = serde_json::from_str(&line).unwrap();
                let mut response = match req["type"].as_str().unwrap() {
                    "hello" => json!({"type":"hello_ok","version":1,"instanceId":ID}),
                    "ping" => json!({"type":"pong","id":req["id"]}),
                    "snapshot" => json!({"type":"snapshot_ok","id":req["id"],"seq":7,"count":1,"status":"idle"}),
                    "history_item" => json!({"type":"history_item_ok","id":req["id"],"index":0,"row":{"kind":"message","id":"m1","phase":"complete","message":{"role":"user","content":"ñ 🚀"}}}),
                    "send_prompt" => json!({"type":"control_result","id":req["id"],"action":"send_prompt","ok":true,"code":"dispatched"}),
                    "abort" => json!({"type":"control_result","id":req["id"],"action":"abort","ok":false,"code":"idle"}),
                    "subscribe" if req["after"] == 7 => json!({"type":"subscribed","id":req["id"],"after":7}),
                    "subscribe" => json!({"type":"resync_required","id":req["id"]}),
                    _ => panic!("unexpected request"),
                }.to_string();
                response.push('\n');
                if req["type"] == "subscribe" && req["after"] == 7 {
                    response.push_str(&json!({"type":"event","instanceId":ID,"seq":8,"kind":"agent.start","data":{"status":"working"}}).to_string());
                    response.push('\n');
                    response.push_str(&json!({"type":"event","instanceId":ID,"seq":10,"kind":"agent.end","data":{"status":"idle"}}).to_string());
                    response.push('\n');
                }
                // Split across arbitrary UTF-8 and frame boundaries.
                for chunk in response.as_bytes().chunks(3) {
                    if write_peer.write_all(chunk).await.is_err() {
                        return;
                    }
                }
                line.clear();
            }
        });
        (
            Client::handshake(ID, read, write, None, Duration::from_secs(1))
                .await
                .unwrap(),
            task,
        )
    }
    #[tokio::test]
    async fn protocol_roundtrip_and_sequence_gap() {
        let (mut client, peer) = fixture().await;
        client.ping().await.unwrap();
        let snapshot = client.history().await.unwrap();
        assert_eq!(snapshot.seq, 7);
        assert_eq!(snapshot.rows[0].id(), "m1");
        assert!(client.send_prompt("request-1", "ñ 🚀").await.unwrap().ok);
        assert_eq!(
            client.abort("request-2").await.unwrap().code,
            ControlCode::Idle
        );
        assert!(matches!(
            client.send_prompt("r", "/command").await,
            Err(Error::Input(_))
        ));
        let mut stream = client.subscribe(7).await.unwrap().unwrap();
        assert_eq!(stream.next_event().await.unwrap().seq, 8);
        assert!(matches!(stream.next_event().await, Err(Error::Protocol(_))));
        drop(stream);
        peer.await.unwrap();
    }
    #[tokio::test]
    async fn stale_cursor_requests_snapshot() {
        let (client, peer) = fixture().await;
        assert!(client.subscribe(0).await.unwrap().is_none());
        peer.await.unwrap();
    }
    #[tokio::test]
    async fn rejects_oversized_frame() {
        let (local, mut peer) = duplex(MAX_FRAME * 2);
        let (reader, writer) = split(local);
        peer.write_all(&vec![b'x'; MAX_FRAME + 1]).await.unwrap();
        assert!(matches!(
            Client::handshake(ID, reader, writer, None, Duration::from_secs(1)).await,
            Err(Error::Protocol(_))
        ));
    }
}
