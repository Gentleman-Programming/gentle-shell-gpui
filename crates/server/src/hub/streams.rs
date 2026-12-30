//! Byte streams to the ports of the machines the hub reaches
//! ([`Hub::open_stream`], `tcp_open`), over a few connections of their own to
//! each machine's server ([`Pools`]), never the machine's shared one: up to
//! [`wire::TCP_STREAMS_LIMIT`] streams on each, a new one reached only when all
//! are full, [`POOLS`] at most, one with no stream closed after [`POOL_IDLE`].
//! Each stream holds to its window both ways ([`wire::TCP_WINDOW`],
//! `tcp_ack`): what its port sends waits for its reader, a window at most,
//! acknowledged as the reader takes it, so a slow reader slows its own stream
//! only, never cut and never holding the others back; what it is sent waits
//! until its server acknowledged enough of what came before. Data beyond the
//! window, or an acknowledgement of more than was sent, ends the stream with an
//! error ([`wire::TCP_OVERRUN`], [`wire::TCP_OVERACK`]). A connection lost ends
//! its streams with an error. A server whose `hello` doesn't say `tcp` is too
//! old ([`TOO_OLD`]) and is asked nothing.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak, mpsc};
use std::time::{Duration, Instant};

use anyhow::Result;
use pi_rpc::remote::relay as wire;
use pi_rpc::remote::{Connection, plain};
use serde_json::Value;

use super::{ANSWER_DEADLINE, Failure, Hub, refusal};

/// Why a machine's ports can't be opened: its server doesn't.
pub const TOO_OLD: &str = "its gentle-shell-server is too old to open its ports";

/// The most connections of their own for streams the hub keeps to one
/// machine ([`Pools`]).
const POOLS: usize = 4;

/// How long a connection for streams stays open with no stream.
pub(super) const POOL_IDLE: Duration = Duration::from_secs(60);

/// How often a remote stream's writer waiting on its connection looks
/// again.
const WAIT_STEP: Duration = Duration::from_millis(20);

/// Why a remote stream's reader fails once its connection is gone.
const LOST: &str = "the connection to that machine was lost";

/// Why a stream to another machine failed when its server didn't answer
/// the `tcp_open` in time.
const UNANSWERED: &str = "that machine did not open the stream";

/// Why a stream to another machine failed when its server's answer to the
/// `tcp_open` wasn't as the relay says it.
const MALFORMED: &str = "that machine's answer was malformed";

/// Why a remote stream's reader fails once the hub lets its machine go.
pub(super) const LET_GO: &str = "the hub no longer follows that machine";

/// Bytes a connection may have unsent (its peer behind on all its streams)
/// before a stream's writer waits for it, as `tcp.rs`'s other end does.
const BACKLOG: usize = 1024 * 1024;

impl Hub {
    /// A byte stream to `port` on `machine`, another one the hub reaches,
    /// through one of the connections of their own to that machine's server
    /// ([`Pools`], `tcp_open`), never the machine's shared one. That server
    /// refuses its own ports ([`wire::tcp_own_port`]).
    // T5c of odd/tasks/link-bridge.md, the gateway opening these, removes it.
    #[allow(dead_code)]
    pub fn open_stream(&self, machine: &str, port: u16) -> Result<Upstream, Failure> {
        if machine == super::THIS {
            return Err(Failure::Unknown(format!("{machine:?} is this machine")));
        }
        let link = self.link(machine)?;
        // As last connected: one too old is not reached again for nothing.
        let peer = link.connection.lock().unwrap();
        if peer.as_ref().is_some_and(|peer| !peer.tcp) {
            return Err(Failure::Unsupported(TOO_OLD.into()));
        }
        drop(peer);
        link.pools.open(port, || self.reach(&link.target))
    }
}

/// A byte stream to a port of a machine ([`Hub::open_stream`]): `reader`
/// reads what the port sends (0 once it closed; an error once the stream
/// failed, as another machine's server says, [`wire::tcp_closed_cleanly`]),
/// `writer` sends it bytes. Dropping all three closes it.
// T5c reads them: it removes this too.
#[allow(dead_code)]
pub struct Upstream {
    pub reader: Box<dyn Read + Send>,
    pub writer: Box<dyn Write + Send>,
    /// Close it now, from any thread: a read waiting returns 0, a write
    /// fails.
    pub cut: Arc<dyn Fn() + Send + Sync>,
}

/// A machine's connections of their own for streams ([`Hub::open_stream`]):
/// at most [`POOLS`], each carrying up to [`wire::TCP_STREAMS_LIMIT`]
/// streams; a new one is reached only when all are full.
pub(super) struct Pools {
    /// None once closed: no stream opens after.
    open: Mutex<Option<Vec<Arc<Pool>>>>,
    /// How long one with no stream stays open ([`POOL_IDLE`]).
    idle: Duration,
    /// How long a `tcp_open` may go unanswered ([`ANSWER_DEADLINE`]).
    answer: Duration,
}

impl Pools {
    pub(super) fn new(idle: Duration) -> Arc<Self> {
        Self::answering_within(idle, ANSWER_DEADLINE)
    }

    /// [`Self::new`], a `tcp_open` unanswered for `answer` failing.
    fn answering_within(idle: Duration, answer: Duration) -> Arc<Self> {
        Arc::new(Self {
            open: Mutex::new(Some(Vec::new())),
            idle,
            answer,
        })
    }

    /// A stream to `port` on a connection with room for it, reached with
    /// `reach` when none has (tried twice before the streams waiting for
    /// it fail).
    fn open(
        self: &Arc<Self>,
        port: u16,
        reach: impl Fn() -> Result<(Connection, Value)>,
    ) -> Result<Upstream, Failure> {
        let (pool, new) = {
            let mut open = self.open.lock().unwrap();
            let open = open
                .as_mut()
                .ok_or_else(|| Failure::Unreachable(LET_GO.into()))?;
            match open.iter().find(|pool| pool.reserve()) {
                Some(pool) => (pool.clone(), false),
                None if open.len() < POOLS => {
                    let pool = Pool::reserved(Arc::downgrade(self));
                    open.push(pool.clone());
                    (pool, true)
                }
                None => {
                    return Err(Failure::Unreachable(format!(
                        "at most {} streams to that machine may be open at once",
                        POOLS * wire::TCP_STREAMS_LIMIT
                    )));
                }
            }
        };
        if new {
            let reached = reach().or_else(|error| {
                eprintln!("hub: could not reach that machine for streams, trying again: {error:#}");
                reach()
            });
            pool.connect(reached, self.idle);
        }
        pool.open(port, self.answer)
    }

