//! Read-only external chat transport. The runtime, not GPUI, owns the transcript.
use std::{collections::HashSet, process::Stdio, time::Duration};

use gpui_kit::{App, BorrowAppContext as _};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use smol::{Timer, future, io::{AsyncBufReadExt as _, AsyncReadExt as _, BufReader}};

use super::{ExternalDiscovery, Source, attachment::Key};

const MAX_LINE: u64 = 64 * 1024;
const MAX_ROWS: usize = 4096;
const MAX_BYTES: usize = 32 * 1024 * 1024;
pub(super) const MAX_STREAMS: usize = 4;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Status { Idle, Working }

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum RowPhase { Streaming, Complete }

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum Row {
    Message { id: String, phase: RowPhase, message: Value },
    Tool { id: String, phase: RowPhase, event: Value },
}

impl Row {
    pub(super) fn key(&self) -> (bool, &str) {
        match self {
            Self::Message { id, .. } => (false, id),
            Self::Tool { id, .. } => (true, id),
        }
    }

    fn bytes(&self) -> usize {
        serde_json::to_vec(self).map_or(MAX_BYTES + 1, |bytes| bytes.len())
    }

    fn valid(&self) -> bool {
        let (_, id) = self.key();
        !id.is_empty() && id.len() <= 1024 && !id.chars().any(char::is_control)
    }
}

#[derive(Debug)]
pub(super) struct Transcript {
    pub seq: u64,
    pub status: Status,
    pub turn: Option<u64>,
    pub rows: Vec<Row>,
    pub row_revisions: Vec<u64>,
    bytes: usize,
}

impl Transcript {
    fn remove(&mut self, key: (bool, &str)) {
        if let Some(index) = self.rows.iter().position(|row| row.key() == key) {
            self.bytes -= self.rows[index].bytes();
            self.rows.remove(index);
            self.row_revisions.remove(index);
        }
    }

    fn upsert(&mut self, row: Row, seq: u64) -> Result<(), String> {
        let index = self.rows.iter().position(|existing| existing.key() == row.key());
        let previous = index.map_or(0, |index| self.rows[index].bytes());
        let bytes = self.bytes - previous + row.bytes();
        if bytes > MAX_BYTES || (index.is_none() && self.rows.len() >= MAX_ROWS) {
            return Err("External transcript exceeds desktop limits".into());
        }
        self.bytes = bytes;
        if let Some(index) = index {
            self.rows[index] = row;
            self.row_revisions[index] = seq;
        } else if row.key().0 {
            self.rows.push(row);
            self.row_revisions.push(seq);
        } else {
            // Snapshot order is persisted messages followed by active tools.
            let index = self.rows.iter().position(|row| row.key().0).unwrap_or(self.rows.len());
            self.rows.insert(index, row);
            self.row_revisions.insert(index, seq);
        }
        Ok(())
    }

    fn apply(&mut self, seq: u64, event: Event) -> Result<(), String> {
        if self.seq.checked_add(1) != Some(seq) {
            return Err("External transcript sequence gap".into());
        }
        match event {
            Event::Status(status, turn) => {
                self.status = status;
                self.turn = turn;
                if status == Status::Idle {
                    let mut index = 0;
                    let rows = &self.rows;
                    self.row_revisions.retain(|_| { let keep = !rows[index].key().0; index += 1; keep });
                    self.rows.retain(|row| !row.key().0);
                    self.bytes = self.rows.iter().map(Row::bytes).sum();
                }
            }
            Event::Upsert(row) => self.upsert(row, seq)?,
            Event::ToolEnd(id) => self.remove((true, &id)),
            Event::Reset => {}
        }
        self.seq = seq;
        Ok(())
    }
}

#[derive(Debug)]
enum Event {
    Status(Status, Option<u64>),
    Upsert(Row),
    ToolEnd(String),
    Reset,
}