    /// Let go of `pool`, closed.
    fn forget(&self, pool: &Pool) {
        if let Some(open) = self.open.lock().unwrap().as_mut() {
            open.retain(|open| !std::ptr::eq(Arc::as_ptr(open), pool));
        }
    }

    /// Close every connection, ending their streams with `why`; none opens
    /// after.
    pub(super) fn close(&self, why: &str) {
        let open = self.open.lock().unwrap().take();
        for pool in open.into_iter().flatten() {
            pool.shut(Failure::Unreachable(why.into()), None);
        }
    }

    #[cfg(all(test, unix))]
    fn len(&self) -> usize {
        self.open.lock().unwrap().as_ref().map_or(0, Vec::len)
    }
}

/// Where a [`Pool`]'s connection stands.
enum Phase {
    Connecting,
    Ready,
    /// Closed, or never reached: why, for whoever still asks.
    Closed(Failure),
}

/// One connection of a machine's [`Pools`] and its streams.
struct Pool {
    connection: OnceLock<Connection>,
    state: Mutex<PoolState>,
    /// Told when its phase, or how many streams it has, changed.
    changed: Condvar,
    home: Weak<Pools>,
    counter: AtomicU64,
}

/// Who waits for a `tcp_open`: the stream's id and data, or why not.
type Opening = mpsc::Sender<Result<(String, Arc<Inbox>), Failure>>;

struct PoolState {
    phase: Phase,
    /// Streams asked for and not open yet, counted with `streams` against
    /// [`wire::TCP_STREAMS_LIMIT`].
    opening: usize,
    /// Each open stream's data, by its server's id for it.
    streams: HashMap<String, Arc<Inbox>>,
    /// Who waits for which `tcp_open`, by its id.
    waiting: HashMap<String, Opening>,
    /// Since when it has had no stream.
    idle_since: Instant,
    /// Whether its server left a `tcp_open` unanswered: it takes no new
    /// stream, and closes once those it has end.
    broken: bool,
}

impl PoolState {
    fn idle(&self) -> bool {
        self.opening == 0 && self.streams.is_empty()
    }
}

impl Pool {
    /// A pool not connected yet, with room kept for one stream.
    fn reserved(home: Weak<Pools>) -> Arc<Self> {
        Arc::new(Self {
            connection: OnceLock::new(),
            state: Mutex::new(PoolState {
                phase: Phase::Connecting,
                opening: 1,
                streams: HashMap::new(),
                waiting: HashMap::new(),
                idle_since: Instant::now(),
                broken: false,
            }),
            changed: Condvar::new(),
            home,
            counter: AtomicU64::new(0),
        })
    }

    /// Keep room for one more stream: whether it has it.
    fn reserve(&self) -> bool {
        let mut state = self.state.lock().unwrap();
        let room = !matches!(state.phase, Phase::Closed(_))
            && !state.broken
            && state.opening + state.streams.len() < wire::TCP_STREAMS_LIMIT;
        if room {
            state.opening += 1;
        }
        room
    }

    /// Take `reached`, the connection to its machine's server past `hello`,
    /// read it on a thread of its own and close it once idle for `idle`.
    fn connect(self: &Arc<Self>, reached: Result<(Connection, Value)>, idle: Duration) {
        let connection = match reached {
            Ok((connection, hello)) if plain::runs_tcp(&hello) => connection,
            Ok(_) => {
                self.shut(Failure::Unsupported(TOO_OLD.into()), None);
                return;
            }
            Err(error) => {
                self.shut(Failure::Unreachable(format!("{error:#}")), None);
                return;
            }
        };
        let incoming = connection.incoming();
        let _ = self.connection.set(connection);
        if matches!(self.state.lock().unwrap().phase, Phase::Closed(_)) {
            // Closed while it was being reached (its machine let go): closed
            // here, as closing it found no connection yet to close.
            if let Some(connection) = self.connection.get() {
                connection.finish();
            }
            return;
        }
        let reading = {
            let pool = self.clone();
            std::thread::Builder::new()
                .name("hub-streams".into())
                .spawn(move || {
                    while let Ok(message) = incoming.recv_blocking() {
                        pool.heard(&message);
                    }
                    pool.shut(Failure::Unreachable(LOST.into()), None);
                })
        };
        let watching = reading.and_then(|_| {
            let pool = self.clone();
            std::thread::Builder::new()
                .name("hub-streams-idle".into())
                .spawn(move || pool.watch(idle))
        });
        if let Err(error) = watching {
            self.shut(Failure::Unreachable(error.to_string()), None);
            return;
        }
        let mut state = self.state.lock().unwrap();
        if matches!(state.phase, Phase::Connecting) {
            state.phase = Phase::Ready;
        }
        drop(state);
        self.changed.notify_all();
    }

    /// Close it once it has had no stream for `idle`, or at once once it has
    /// none and is broken.
    fn watch(&self, idle: Duration) {
        let mut state = self.state.lock().unwrap();
        loop {
            if matches!(state.phase, Phase::Closed(_)) {
                return;
            }
            if state.broken && state.idle() {
                drop(state);
                if self.shut(
                    Failure::Unreachable(UNANSWERED.into()),
                    Some(Duration::ZERO),
                ) {
                    return;
                }
                state = self.state.lock().unwrap();
                continue;
            }
            if !state.idle() {
                state = self.changed.wait(state).unwrap();
                continue;
            }
            let left = (state.idle_since + idle).saturating_duration_since(Instant::now());
            if left.is_zero() {
                drop(state);
                // Unless a stream came in the meantime.
                if self.shut(Failure::Unreachable(LOST.into()), Some(idle)) {
                    return;
                }
                state = self.state.lock().unwrap();
                continue;
            }
            state = self.changed.wait_timeout(state, left).unwrap().0;
        }
    }

    /// Close it, its streams ending and whoever waits failing with
    /// `failure`; with `idle`, only if it has had no stream that long.
    /// Whether it is closed.
    fn shut(&self, failure: Failure, idle: Option<Duration>) -> bool {
        let (streams, waiting) = {
            let mut state = self.state.lock().unwrap();
            if matches!(state.phase, Phase::Closed(_)) {
                return true;
            }
            if let Some(idle) = idle
                && !(state.idle() && state.idle_since.elapsed() >= idle)
            {
                return false;
            }
            state.phase = Phase::Closed(failure.clone());
            (
                std::mem::take(&mut state.streams),
                std::mem::take(&mut state.waiting),
            )
        };
        self.changed.notify_all();
        for inbox in streams.into_values() {
            inbox.end(End::Failed(failure.reason().to_string()));
        }
        for (_, waiter) in waiting {
            let _ = waiter.send(Err(failure.clone()));
        }
        if let Some(connection) = self.connection.get() {
            connection.finish();
        }
        if let Some(home) = self.home.upgrade() {
            home.forget(self);
        }
        true
    }

    /// Note a stream fewer: from now on it may be idle.
    fn settle(&self, state: &mut PoolState) {
        if state.idle() {
            state.idle_since = Instant::now();
        }
        self.changed.notify_all();
    }

    /// Send `message` on its connection, if it has one.
    fn send(&self, message: &Value) -> bool {
        self.connection
            .get()
            .is_some_and(|connection| connection.send(message).is_ok())
    }

    /// Open a stream to `port`, with the room kept for it ([`Self::reserve`]),
    /// its server answering within `deadline`.
    fn open(self: &Arc<Self>, port: u16, deadline: Duration) -> Result<Upstream, Failure> {
        let mut state = self.state.lock().unwrap();
        while matches!(state.phase, Phase::Connecting) {
            state = self.changed.wait(state).unwrap();
        }
        if let Phase::Closed(failure) = &state.phase {
            return Err(failure.clone());
        }
        let id = format!("open-{}", self.counter.fetch_add(1, Ordering::Relaxed) + 1);
        let (answer, answered) = mpsc::channel();
        state.waiting.insert(id.clone(), answer);
        drop(state);
        // Failing, the connection is gone: its reader says so.
        self.send(&wire::tcp_open(&id, port));
        let reply = match answered.recv_timeout(deadline) {
            Ok(reply) => reply,
            Err(_) => {
                let mut state = self.state.lock().unwrap();
                if state.waiting.remove(&id).is_some() {
                    state.opening -= 1;
                    // A server that doesn't answer may not be there: no new
                    // stream goes on this connection.
                    state.broken = true;
                    self.settle(&mut state);
                    return Err(Failure::Unreachable(UNANSWERED.into()));
                }
                drop(state);
                // Answered in the meantime.
                answered
                    .recv()
                    .unwrap_or_else(|_| Err(Failure::Unreachable(LOST.into())))
            }
        };
        let (stream, inbox) = reply?;
        let remote = Arc::new(Remote {
            pool: self.clone(),
            stream,
            inbox,
            sending: Mutex::new(()),
        });
        let cut = {
            let remote = remote.clone();
            Arc::new(move || remote.close()) as Arc<dyn Fn() + Send + Sync>
        };
        Ok(Upstream {
            reader: Box::new(RemoteReader {
                remote: remote.clone(),
                piece: Vec::new(),
                at: 0,
            }),
            writer: Box::new(RemoteWriter { remote }),
            cut,
        })
    }

    /// Take `message` from its machine's server, without ever waiting on a
    /// stream's reader.
    fn heard(&self, message: &Value) {
        match wire::parse_tcp_reply(message) {
            Some(wire::TcpReply::Opened { id, stream }) => {
                let mut state = self.state.lock().unwrap();
                match state.waiting.remove(&id) {
                    Some(waiter) => {
                        let inbox = Arc::new(Inbox::default());
                        state.opening -= 1;
                        // Named as one still open: that one gets no more.
                        if let Some(old) = state.streams.insert(stream.clone(), inbox.clone()) {
                            old.end(End::Failed(MALFORMED.into()));
                        }
                        let _ = waiter.send(Ok((stream, inbox)));
                    }
                    // Nobody asked for it, or no longer.
                    None => {
                        self.send(&wire::tcp_close(&stream));
                    }
                }
            }
            Some(wire::TcpReply::Data { stream, data }) => {
                let inbox = self.state.lock().unwrap().streams.get(&stream).cloned();
                if let Some(inbox) = inbox
                    && !inbox.push(data)
                {
                    self.forget(&stream, &inbox);
                    inbox.end(End::Failed(wire::TCP_OVERRUN.into()));
                }
            }
            Some(wire::TcpReply::Acked { stream, bytes }) => {
                let inbox = self.state.lock().unwrap().streams.get(&stream).cloned();
                if let Some(inbox) = inbox
                    && !inbox.acked(bytes)
                {
                    self.forget(&stream, &inbox);
                    inbox.end(End::Failed(wire::TCP_OVERACK.into()));
                }
            }
            Some(wire::TcpReply::Closed { stream, reason }) => {
                let mut state = self.state.lock().unwrap();
                if let Some(inbox) = state.streams.remove(&stream) {
                    self.settle(&mut state);
                    drop(state);
                    // A failure reads as one, never as the port's end.
                    inbox.end(if wire::tcp_closed_cleanly(&reason) {
                        End::Closed
                    } else {
                        End::Failed(reason)
                    });
                }
            }
            // Not as the relay says it: refused now, and its stream closed there.
            None if message["type"] == "tcp_opened" => {
                let mut state = self.state.lock().unwrap();
                if let Some(stream) = message["stream"].as_str() {
                    self.send(&wire::tcp_close(stream));
                }
                if let Some(waiter) = message["id"]
                    .as_str()
                    .and_then(|id| state.waiting.remove(id))
                {
                    state.opening -= 1;
                    self.settle(&mut state);
                    let _ = waiter.send(Err(Failure::Refused(MALFORMED.into())));
                }
            }
            None if message["type"] == "error" => {
                let mut state = self.state.lock().unwrap();
                if let Some(waiter) = message["id"]
                    .as_str()
                    .and_then(|id| state.waiting.remove(id))
                {
                    state.opening -= 1;
                    self.settle(&mut state);
                    let _ = waiter.send(Err(refusal(message)));
                } else if let Some(inbox) = message["stream"]
                    .as_str()
                    .and_then(|stream| state.streams.remove(stream))
                {
                    self.settle(&mut state);
                    drop(state);
                    inbox.end(End::Failed(refusal(message).reason().to_string()));
                }
            }
            None => {}
        }
    }