fn decode_event(kind: &str, data: Value) -> Result<Event, String> {
    match kind {
        "agent.start" | "agent.end" => {
            let expected = if kind == "agent.start" { Status::Working } else { Status::Idle };
            let status: Status = serde_json::from_value(data.get("status").cloned().unwrap_or(Value::Null))
                .map_err(|_| "Invalid external agent status")?;
            if status != expected { return Err("Invalid external agent event".into()); }
            let turn = data.get("turn").and_then(Value::as_u64).filter(|turn| *turn > 0 && status == Status::Working);
            Ok(Event::Status(status, turn))
        }
        "history.reset" => Ok(Event::Reset),
        "message.start" | "message.update" | "message.end" | "tool.start" | "tool.update" | "tool.end" => {
            let row: Row = serde_json::from_value(data).map_err(|_| "Invalid external transcript row")?;
            let (tool, id) = row.key();
            let phase = match &row { Row::Message { phase, .. } | Row::Tool { phase, .. } => *phase };
            if !row.valid() || tool != kind.starts_with("tool.")
                || (phase == RowPhase::Complete) != kind.ends_with(".end") {
                return Err("External event row does not match its kind".into());
            }
            if tool && kind == "tool.end" { Ok(Event::ToolEnd(id.to_owned())) }
            else { Ok(Event::Upsert(row)) }
        }
        _ => Err("Unsupported external transcript event".into()),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Envelope {
    version: u32,
    instance_id: String,
    #[serde(flatten)]
    frame: Frame,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Frame {
    Heartbeat,
    SnapshotBegin { seq: u64, status: Status, count: usize, #[serde(default)] turn: Option<u64> },
    SnapshotRow { index: usize, row: Row },
    SnapshotEnd { seq: u64 },
    Event { seq: u64, kind: String, data: Value },
}

struct Pending {
    transcript: Transcript,
    count: usize,
    keys: HashSet<(bool, String)>,
}

#[derive(Default)]
struct Decoder {
    seq: Option<u64>,
    pending: Option<Pending>,
    needs_snapshot: bool,
}

enum Update {
    Refreshing,
    Snapshot(Transcript),
    Event(u64, Event),
    Failed(String),
}

impl Decoder {
    fn read(&mut self, line: &str, instance: &str) -> Result<Option<Update>, String> {
        if line.len() as u64 > MAX_LINE { return Err("External transcript frame too large".into()); }
        let envelope: Envelope = serde_json::from_str(line).map_err(|_| "Invalid external transcript frame")?;
        if envelope.version != 1 || envelope.instance_id != instance {
            return Err("Unexpected external transcript identity or version".into());
        }
        match envelope.frame {
            Frame::Heartbeat => Ok(None),
            Frame::SnapshotBegin { seq, status, count, turn } => {
                if self.pending.is_some() || count > MAX_ROWS || self.seq.is_some_and(|previous| seq < previous) {
                    return Err("Invalid external snapshot header".into());
                }
                self.pending = Some(Pending {
                    transcript: Transcript { seq, status, turn: turn.filter(|turn| *turn > 0 && status == Status::Working), rows: Vec::with_capacity(count), row_revisions: Vec::with_capacity(count), bytes: 0 },
                    count, keys: HashSet::new(),
                });
                Ok(Some(Update::Refreshing))
            }
            Frame::SnapshotRow { index, row } => {
                let pending = self.pending.as_mut().ok_or("Snapshot row without header")?;
                let (tool, id) = row.key();
                if !row.valid() || index != pending.transcript.rows.len() || index >= pending.count
                    || !pending.keys.insert((tool, id.to_owned())) {
                    return Err("Invalid or duplicate external snapshot row".into());
                }
                pending.transcript.bytes += row.bytes();
                if pending.transcript.bytes > MAX_BYTES {
                    return Err("External snapshot exceeds byte limit".into());
                }
                pending.transcript.rows.push(row);
                pending.transcript.row_revisions.push(pending.transcript.seq);
                Ok(None)
            }
            Frame::SnapshotEnd { seq } => {
                let pending = self.pending.take().ok_or("Snapshot end without header")?;
                if pending.transcript.seq != seq || pending.transcript.rows.len() != pending.count {
                    return Err("Incomplete external snapshot".into());
                }
                self.seq = Some(seq);
                self.needs_snapshot = false;
                Ok(Some(Update::Snapshot(pending.transcript)))
            }
            Frame::Event { seq, kind, data } => {
                if self.pending.is_some() || self.needs_snapshot || self.seq.and_then(|s| s.checked_add(1)) != Some(seq) {
                    return Err("External transcript event out of sequence".into());
                }
                let event = decode_event(&kind, data)?;
                self.seq = Some(seq);
                self.needs_snapshot = matches!(event, Event::Reset);
                Ok(Some(Update::Event(seq, event)))
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Phase {
    Connecting,
    Refreshing,
    Live,
    Failed(String),
}

pub(super) struct Entry {
    token: u64,
    snapshot_revision: u64,
    retries: u8,
    pub phase: Phase,
    pub transcript: Option<Transcript>,
    stop: async_channel::Sender<()>,
}

#[cfg(test)]
pub(super) fn test_entry(rows: Vec<Row>) -> Entry {
    let (stop, _stopped) = async_channel::bounded(1);
    let mut transcript = Transcript {
        seq: 0, status: Status::Idle, turn: None, rows: Vec::new(),
        row_revisions: Vec::new(), bytes: 0,
    };
    for row in rows {
        transcript.apply(transcript.seq + 1, Event::Upsert(row)).unwrap();
    }
    Entry { token: 1, snapshot_revision: 1, retries: 0, phase: Phase::Live,
        transcript: Some(transcript), stop }
}

impl Entry {
    pub(super) fn presentation_epoch(&self) -> (u64, u64) {
        (self.token, self.snapshot_revision)
    }

    fn accept(&mut self, update: Update) {
        // A failed reducer closes the worker. Already queued frames must not
        // move this entry back to Live; only a new token can reconnect.
        if matches!(self.phase, Phase::Failed(_)) {
            return;
        }
        match update {
            Update::Refreshing => self.phase = Phase::Refreshing,
            Update::Snapshot(transcript) => {
                self.snapshot_revision = self.snapshot_revision.wrapping_add(1);
                self.transcript = Some(transcript);
                self.phase = Phase::Live;
            }
            Update::Event(seq, event) => {
                let reset = matches!(event, Event::Reset);
                let result = self.transcript.as_mut().ok_or_else(|| "Event without transcript".to_owned())
                    .and_then(|transcript| transcript.apply(seq, event));
                match result {
                    Ok(()) if reset => self.phase = Phase::Refreshing,
                    Ok(()) => self.phase = Phase::Live,
                    Err(error) => {
                        self.phase = Phase::Failed(error);
                        self.stop.close();
                    }
                }
            }
            Update::Failed(error) => self.phase = Phase::Failed(error),
        }
    }
}

async fn read_stream(
    source: Source, instance: &str, updates: &async_channel::Sender<Update>,
) -> Result<(), String> {
    let mut command = source.command("watch-live", "remote-watch", Some(instance)).await?;
    command.stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut child = command.spawn().map_err(|e| format!("Could not start external chat: {e}"))?;
    // Keep stdin open. Cancellation drops it and the owned helper; the agent
    // is never a child of this process and never receives abort.
    let _stdin = child.stdin.take().ok_or("Missing chat stdin")?;
    let stdout = child.stdout.take().ok_or("Missing chat stdout")?;
    let mut reader = BufReader::new(stdout);
    let mut decoder = Decoder::default();
    loop {
        let mut line = String::new();
        let mut bounded = (&mut reader).take(MAX_LINE + 1);
        let timeout = if decoder.seq.is_none() || decoder.pending.is_some() || decoder.needs_snapshot { 120 } else { 25 };
        let n = {
            future::race(
                async { bounded.read_line(&mut line).await.map_err(|e| e.to_string()) },
                async {
                    Timer::after(Duration::from_secs(timeout)).await;
                    Err("External transcript heartbeat or snapshot timed out".into())
                },
            ).await?
        };
        if n == 0 { return Err("External chat disconnected. Reconnect to refresh history.".into()); }
        if n as u64 > MAX_LINE || !line.ends_with('\n') {
            return Err("Invalid or oversized external chat frame".into());
        }
        if let Some(update) = decoder.read(&line, instance)? {
            updates.send(update).await.map_err(|_| "External chat closed")?;
        }
    }
}

pub(super) fn open(key: Key, cx: &mut App) {
    open_attempt(key, 0, cx);
}

fn open_attempt(key: Key, retries: u8, cx: &mut App) {
    let catalog = cx.global::<ExternalDiscovery>();
    if catalog.chats.get(&key).is_some_and(|entry| !matches!(entry.phase, Phase::Failed(_))) {
        return;
    }
    if !catalog.chats.contains_key(&key) && catalog.chats.len() >= MAX_STREAMS { return; }
    let Some(source) = catalog.target(&key) else { return; };
    if !source.automatic { return; }
    let (stop, stopped) = async_channel::bounded(1);
    let token = cx.update_global::<ExternalDiscovery, _>(|catalog, _| {
        catalog.chat_token = catalog.chat_token.checked_add(1).expect("chat token exhausted");
        let token = catalog.chat_token;
        let transcript = catalog.chats.remove(&key).and_then(|entry| entry.transcript);
        catalog.chats.insert(key.clone(), Entry { token, snapshot_revision: 0, retries, phase: Phase::Connecting, transcript, stop });
        token
    });
    cx.spawn(async move |cx| {
        let (updates, receiver) = async_channel::bounded(16);
        let instance = key.instance.clone();
        let task = cx.background_executor().spawn(async move {
            let result = future::race(
                async { read_stream(source, &instance, &updates).await },
                async { let _ = stopped.recv().await; Ok(()) },
            ).await;
            if let Err(error) = result {
                let _ = updates.send(Update::Failed(error)).await;
            }
        });
        while let Ok(update) = receiver.recv().await {
            cx.update(|cx| cx.update_global::<ExternalDiscovery, _>(|catalog, _| {
                if let Some(entry) = catalog.chats.get_mut(&key) && entry.token == token {
                    entry.accept(update);
                    if entry.phase == Phase::Live && entry.transcript.as_ref().is_some_and(|t| catalog.stop_requests.get(&key).is_some_and(|state| state.completed(t.status, t.turn))) {
                        catalog.stop_requests.remove(&key);
                    }
                }
            }));
        }
        task.await;
    }).detach();
}

// Discovery drives bounded read-only retries after a failure. Password
// sources always require an explicit retry to avoid account lockouts.
pub(super) fn recover_source(id: &str, cx: &mut App) {
    let catalog = cx.global::<ExternalDiscovery>();
    let candidates: Vec<_> = catalog.chats.iter().filter_map(|(key, entry)| {
        if key.source != id || entry.retries >= 2 || !matches!(entry.phase, Phase::Failed(_)) {
            return None;
        }
        let source = catalog.target(key)?;
        (!source.password_mode() && source.automatic).then(|| (key.clone(), entry.retries + 1))
    }).collect();
    for (key, retries) in candidates { open_attempt(key, retries, cx); }
}

impl Entry {
    pub(super) fn unavailable(&mut self, message: &str) {
        self.stop.close();
        self.phase = Phase::Failed(message.into());
    }
}

pub(super) fn close(key: &Key, cx: &mut App) {
    cx.update_global::<ExternalDiscovery, _>(|catalog, _| {
        catalog.chats.remove(key);
    });
}

#[cfg(test)]
mod tests {
    use super::{Decoder, Event, MAX_ROWS, Row, RowPhase, Status, Transcript, Update, Value};

    fn frame(data: Value) -> String {
        let mut frame = data.as_object().unwrap().clone();
        frame.insert("version".into(), 1.into());
        frame.insert("instanceId".into(), "agent".into());
        serde_json::to_string(&frame).unwrap()
    }

    fn message(text: &str, phase: &str) -> Value {
        serde_json::json!({"kind":"message","id":"m1","phase":phase,"message":{"role":"assistant","content":text}})
    }

    #[test]
    fn snapshot_is_atomic_and_updates_replace_same_message() {
        let mut decoder = Decoder::default();
        assert!(matches!(decoder.read(&frame(serde_json::json!({"type":"snapshot_begin","seq":4,"status":"working","count":1})), "agent").unwrap(), Some(Update::Refreshing)));
        assert!(decoder.read(&frame(serde_json::json!({"type":"snapshot_row","index":0,"row":message("a","streaming")})), "agent").unwrap().is_none());
        let Some(Update::Snapshot(mut transcript)) = decoder.read(&frame(serde_json::json!({"type":"snapshot_end","seq":4})), "agent").unwrap() else { panic!("missing snapshot") };
        let Some(Update::Event(seq, event)) = decoder.read(&frame(serde_json::json!({"type":"event","seq":5,"kind":"message.end","data":message("answer","complete")})), "agent").unwrap() else { panic!("missing event") };
        transcript.apply(seq, event).unwrap();
        assert_eq!(transcript.seq, 5);
        assert_eq!(transcript.rows.len(), 1);
        assert_eq!(transcript.row_revisions, vec![5]);
        assert!(matches!(&transcript.rows[0], Row::Message { message, phase: RowPhase::Complete, .. } if message["content"] == "answer"));
        assert!(decoder.read(&frame(serde_json::json!({"type":"event","seq":7,"kind":"agent.end","data":{"status":"idle"}})), "agent").is_err());
    }

    #[test]
    fn tool_updates_are_transient_and_complete_messages_survive_idle() {
        let mut transcript = Transcript { seq: 0, status: Status::Working, turn: Some(1), rows: Vec::new(), row_revisions: Vec::new(), bytes: 0 };
        let message = serde_json::from_value(message("hello", "complete")).unwrap();
        transcript.apply(1, Event::Upsert(message)).unwrap();
        let tool = |phase| Row::Tool {
            id: "tool-1".into(), phase, event: serde_json::json!({"toolName":"read"})
        };
        transcript.apply(2, Event::Upsert(tool(RowPhase::Streaming))).unwrap();
        transcript.apply(3, Event::Upsert(tool(RowPhase::Streaming))).unwrap();
        assert_eq!(transcript.rows.len(), 2);
        assert_eq!(transcript.row_revisions, vec![1, 3]);
        transcript.apply(4, Event::ToolEnd("tool-1".into())).unwrap();
        assert_eq!(transcript.row_revisions, vec![1]);
        assert_eq!(transcript.rows.len(), 1);
        transcript.apply(5, Event::Status(Status::Idle, None)).unwrap();
        assert_eq!(transcript.status, Status::Idle);
        assert_eq!(transcript.rows.len(), 1);
        assert!(transcript.bytes > 0);
    }

    #[test]
    fn heartbeat_does_not_advance_sequence_or_replace_history() {
        let mut decoder = Decoder::default();
        let heartbeat = frame(serde_json::json!({"type":"heartbeat"}));
        assert!(decoder.read(&heartbeat, "other").is_err());
        decoder.read(&frame(serde_json::json!({"type":"snapshot_begin","seq":3,"status":"idle","count":0})), "agent").unwrap();
        assert!(decoder.read(&heartbeat, "agent").unwrap().is_none());
        decoder.read(&frame(serde_json::json!({"type":"snapshot_end","seq":3})), "agent").unwrap();
        assert!(decoder.read(&heartbeat, "agent").unwrap().is_none());
        assert!(matches!(decoder.read(&frame(serde_json::json!({"type":"event","seq":4,"kind":"agent.start","data":{"status":"working","turn":1}})), "agent").unwrap(), Some(Update::Event(4, Event::Status(Status::Working, Some(1))))));
    }

    #[test]
    fn turn_identity_is_authoritative_and_cleared_at_end() {
        let mut decoder = Decoder::default();
        decoder.read(&frame(serde_json::json!({"type":"snapshot_begin","seq":4,"status":"working","count":0,"turn":2})), "agent").unwrap();
        let Some(Update::Snapshot(mut transcript)) = decoder.read(&frame(serde_json::json!({"type":"snapshot_end","seq":4})), "agent").unwrap() else { panic!("missing snapshot") };
        assert_eq!(transcript.turn, Some(2));
        transcript.apply(5, Event::Status(Status::Idle, None)).unwrap();
        assert_eq!(transcript.turn, None);
        transcript.apply(6, Event::Status(Status::Working, Some(3))).unwrap();
        assert_eq!(transcript.turn, Some(3));
    }

    #[test]
    fn duplicate_rows_and_excessive_snapshot_count_are_rejected() {
        let mut decoder = Decoder::default();
        let too_many = frame(serde_json::json!({"type":"snapshot_begin","seq":0,"status":"idle","count":MAX_ROWS+1}));
        assert!(decoder.read(&too_many, "agent").is_err());
        decoder.read(&frame(serde_json::json!({"type":"snapshot_begin","seq":0,"status":"idle","count":2})), "agent").unwrap();
        decoder.read(&frame(serde_json::json!({"type":"snapshot_row","index":0,"row":message("a","complete")})), "agent").unwrap();
        assert!(decoder.read(&frame(serde_json::json!({"type":"snapshot_row","index":1,"row":message("b","complete")})), "agent").is_err());
    }

    #[test]
    fn reset_requires_new_snapshot_and_wrong_identity_fails() {
        let mut decoder = Decoder::default();
        let begin = frame(serde_json::json!({"type":"snapshot_begin","seq":0,"status":"idle","count":0}));
        assert!(decoder.read(&begin, "other").is_err());
        decoder.read(&begin, "agent").unwrap();
        decoder.read(&frame(serde_json::json!({"type":"snapshot_end","seq":0})), "agent").unwrap();
        assert!(matches!(decoder.read(&frame(serde_json::json!({"type":"event","seq":1,"kind":"history.reset","data":{}})), "agent").unwrap(), Some(Update::Event(1, Event::Reset))));
        assert!(decoder.read(&frame(serde_json::json!({"type":"event","seq":2,"kind":"agent.start","data":{"status":"working"}})), "agent").is_err());
        decoder.read(&frame(serde_json::json!({"type":"snapshot_begin","seq":2,"status":"working","count":1})), "agent").unwrap();
        assert!(decoder.read(&frame(serde_json::json!({"type":"snapshot_end","seq":2})), "agent").is_err());
    }
}