    /// Let go of `stream`, whose data is `inbox`, while it is one of its
    /// own: its server is told to close it.
    fn forget(&self, stream: &str, inbox: &Arc<Inbox>) {
        let mut state = self.state.lock().unwrap();
        let own = state.streams.get(stream);
        if own.is_some_and(|own| Arc::ptr_eq(own, inbox)) {
            state.streams.remove(stream);
            if matches!(state.phase, Phase::Ready) {
                self.send(&wire::tcp_close(stream));
            }
            self.settle(&mut state);
        }
    }
}

/// How a stream's data ended.
#[derive(Debug, Clone, PartialEq, Eq)]
enum End {
    /// Its server closed it: what came before it is read, then 0.
    Closed,
    /// Cut here: 0 at once.
    Cut,
    /// Failed: what came before it is read, then this error.
    Failed(String),
}

/// A remote stream's data, waiting for its reader (its window at most),
/// and its window both ways.
#[derive(Default)]
struct Inbox {
    state: Mutex<InboxState>,
    /// Told when a piece came, its server acknowledged some of what it was
    /// sent, or it ended.
    ready: Condvar,
}

#[derive(Default)]
struct InboxState {
    pieces: std::collections::VecDeque<Vec<u8>>,
    buffered: usize,
    /// Bytes the reader took and its server wasn't told of yet.
    taken: usize,
    /// Bytes sent its port its server hasn't acknowledged.
    sent: usize,
    end: Option<End>,
}

impl Inbox {
    /// Add `piece` for the reader: false, adding nothing, when its server
    /// sent it beyond the window. Once ended, dropped.
    fn push(&self, piece: Vec<u8>) -> bool {
        let mut state = self.state.lock().unwrap();
        if state.end.is_some() {
            return true;
        }
        if state.buffered + state.taken + piece.len() > wire::TCP_WINDOW {
            return false;
        }
        state.buffered += piece.len();
        state.pieces.push_back(piece);
        self.ready.notify_all();
        true
    }

    /// Its server acknowledged `bytes` more of what it was sent: whether
    /// it was sent that much.
    fn acked(&self, bytes: usize) -> bool {
        let mut state = self.state.lock().unwrap();
        if bytes > state.sent {
            return false;
        }
        state.sent -= bytes;
        self.ready.notify_all();
        true
    }

    /// Wait for room in the window to send its port some of `wanted`
    /// bytes, on `connection` (and for it to catch up, [`BACKLOG`]
    /// unsent at most): how many it may send now, counted as sent; none once
    /// it ended or the connection closed.
    fn room(&self, wanted: usize, connection: &Connection) -> Option<usize> {
        let mut state = self.state.lock().unwrap();
        loop {
            if state.end.is_some() || connection.incoming().is_closed() {
                return None;
            }
            if state.sent < wire::TCP_WINDOW && connection.unsent() <= BACKLOG {
                let size = wanted
                    .min(wire::TCP_CHUNK)
                    .min(wire::TCP_WINDOW - state.sent);
                state.sent += size;
                return Some(size);
            }
            state = self.ready.wait_timeout(state, WAIT_STEP).unwrap().0;
        }
    }

    /// End it, unless it ended already; a cut always, dropping what waits.
    fn end(&self, end: End) {
        let mut state = self.state.lock().unwrap();
        if end == End::Cut {
            state.pieces.clear();
            state.buffered = 0;
            state.end = Some(End::Cut);
        } else if state.end.is_none() {
            state.end = Some(end);
        }
        self.ready.notify_all();
    }

    fn ended(&self) -> bool {
        self.state.lock().unwrap().end.is_some()
    }

    /// The next piece, waiting for it, and how many bytes taken to
    /// acknowledge now (0 until [`wire::TCP_ACK_STEP`]); none at its end.
    fn next(&self) -> std::io::Result<Option<(Vec<u8>, usize)>> {
        let mut state = self.state.lock().unwrap();
        loop {
            if let Some(piece) = state.pieces.pop_front() {
                state.buffered -= piece.len();
                state.taken += piece.len();
                let ack = if state.taken >= wire::TCP_ACK_STEP {
                    std::mem::take(&mut state.taken)
                } else {
                    0
                };
                return Ok(Some((piece, ack)));
            }
            match &state.end {
                None => state = self.ready.wait(state).unwrap(),
                Some(End::Closed | End::Cut) => return Ok(None),
                Some(End::Failed(why)) => return Err(std::io::Error::other(why.clone())),
            }
        }
    }
}

/// A stream on one of a machine's [`Pools`].
struct Remote {
    pool: Arc<Pool>,
    stream: String,
    inbox: Arc<Inbox>,
    /// Held to send its data, so none follows its `tcp_close`.
    sending: Mutex<()>,
}

impl Remote {
    /// Close it: reads end, writes fail, and its server is told, once.
    fn close(&self) {
        let _turn = self.sending.lock().unwrap();
        self.inbox.end(End::Cut);
        self.pool.forget(&self.stream, &self.inbox);
    }

    /// Tell its server the reader took `bytes` more, while it is open.
    fn ack(&self, bytes: usize) {
        let _turn = self.sending.lock().unwrap();
        if !self.inbox.ended() {
            self.pool.send(&wire::tcp_ack(&self.stream, bytes));
        }
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        self.close();
    }
}

/// What a remote stream's port sent, as its server relayed it.
struct RemoteReader {
    remote: Arc<Remote>,
    /// The piece being read, from `at`.
    piece: Vec<u8>,
    at: usize,
}

impl Read for RemoteReader {
    fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
        if into.is_empty() {
            return Ok(0);
        }
        while self.at >= self.piece.len() {
            match self.remote.inbox.next()? {
                Some((piece, ack)) => {
                    (self.piece, self.at) = (piece, 0);
                    if ack > 0 {
                        self.remote.ack(ack);
                    }
                }
                None => return Ok(0),
            }
        }
        let size = into.len().min(self.piece.len() - self.at);
        into[..size].copy_from_slice(&self.piece[self.at..self.at + size]);
        self.at += size;
        Ok(size)
    }
}

/// What a remote stream's port is sent: pieces of at most
/// [`wire::TCP_CHUNK`], each once the stream's window has room for it
/// (waiting as long as it takes, until the stream is cut or ends).
struct RemoteWriter {
    remote: Arc<Remote>,
}

impl Write for RemoteWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let closed = || std::io::Error::from(std::io::ErrorKind::BrokenPipe);
        if bytes.is_empty() {
            return Ok(0);
        }
        let remote = &self.remote;
        let connection = remote.pool.connection.get().ok_or_else(closed)?;
        let size = remote
            .inbox
            .room(bytes.len(), connection)
            .ok_or_else(closed)?;
        let _turn = remote.sending.lock().unwrap();
        if remote.inbox.ended() {
            return Err(closed());
        }
        connection
            .send(&wire::tcp_data(&remote.stream, &bytes[..size]))
            .map_err(|_| closed())?;
        Ok(size)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use anyhow::anyhow;
    use serde_json::json;

    use super::*;

    /// A loopback listener serving each connection with `serve`: its port,
    /// and how many of its connections ended, but those `serve` says came
    /// from another program of this machine probing loopback ports.
    fn stub(serve: fn(std::net::TcpStream) -> bool) -> (u16, Arc<AtomicU64>) {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let ended = Arc::new(AtomicU64::new(0));
        let counted = ended.clone();
        std::thread::spawn(move || {
            for socket in listener.incoming().flatten() {
                let counted = counted.clone();
                std::thread::spawn(move || {
                    if serve(socket) {
                        counted.fetch_add(1, Ordering::SeqCst);
                    }
                });
            }
        });
        (port, ended)
    }

    /// Echo what comes; an HTTP request is another program's probe.
    fn echo(mut socket: std::net::TcpStream) -> bool {
        let mut first = [0u8; 4096];
        let Ok(read) = socket.read(&mut first) else {
            return true;
        };
        if first[..read].starts_with(b"GET ") {
            return false;
        }
        if socket.write_all(&first[..read]).is_ok() {
            let _ = std::io::copy(&mut socket.try_clone().unwrap(), &mut socket);
        }
        true
    }

    fn bye(mut socket: std::net::TcpStream) -> bool {
        let _ = socket.write_all(b"bye");
        true
    }

    fn wait_for(what: &str, done: impl Fn() -> bool) {
        let until = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < until, "{what} never happened");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Write `sent` and read as much back.
    fn round_trip(upstream: &mut Upstream, sent: &[u8]) -> Vec<u8> {
        upstream.writer.write_all(sent).unwrap();
        let mut back = vec![0u8; sent.len()];
        upstream.reader.read_exact(&mut back).unwrap();
        back
    }

    /// Another machine's server, in process: a relay connection whose far
    /// end serves streams as a server does ([`crate::tcp::Streams`]); and
    /// that far end, to close it.
    fn far_end() -> (Connection, Arc<Connection>) {
        far_end_deaf_to(None)
    }

    /// [`far_end`], never answering a `tcp_open` to port `deaf`.
    fn far_end_deaf_to(deaf: Option<u16>) -> (Connection, Arc<Connection>) {
        use pi_rpc::remote::Stream;
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let server = Arc::new(Connection::plain(Stream::Unix(theirs), "far".into()).unwrap());
        let serving = server.clone();
        std::thread::spawn(move || {
            let streams = crate::tcp::Streams::new();
            let incoming = serving.incoming();
            while let Ok(message) = incoming.recv_blocking() {
                let answer = match wire::DeviceMessage::parse(&message) {
                    Ok(wire::DeviceMessage::TcpOpen { port, .. }) if Some(port) == deaf => {
                        continue;
                    }
                    Ok(parsed) => streams.act(1, &serving, |_| None, parsed),
                    Err(why) => Err(why),
                };
                let sent = match answer {
                    Ok(Some(answer)) => serving.send(&answer),
                    Ok(None) => Ok(()),
                    Err(why) => serving.send(&wire::error(&message, &why)),
                };
                if sent.is_err() {
                    break;
                }
            }
            streams.detach(1);
        });
        (
            Connection::plain(Stream::Unix(ours), "test".into()).unwrap(),
            server,
        )
    }

    fn far_server() -> Connection {
        far_end().0
    }

    /// What a server that opens its ports says first.
    fn tcp_hello() -> Value {
        json!({"type": "hello", "version": 1, "tcp": true})
    }

    /// A stream over a connection to another machine's server, reached
    /// afresh.
    fn stream_over(connection: Connection, port: u16) -> Result<Upstream, Failure> {
        let connection = Mutex::new(Some(connection));
        Pools::new(POOL_IDLE).open(port, || {
            let connection = connection.lock().unwrap().take();
            Ok((
                connection.ok_or_else(|| anyhow!("reached once only"))?,
                tcp_hello(),
            ))
        })
    }

    /// A machine's connections for streams, each reached as a far server of
    /// its own, counted.
    struct Far {
        pools: Arc<Pools>,
        ends: Mutex<Vec<Arc<Connection>>>,
        /// A port whose `tcp_open` its far ends never answer.
        deaf: Option<u16>,
    }

    impl Far {
        fn new(idle: Duration) -> Arc<Self> {
            Arc::new(Self {
                pools: Pools::new(idle),
                ends: Mutex::default(),
                deaf: None,
            })
        }

        /// Far ends that never answer a `tcp_open` to `deaf`, one
        /// unanswered for `answer` failing.
        fn deaf_to(deaf: u16, answer: Duration) -> Arc<Self> {
            Arc::new(Self {
                pools: Pools::answering_within(POOL_IDLE, answer),
                ends: Mutex::default(),
                deaf: Some(deaf),
            })
        }

        fn open(&self, port: u16) -> Result<Upstream, Failure> {
            self.pools.open(port, || {
                let (ours, end) = far_end_deaf_to(self.deaf);
                self.ends.lock().unwrap().push(end);
                Ok((ours, tcp_hello()))
            })
        }

        /// How many times a connection was reached.
        fn reached(&self) -> usize {
            self.ends.lock().unwrap().len()
        }
    }

    /// A stream over another machine's connection carries bytes both ways
    /// exactly, more than one piece at a time; dropping it closes the far
    /// port's connection; a far port that closes ends the reads, and then
    /// the writes; a far refusal comes back as it was said.
    #[test]
    fn a_stream_to_another_machine_goes_over_a_connection_of_its_own() {
        let (port, ended) = stub(echo);
        let mut upstream = stream_over(far_server(), port).expect("a stream");
        let sent: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
        assert!(round_trip(&mut upstream, &sent) == sent);
        assert_eq!(round_trip(&mut upstream, b"z"), b"z");
        drop(upstream);
        wait_for("the far port's connection ended", || {
            ended.load(Ordering::SeqCst) == 1
        });

        let (closing, _) = stub(bye);
        let mut upstream = stream_over(far_server(), closing).expect("a stream");
        let mut said = Vec::new();
        upstream.reader.read_to_end(&mut said).unwrap();
        assert_eq!(said, b"bye");
        assert_eq!(
            upstream.writer.write(b"late").unwrap_err().kind(),
            std::io::ErrorKind::BrokenPipe
        );

        let nothing = std::net::TcpListener::bind(("127.0.0.1", 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        assert_eq!(
            stream_over(far_server(), nothing).err(),
            Some(Failure::Refused(format!(
                "nothing answers on port {nothing} of this machine"
            )))
        );
    }

    /// A cut stream reads 0 at once and writes no more, from another
    /// thread than the one reading.
    #[test]
    fn a_stream_to_another_machine_is_cut_from_any_thread() {
        let (port, ended) = stub(echo);
        let Upstream {
            mut reader,
            mut writer,
            cut,
            ..
        } = stream_over(far_server(), port).expect("a stream");
        let reading = std::thread::spawn(move || {
            let mut all = Vec::new();
            reader.read_to_end(&mut all).map(|_| all)
        });
        std::thread::sleep(Duration::from_millis(100));
        cut();
        assert_eq!(reading.join().unwrap().unwrap(), b"");
        assert_eq!(
            writer.write(b"x").unwrap_err().kind(),
            std::io::ErrorKind::BrokenPipe
        );
        drop((writer, cut));
        wait_for("the far port's connection ended", || {
            ended.load(Ordering::SeqCst) == 1
        });
    }

    /// Streams to a machine share its connections: a new one is reached
    /// only once every one open is full, [`POOLS`] at most, and many asked
    /// at once while none is open yet share the first; one more past them
    /// all is refused, and room comes back as a stream is let go.
    #[test]
    fn streams_to_a_machine_share_its_connections_up_to_their_limits() {
        let (port, _) = stub(echo);
        let far = Far::new(POOL_IDLE);
        let at_once: Vec<_> = (0..20)
            .map(|_| {
                let far = far.clone();
                std::thread::spawn(move || far.open(port))
            })
            .collect();
        let mut held: Vec<Upstream> = at_once
            .into_iter()
            .map(|opening| opening.join().unwrap().expect("a stream"))
            .collect();
        assert_eq!(far.reached(), 1, "20 at once");
        while held.len() < wire::TCP_STREAMS_LIMIT {
            held.push(far.open(port).expect("a stream"));
        }
        assert_eq!(far.reached(), 1, "one full connection");
        held.push(far.open(port).expect("a stream"));
        assert_eq!(far.reached(), 2, "a second once the first is full");
        while held.len() < POOLS * wire::TCP_STREAMS_LIMIT {
            held.push(far.open(port).expect("a stream"));
        }
        assert_eq!(far.reached(), POOLS);
        assert_eq!(
            far.open(port).err(),
            Some(Failure::Unreachable(
                "at most 128 streams to that machine may be open at once".into()
            ))
        );
        for (n, upstream) in held.iter_mut().enumerate().step_by(7) {
            let sent = format!("stream {n}");
            assert_eq!(round_trip(upstream, sent.as_bytes()), sent.as_bytes());
        }
        drop(held.pop());
        // Once its server let go of it too.
        let again = Mutex::new(None);
        wait_for("room for one more", || {
            *again.lock().unwrap() = far.open(port).ok();
            again.lock().unwrap().is_some()
        });
        let mut again = again.into_inner().unwrap().unwrap();
        assert_eq!(round_trip(&mut again, b"again"), b"again");
        assert_eq!(far.reached(), POOLS);
    }

    /// Send bytes for ever once told `ours`, until the write fails.
    fn flood(mut socket: std::net::TcpStream) -> bool {
        let mut mark = [0u8; 4];
        if socket.read_exact(&mut mark).is_err() || &mark != b"ours" {
            return false;
        }
        let chunk = vec![7u8; 64 * 1024];
        while socket.write_all(&chunk).is_ok() {}
        true
    }

    /// A stream whose reader stops reading only waits for it, never cut:
    /// another stream on the same connection goes on as if nothing
    /// happened, and the slow one goes on, far past its window, once read;
    /// letting it go closes its port.
    #[test]
    fn a_slow_reader_holds_back_only_its_own_stream() {
        let (flooding, flood_ended) = stub(flood);
        let (echoing, _) = stub(echo);
        let far = Far::new(POOL_IDLE);
        let mut behind = far.open(flooding).expect("a stream");
        behind.writer.write_all(b"ours").unwrap();
        let mut other = far.open(echoing).expect("a stream");
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(round_trip(&mut other, b"still here"), b"still here");
        assert_eq!(far.reached(), 1);
        assert_eq!(flood_ended.load(Ordering::SeqCst), 0, "cut while waiting");
        let mut all = vec![0u8; 8 * 1024 * 1024];
        behind.reader.read_exact(&mut all).unwrap();
        assert!(all.iter().all(|byte| *byte == 7), "not the port's bytes");
        assert_eq!(round_trip(&mut other, b"and on"), b"and on");
        drop(behind);
        wait_for("the slow stream closed at its port", || {
            flood_ended.load(Ordering::SeqCst) == 1
        });
    }

    /// The next message of `kind` `connection` gets (others skipped),
    /// within ten seconds.
    fn heard(connection: &Connection, kind: &str) -> Value {
        let incoming = connection.incoming();
        let until = Instant::now() + Duration::from_secs(10);
        loop {
            match incoming.try_recv() {
                Ok(message) if message["type"] == kind => return message,
                Ok(_) => {}
                Err(error) if error.is_closed() => panic!("closed before {kind}"),
                Err(_) => {
                    assert!(Instant::now() < until, "no {kind} came");
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        }
    }

    /// A server that breaks a stream's window (data beyond it, or an
    /// acknowledgement of more than was sent) ends that stream: it is told
    /// to close it, the reader gets what came within the window and then
    /// why, and writes fail.
    #[test]
    fn a_server_breaking_a_streams_window_ends_the_stream() {
        use pi_rpc::remote::Stream;
        for (overrun, why) in [(true, wire::TCP_OVERRUN), (false, wire::TCP_OVERACK)] {
            let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
            let far = Connection::plain(Stream::Unix(theirs), "far".into()).unwrap();
            let ours = Connection::plain(Stream::Unix(ours), "test".into()).unwrap();
            let opening = std::thread::spawn(move || stream_over(ours, 5173));
            let open = heard(&far, "tcp_open");
            far.send(&wire::tcp_opened(open["id"].as_str().unwrap(), "s1"))
                .unwrap();
            let mut upstream = opening.join().unwrap().expect("a stream");
            if overrun {
                for _ in 0..wire::TCP_WINDOW / wire::TCP_CHUNK {
                    far.send(&wire::tcp_data("s1", &[1u8; wire::TCP_CHUNK]))
                        .unwrap();
                }
                far.send(&wire::tcp_data("s1", b"!")).unwrap();
            } else {
                upstream.writer.write_all(b"hi").unwrap();
                far.send(&wire::tcp_ack("s1", 3)).unwrap();
            }
            assert_eq!(heard(&far, "tcp_close"), wire::tcp_close("s1"));
            let mut chunk = vec![0u8; 64 * 1024];
            let mut read = 0;
            let error = loop {
                match upstream.reader.read(&mut chunk) {
                    Ok(0) => panic!("ended without saying why, after {read}"),
                    Ok(size) => read += size,
                    Err(error) => break error,
                }
            };
            assert_eq!(error.to_string(), why);
            let within = if overrun { wire::TCP_WINDOW } else { 0 };
            assert_eq!(read, within);
            assert_eq!(
                upstream.writer.write(b"x").unwrap_err().kind(),
                std::io::ErrorKind::BrokenPipe
            );
        }
    }

    /// A server that names a new stream as one still open ends the one it
    /// had: its reader is told, never left waiting for what goes to the
    /// other.
    #[test]
    fn a_stream_named_as_another_ends_that_one() {
        use pi_rpc::remote::Stream;
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let far = Connection::plain(Stream::Unix(theirs), "far".into()).unwrap();
        let ours = Mutex::new(Some(
            Connection::plain(Stream::Unix(ours), "test".into()).unwrap(),
        ));
        let pools = Pools::new(POOL_IDLE);
        std::thread::scope(|scope| {
            let open = || {
                let opening = scope.spawn(|| {
                    pools.open(5173, || {
                        Ok((ours.lock().unwrap().take().unwrap(), tcp_hello()))
                    })
                });
                let asked = heard(&far, "tcp_open");
                let id = asked["id"].as_str().unwrap();
                far.send(&wire::tcp_opened(id, "s1")).unwrap();
                opening.join().unwrap().expect("a stream")
            };
            let mut first = open();
            let mut second = open();
            let (told, read) = mpsc::channel();
            std::thread::spawn(move || told.send(first.reader.read(&mut [0u8; 8])));
            let read = read.recv_timeout(Duration::from_secs(10));
            let error = read.expect("the first reader waits on").unwrap_err();
            assert_eq!(error.to_string(), MALFORMED);
            far.send(&wire::tcp_data("s1", b"new")).unwrap();
            let mut got = [0u8; 3];
            second.reader.read_exact(&mut got).unwrap();
            assert_eq!(&got, b"new");
        });
    }

    /// A machine's connection lost mid-stream ends its streams with an
    /// error, and the next stream reaches the machine again.
    #[test]
    fn a_lost_connection_ends_its_streams_and_the_next_reaches_again() {
        let (port, ended) = stub(echo);
        let far = Far::new(POOL_IDLE);
        let mut first = far.open(port).expect("a stream");
        assert_eq!(round_trip(&mut first, b"one"), b"one");
        far.ends.lock().unwrap()[0].finish();
        let error = first.reader.read(&mut [0u8; 8]).unwrap_err();
        assert_eq!(error.to_string(), LOST);
        assert_eq!(
            first.writer.write(b"x").unwrap_err().kind(),
            std::io::ErrorKind::BrokenPipe
        );
        wait_for("the far port's connection ended", || {
            ended.load(Ordering::SeqCst) == 1
        });
        wait_for("the lost connection let go", || far.pools.len() == 0);
        let mut second = far.open(port).expect("a stream");
        assert_eq!(round_trip(&mut second, b"two"), b"two");
        assert_eq!(far.reached(), 2);
    }

    /// A connection with no stream closes once idle long enough, not
    /// before, and never while a stream is held; the next stream reaches
    /// the machine again.
    #[test]
    fn an_idle_connection_closes_and_the_next_reaches_again() {
        let idle = Duration::from_millis(300);
        let (port, _) = stub(echo);
        let far = Far::new(idle);
        let mut held = far.open(port).expect("a stream");
        std::thread::sleep(idle * 3);
        assert_eq!(round_trip(&mut held, b"held"), b"held");
        drop(held);
        let mut back = far.open(port).expect("a stream");
        assert_eq!(round_trip(&mut back, b"back"), b"back");
        drop(back);
        let let_go = Instant::now();
        assert_eq!(far.reached(), 1);
        let end = far.ends.lock().unwrap()[0].clone();
        wait_for("the idle connection closed", || {
            end.incoming().is_closed() && far.pools.len() == 0
        });
        assert!(let_go.elapsed() >= idle, "{:?}", let_go.elapsed());
        let mut next = far.open(port).expect("a stream");
        assert_eq!(round_trip(&mut next, b"next"), b"next");
        assert_eq!(far.reached(), 2);
    }

    /// A machine the hub lets go of ends its streams and opens no more; a
    /// server too old to open ports keeps no connection.
    #[test]
    fn a_machine_let_go_ends_its_streams_and_a_server_too_old_keeps_none() {
        let (port, _) = stub(echo);
        let far = Far::new(POOL_IDLE);
        let mut held = far.open(port).expect("a stream");
        far.pools.close(LET_GO);
        assert_eq!(
            held.reader.read(&mut [0u8; 8]).unwrap_err().to_string(),
            LET_GO
        );
        assert_eq!(
            far.open(port).err(),
            Some(Failure::Unreachable(LET_GO.into()))
        );

        let pools = Pools::new(POOL_IDLE);
        let old = pools.open(port, || {
            Ok((far_server(), json!({"type": "hello", "version": 1})))
        });
        assert_eq!(old.err(), Some(Failure::Unsupported(TOO_OLD.into())));
        assert_eq!(pools.len(), 0);
    }

    /// A stream its server ends for a fault (anything but its port
    /// closing it, or being asked to close) reads what came first, then an
    /// error saying why, never a clean end; one whose port closed it reads
    /// what came, then 0.
    #[test]
    fn a_stream_that_fails_there_reads_as_an_error_not_an_end() {
        use pi_rpc::remote::Stream;
        for (reason, fault) in [
            ("the port is not reading", true),
            ("could not read it: Connection reset by peer", true),
            ("the server stopped", true),
            ("the port closed the connection", false),
            (
                "the port closed the connection before taking all it was sent",
                false,
            ),
        ] {
            let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
            let far = Connection::plain(Stream::Unix(theirs), "far".into()).unwrap();
            let ours = Connection::plain(Stream::Unix(ours), "test".into()).unwrap();
            let opening = std::thread::spawn(move || stream_over(ours, 5173));
            let open = heard(&far, "tcp_open");
            far.send(&wire::tcp_opened(open["id"].as_str().unwrap(), "s1"))
                .unwrap();
            let mut upstream = opening.join().unwrap().expect("a stream");
            far.send(&wire::tcp_data("s1", b"partial")).unwrap();
            far.send(&wire::tcp_closed("s1", reason)).unwrap();
            let mut got = Vec::new();
            let read = upstream.reader.read_to_end(&mut got);
            assert_eq!(got, b"partial", "{reason}");
            if fault {
                assert_eq!(read.unwrap_err().to_string(), reason);
            } else {
                assert_eq!(read.unwrap(), 7, "{reason}");
            }
            assert_eq!(
                upstream.writer.write(b"x").unwrap_err().kind(),
                std::io::ErrorKind::BrokenPipe
            );
        }
    }

    /// A machine let go of while its stream connection is still being
    /// reached closes that connection once reached, and opens nothing on
    /// it.
    #[test]
    fn a_connection_reached_after_its_machine_was_let_go_is_closed() {
        let (port, ended) = stub(echo);
        let pools = Pools::new(POOL_IDLE);
        let end = Mutex::new(None);
        let opened = pools.open(port, || {
            pools.close(LET_GO);
            let (ours, theirs) = far_end();
            *end.lock().unwrap() = Some(theirs);
            Ok((ours, tcp_hello()))
        });
        assert_eq!(opened.err(), Some(Failure::Unreachable(LET_GO.into())));
        let end = end.lock().unwrap().take().unwrap();
        wait_for("the connection reached too late closed", || {
            end.incoming().is_closed()
        });
        assert_eq!(ended.load(Ordering::SeqCst), 0, "a stream was opened");
    }

    /// A connection whose server doesn't answer a `tcp_open` in time
    /// takes no new stream: the next is opened on another connection; the
    /// streams it has go on, and it closes once they end.
    #[test]
    fn a_connection_that_leaves_a_stream_unanswered_takes_no_more_and_closes_once_done() {
        let (port, _) = stub(echo);
        let deaf = std::net::TcpListener::bind(("127.0.0.1", 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let far = Far::deaf_to(deaf, Duration::from_millis(300));
        let mut held = far.open(port).expect("a stream");
        assert_eq!(
            far.open(deaf).err(),
            Some(Failure::Unreachable(
                "that machine did not open the stream".into()
            ))
        );
        let mut next = far.open(port).expect("a stream");
        assert_eq!(far.reached(), 2, "the next stream on the same connection");
        assert_eq!(round_trip(&mut held, b"held"), b"held");
        let first = far.ends.lock().unwrap()[0].clone();
        assert!(!first.incoming().is_closed(), "closed with a stream on it");
        drop(held);
        wait_for("the connection closed once its stream ended", || {
            first.incoming().is_closed()
        });
        assert_eq!(round_trip(&mut next, b"next"), b"next");
        assert_eq!(far.pools.len(), 1);
    }

    /// Reaching a machine's server that fails once is tried again before
    /// any stream waiting for that connection fails: all of them open.
    #[test]
    fn a_failed_reach_is_tried_again_before_its_streams_fail() {
        let (port, _) = stub(echo);
        let pools = Pools::new(POOL_IDLE);
        let tries = Arc::new(AtomicU64::new(0));
        let open = |pools: &Arc<Pools>, tries: &Arc<AtomicU64>| {
            let (pools, tries) = (pools.clone(), tries.clone());
            std::thread::spawn(move || {
                pools.open(port, || {
                    if tries.fetch_add(1, Ordering::SeqCst) == 0 {
                        std::thread::sleep(Duration::from_millis(300));
                        return Err(anyhow!("ssh: connection reset"));
                    }
                    Ok((far_server(), tcp_hello()))
                })
            })
        };
        let first = open(&pools, &tries);
        wait_for("the first reach started", || {
            tries.load(Ordering::SeqCst) == 1
        });
        let others: Vec<_> = (0..2).map(|_| open(&pools, &tries)).collect();
        for opening in std::iter::once(first).chain(others) {
            let mut upstream = opening.join().unwrap().expect("a stream");
            assert_eq!(round_trip(&mut upstream, b"again"), b"again");
        }
        assert_eq!(tries.load(Ordering::SeqCst), 2);
        assert_eq!(pools.len(), 1);
    }
}
