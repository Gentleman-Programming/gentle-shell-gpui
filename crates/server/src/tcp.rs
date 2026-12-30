//! TCP streams to this machine's loopback ports, for its owner: the relay's
//! `tcp_open`, `tcp_data`, `tcp_ack` and `tcp_close`
//! (`pi_rpc::remote::relay`). `host.rs` lets only a client that may run
//! programs here ([`crate::host`]'s `Via::runs_programs`) reach them, and
//! phone access has no way to send them.
//!
//! - Where: `127.0.0.1`, else `::1`, on the port asked for, and nowhere
//!   else; never port 0 (the relay's parser refuses it) nor one of this
//!   machine's own services', as `host.rs` says when each stream opens: those
//!   have an admission of their own, or none (the desktop app's device hub).
//!   That refusal alone carries `ownPort` ([`wire::tcp_own_port`]), as the
//!   one of a port nothing answers on `noAnswer` ([`wire::tcp_no_answer`]).
//! - None of a client's messages ever waits on a stream's port, connecting to
//!   it included (on a thread of its own), so one port never holds the
//!   others of that connection back.
//! - How many: at most [`TCP_STREAMS_LIMIT`] per client connection, those
//!   still connecting included.
//! - How fast, each way: [`TCP_WINDOW`] bytes of a stream sent and not
//!   acknowledged (`tcp_ack`) at most, each direction on its own; what
//!   one side took is acknowledged once it is [`TCP_ACK_STEP`] or more.
//! - From the port: a reader thread per stream reads at most [`TCP_CHUNK`]
//!   at a time, and only what the stream's window has room for, and sends
//!   it as `tcp_data` (the client's connection [`BACKLOG`] unsent at
//!   most, as the server's forwarders wait); a client that reads slowly
//!   holds that port back, not the server's memory nor its other streams.
//!   Acknowledging more than was sent ends the stream ([`wire::TCP_OVERACK`]).
//! - To the port: a writer thread per stream takes the client's pieces in
//!   order, acknowledging them as the port takes them; the client sends
//!   no more than the window, so the queue never holds more and the
//!   client's next message never waits for it. More than the window ends
//!   the stream ([`wire::TCP_OVERRUN`]). A piece the port hasn't taken
//!   whole within [`WRITE_DEADLINE`] ends its stream ("the port is not
//!   reading"). A port that stopped taking data (a write to it fails) gets
//!   nothing more, what the client still sends dropped (and acknowledged),
//!   and what came of its answer still goes, as for an answer before the
//!   whole request was read (a 413); its reset drops only what hadn't
//!   reached this side yet, as on a direct connection. Its stream
//!   then ends once the port closes, saying it closed before taking all it
//!   was sent ([`wire::TCP_PORT_CLOSED_EARLY`]), or, if the port neither
//!   closes nor sends anything for [`LINGER`], saying why the write failed.
//! - Closing (`tcp_close`): what the client sent before still goes to the
//!   port, for [`LINGER`] in all at most, closed again or not, and as long as
//!   the piece being written then still has; then the stream ends.
//! - Ending: `tcp_closed` goes once per stream, after its last `tcp_data`
//!   or `tcp_ack`, saying why: a clean end ([`wire::tcp_closed_cleanly`]:
//!   `tcp_close`, the port closed it, before taking all it was sent too)
//!   or a failure (the port is not reading, a read or write failed, the
//!   client broke the window, the server stopped). Every stream of a
//!   client closes when its connection does, unsaid.

use std::io::{ErrorKind, Read as _, Write as _};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::{Duration, Instant};

use pi_rpc::remote::Connection;
use pi_rpc::remote::relay::{
    self as wire, DeviceMessage, TCP_ACK_STEP, TCP_CHUNK, TCP_STREAMS_LIMIT, TCP_WINDOW,
};
use serde_json::Value;

use crate::gateway::{self, Reason};

/// How long a port may take to take a whole piece written to it before
/// its stream ends.
const WRITE_DEADLINE: Duration = Duration::from_secs(30);

/// How long a port that stopped taking data (a write to it failed) may
/// keep its connection open without sending anything before its stream
/// ends: its answer still comes meanwhile.
const LINGER: Duration = WRITE_DEADLINE;

/// Bytes a connection may have unsent (its peer behind on all its
/// streams) before a stream's sender waits for it.
const BACKLOG: usize = 1024 * 1024;

/// How often a reader waiting on its client looks again.
const WAIT_STEP: Duration = Duration::from_millis(20);

/// How often a writer whose port stopped taking data looks whether that
/// port has lingered too long ([`LINGER`]).
const LINGER_STEP: Duration = Duration::from_millis(250);

const NO_STREAM: &str = "there is no such stream";
const UNAVAILABLE: &str = "this server is stopping";

/// Why a stream ended, as `tcp_closed` says (and [`wire::TCP_CLOSED`],
/// [`wire::TCP_PORT_CLOSED`], [`wire::TCP_PORT_CLOSED_EARLY`]).
const NOT_READING: &str = "the port is not reading";
const STOPPED: &str = "the server stopped";

/// Every client's streams; `None` once the server stops.
type Registry = Arc<Mutex<Option<Listed>>>;

/// The streams of every client.
#[derive(Default)]
struct Listed {
    open: Vec<Arc<Open>>,
    /// The client of each stream still connecting to its port.
    opening: Vec<u64>,
}

impl Listed {
    /// How many streams client `client` has, those still connecting
    /// included.
    fn count(&self, client: u64) -> usize {
        let opening = self.opening.iter().filter(|other| **other == client);
        let open = self.open.iter().filter(|open| open.client == client);
        opening.count() + open.count()
    }

    /// One stream of client `client` no longer connects.
    fn settled(&mut self, client: u64) {
        if let Some(at) = self.opening.iter().position(|other| *other == client) {
            self.opening.swap_remove(at);
        }
    }
}

/// The streams this server has open, for every client.
#[derive(Clone)]
pub struct Streams {
    open: Registry,
    /// Connects to a port of this machine ([`gateway::connect`]).
    dial: fn(u16) -> Option<TcpStream>,
    /// How long a port that stopped taking data may stay open without
    /// sending any ([`LINGER`]).
    linger: Duration,
}

impl Default for Streams {
    fn default() -> Self {
        Self::new()
    }
}

/// One stream open.
struct Open {
    /// The client connection it belongs to.
    client: u64,
    id: String,
    socket: TcpStream,
    connection: Arc<Connection>,
    /// To its writer thread; taken when it ends.
    input: Mutex<Option<mpsc::Sender<Vec<u8>>>>,
    /// When the client first closed it, what it sent before still going.
    closing: Mutex<Option<Instant>>,
    /// Held to send one of its messages, so none follows its `tcp_closed`.
    sending: Mutex<()>,
    ended: AtomicBool,
    /// Whether the port stopped taking data (a write to it failed).
    refused: AtomicBool,
    /// Since when its reader waits for the port to send something, while
    /// it does.
    waiting: Mutex<Option<Instant>>,
    /// Its window, both ways.
    flow: Mutex<Flow>,
    /// Told when the client acknowledged some of what it was sent, or it
    /// ended.
    room: Condvar,
}

/// Where a stream's window stands, each way.
#[derive(Default)]
struct Flow {
    /// Bytes sent the client it hasn't acknowledged.
    sent: usize,
    /// Bytes the client sent this server hasn't acknowledged: waiting for
    /// the port, or among `taken`.
    received: usize,
    /// Of those, bytes the port took (or dropped once it closed its side).
    taken: usize,
}

impl Open {
    /// End it, once: no more `tcp_data`, `tcp_closed` with `reason` when
    /// given, and its socket shut both ways (its threads end).
    fn end(&self, reason: Option<&str>) {
        let _turn = self.sending.lock().unwrap();
        if self.ended.swap(true, Ordering::SeqCst) {
            return;
        }
        self.input.lock().unwrap().take();
        let _ = self.socket.shutdown(Shutdown::Both);
        if let Some(reason) = reason {
            let _ = self.connection.send(&wire::tcp_closed(&self.id, reason));
        }
        self.room.notify_all();
    }

    /// Wait until the client's window has room: how many bytes it may be
    /// sent now; none once it ended or its client is gone.
    fn room(&self) -> Option<usize> {
        let mut flow = self.flow.lock().unwrap();
        loop {
            if self.ended.load(Ordering::SeqCst) || self.connection.incoming().is_closed() {
                return None;
            }
            if flow.sent < TCP_WINDOW && self.connection.unsent() <= BACKLOG {
                return Some(TCP_WINDOW - flow.sent);
            }
            flow = self.room.wait_timeout(flow, WAIT_STEP).unwrap().0;
        }
    }

    /// The client took `bytes` more of what it was sent: whether it was
    /// sent that much.
    fn acked(&self, bytes: usize) -> bool {
        let mut flow = self.flow.lock().unwrap();
        if bytes > flow.sent {
            return false;
        }
        flow.sent -= bytes;
        self.room.notify_all();
        true
    }

    /// The client sent `bytes` more: whether its window had room for them.
    fn received(&self, bytes: usize) -> bool {
        let mut flow = self.flow.lock().unwrap();
        if flow.received + bytes > TCP_WINDOW {
            return false;
        }
        flow.received += bytes;
        true
    }

    /// The port took `bytes` more of what the client sent: acknowledge
    /// them once [`TCP_ACK_STEP`] or more wait.
    fn took(&self, bytes: usize) {
        let ack = {
            let mut flow = self.flow.lock().unwrap();
            flow.taken += bytes;
            if flow.taken < TCP_ACK_STEP {
                return;
            }
            let ack = std::mem::take(&mut flow.taken);
            flow.received -= ack;
            ack
        };
        let _turn = self.sending.lock().unwrap();
        if !self.ended.load(Ordering::SeqCst) {
            let _ = self.connection.send(&wire::tcp_ack(&self.id, ack));
        }
    }

    /// Why it ends now that its port closed it, or reading it failed with
    /// `error`: after the port stopped taking data, both are that port
    /// closing (a reset over what it never read included), a clean end.
    fn closed_by_port(&self, error: Option<&std::io::Error>) -> String {
        match error {
            _ if self.refused.load(Ordering::SeqCst) => wire::TCP_PORT_CLOSED_EARLY.into(),
            None => wire::TCP_PORT_CLOSED.into(),
            Some(error) => format!("could not read it: {error}"),
        }
    }

    /// Whether its reader has waited for the port to send something for
    /// `linger`, counted from `since` at the earliest.
    fn port_silent(&self, since: Instant, linger: Duration) -> bool {
        self.waiting
            .lock()
            .unwrap()
            .is_some_and(|waiting| waiting.max(since).elapsed() >= linger)
    }
}

impl Streams {
    pub fn new() -> Self {
        Self::lingering(LINGER)
    }

    /// [`Self::new`], a port that stopped taking data let stay open
    /// without sending any for `linger`.
    fn lingering(linger: Duration) -> Self {
        Self {
            open: Arc::new(Mutex::new(Some(Listed::default()))),
            dial: gateway::connect,
            linger,
        }
    }

    /// Act on client `client`'s stream message (`tcp_open`, `tcp_data`,
    /// `tcp_ack`, `tcp_close`), opening no port `own` says is one of this
    /// machine's own, asked as the stream opens; it never waits on that, nor
    /// on a stream's port. What it says back goes on `connection` itself, in
    /// order with the stream's data.
    pub fn act(
        &self,
        client: u64,
        connection: &Arc<Connection>,
        own: impl FnOnce(u16) -> Option<(Reason, String)> + Send + 'static,
        message: DeviceMessage,
    ) -> Result<Option<Value>, String> {
        match message {
            DeviceMessage::TcpOpen { id, port } => {
                {
                    let mut registry = self.open.lock().unwrap();
                    let listed = registry.as_mut().ok_or(UNAVAILABLE)?;
                    if listed.count(client) >= TCP_STREAMS_LIMIT {
                        return Err(format!(
                            "at most {TCP_STREAMS_LIMIT} streams may be open on one connection"
                        ));
                    }
                    listed.opening.push(client);
                }
                // Apart: a port whose queue is full takes seconds to answer on
                // Linux, one nothing listens on does on Windows, and the
                // client's other streams go on meanwhile.
                let (streams, connection) = (self.clone(), connection.clone());
                let spawned = std::thread::Builder::new()
                    .name("tcp-open".into())
                    .spawn(move || streams.connect(client, &connection, &id, port, own));
                spawned.map(|_| None).map_err(|error| {
                    self.settled(client);
                    format!("could not open the stream: {error}")
                })
            }
            DeviceMessage::TcpData { stream, data } => {
                let open = self.find(client, &stream).ok_or(NO_STREAM)?;
                let input = open.input.lock().unwrap().clone().ok_or(NO_STREAM)?;
                if !open.received(data.len()) {
                    end(&self.open, &open, Some(wire::TCP_OVERRUN));
                    return Ok(None);
                }
                // Within the window: never waits.
                input.send(data).map_err(|_| NO_STREAM)?;
                Ok(None)
            }
            DeviceMessage::TcpAck { stream, bytes } => {
                let open = self.find(client, &stream).ok_or(NO_STREAM)?;
                if !open.acked(bytes) {
                    end(&self.open, &open, Some(wire::TCP_OVERACK));
                }
                Ok(None)
            }
            DeviceMessage::TcpClose { stream } => {
                let open = self.find(client, &stream).ok_or(NO_STREAM)?;
                // Its writer ends it, once the port took what is queued.
                open.closing
                    .lock()
                    .unwrap()
                    .get_or_insert_with(Instant::now);
                open.input.lock().unwrap().take().ok_or(NO_STREAM)?;
                Ok(None)
            }
            _ => unreachable!("only stream messages reach the streams"),
        }
    }

    /// Connect client `client`'s stream for `tcp_open` `request` to `port`,
    /// unless `own` says it is one of this machine's own, and serve it
    /// ([`Self::start`]), or answer why not.
    fn connect(
        &self,
        client: u64,
        connection: &Arc<Connection>,
        request: &str,
        port: u16,
        own: impl FnOnce(u16) -> Option<(Reason, String)>,
    ) {
        let refusal = match own(port) {
            Some((reason, why)) => wire::tcp_own_port(request, port, reason.code(), &why),
            None => {
                let started =
                    (self.dial)(port).map(|socket| self.start(client, connection, request, socket));
                match started {
                    Some(Ok(())) => return,
                    Some(Err(error)) => {
                        let why = format!("could not open the stream: {error}");
                        wire::error(&wire::tcp_open(request, port), &why)
                    }
                    None => wire::tcp_no_answer(request, &gateway::no_answer(port)),
                }
            }
        };
        self.settled(client);
        let _ = connection.send(&refusal);
    }

    /// One stream of client `client` no longer connects.
    fn settled(&self, client: u64) {
        if let Some(listed) = self.open.lock().unwrap().as_mut() {
            listed.settled(client);
        }
    }

    /// Client `client`'s stream `id`, while open.
    fn find(&self, client: u64, id: &str) -> Option<Arc<Open>> {
        self.open
            .lock()
            .unwrap()
            .as_ref()?
            .open
            .iter()
            .find(|open| open.client == client && open.id == id)
            .cloned()
    }

    /// Serve `socket` as client `client`'s stream for `tcp_open` `request`:
    /// `tcp_opened`, then its data both ways. Failing, nothing of it is left.
    fn start(
        &self,
        client: u64,
        connection: &Arc<Connection>,
        request: &str,
        socket: TcpStream,
    ) -> std::io::Result<()> {
        let _ = socket.set_nodelay(true);
        // Unbounded, but never more than the window: the client's
        // `tcp_data` beyond it ends the stream.
        let (input, queued) = mpsc::channel::<Vec<u8>>();
        let open = Arc::new(Open {
            client,
            id: crate::saved::new_id(),
            socket: socket.try_clone()?,
            connection: connection.clone(),
            input: Mutex::new(Some(input)),
            closing: Mutex::new(None),
            sending: Mutex::new(()),
            ended: AtomicBool::new(false),
            refused: AtomicBool::new(false),
            waiting: Mutex::new(None),
            flow: Mutex::new(Flow::default()),
            room: Condvar::new(),
        });
        let writing = socket.try_clone()?;
        {
            let mut registry = self.open.lock().unwrap();
            let listed = registry
                .as_mut()
                .ok_or_else(|| std::io::Error::other(UNAVAILABLE))?;
            listed.settled(client);
            listed.open.push(open.clone());
        }
        // Before any of its data: the reader starts after.
        if connection
            .send(&wire::tcp_opened(request, &open.id))
            .is_err()
        {
            end(&self.open, &open, None);
            return Ok(());
        }
        let (registry, writer, linger) = (self.open.clone(), open.clone(), self.linger);
        let spawned = std::thread::Builder::new()
            .name("tcp-write".into())
            .spawn(move || write(&registry, &writer, writing, &queued, linger));
        if let Err(error) = spawned {
            end(
                &self.open,
                &open,
                Some(&format!("could not write to it: {error}")),
            );
            return Ok(());
        }
        let (registry, reader) = (self.open.clone(), open.clone());
        let spawned = std::thread::Builder::new()
            .name("tcp-read".into())
            .spawn(move || read(&registry, &reader, socket));
        if let Err(error) = spawned {
            end(
                &self.open,
                &open,
                Some(&format!("could not read it: {error}")),
            );
        }
        Ok(())
    }

    /// Close every stream of client `client`, whose connection closed.
    pub fn detach(&self, client: u64) {
        let gone: Vec<Arc<Open>> = match self.open.lock().unwrap().as_mut() {
            Some(listed) => {
                let (gone, kept) = std::mem::take(&mut listed.open)
                    .into_iter()
                    .partition(|open| open.client == client);
                listed.open = kept;
                gone
            }
            None => Vec::new(),
        };
        for open in gone {
            open.end(None);
        }
    }

    /// Close every stream, saying the server stopped; none opens after.
    pub fn stop(&self) {
        let all = self.open.lock().unwrap().take();
        for open in all.into_iter().flat_map(|listed| listed.open) {
            open.end(Some(STOPPED));
        }
    }
}

/// Take `open` out of `registry` and end it with `reason`.
fn end(registry: &Registry, open: &Arc<Open>, reason: Option<&str>) {
    if let Some(listed) = registry.lock().unwrap().as_mut() {
        listed.open.retain(|other| !Arc::ptr_eq(other, open));
    }
    open.end(reason);
}

/// Pass what the port sends to the client, a piece at a time, each only
/// as large as the client's window has room for, until the port closes or
/// the stream ends.
fn read(registry: &Registry, open: &Arc<Open>, mut socket: TcpStream) {
    let mut piece = vec![0u8; TCP_CHUNK];
    loop {
        let Some(room) = open.room() else {
            // Ended, or the client is gone: its connection closing
            // detaches it.
            end(registry, open, None);
            return;
        };
        *open.waiting.lock().unwrap() = Some(Instant::now());
        let read = socket.read(&mut piece[..room.min(TCP_CHUNK)]);
        *open.waiting.lock().unwrap() = None;
        let size = match read {
            Ok(0) => {
                end(registry, open, Some(&open.closed_by_port(None)));
                return;
            }
            Ok(size) => size,
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) => {
                end(registry, open, Some(&open.closed_by_port(Some(&error))));
                return;
            }
        };
        let connection = &open.connection;
        open.flow.lock().unwrap().sent += size;
        let sent = {
            let _turn = open.sending.lock().unwrap();
            if open.ended.load(Ordering::SeqCst) {
                return;
            }
            connection.send(&wire::tcp_data(&open.id, &piece[..size]))
        };
        if sent.is_err() {
            // The client is gone: its connection closing detaches it.
            end(registry, open, None);
            return;
        }
    }
}

/// Write what the client sends to the port, in order, acknowledging it as
/// the port takes it, until the stream ends or the port doesn't take a
/// whole piece within [`WRITE_DEADLINE`]. Once the client closes the stream
/// and the port took all it sent before, it ends it. A port that stopped taking data
/// (a write fails) gets nothing more: what the client still sends is
/// dropped (and acknowledged, so it never waits on it), and what the port
/// sent before closing still goes, its reader ending the stream once the
/// port closes ([`wire::TCP_PORT_CLOSED_EARLY`]); one that neither closes
/// nor sends anything for `linger` from then ends it, saying why the write
/// failed.
fn write(
    registry: &Registry,
    open: &Arc<Open>,
    mut socket: TcpStream,
    queued: &mpsc::Receiver<Vec<u8>>,
    linger: Duration,
) {
    // Since when, and why, the port takes no more.
    let mut refused: Option<(Instant, String)> = None;
    loop {
        let piece = match &refused {
            None => match queued.recv() {
                Ok(piece) => piece,
                Err(_) => return end(registry, open, Some(wire::TCP_CLOSED)),
            },
            Some((since, why)) => {
                if open.port_silent(*since, linger) {
                    end(registry, open, Some(why));
                    return;
                }
                match queued.recv_timeout(linger.min(LINGER_STEP)) {
                    Ok(piece) => piece,
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        return end(registry, open, Some(wire::TCP_CLOSED));
                    }
                }
            }
        };
        let closing = *open.closing.lock().unwrap();
        let deadline = closing.map_or(WRITE_DEADLINE, |since| {
            linger.saturating_sub(since.elapsed())
        });
        if refused.is_none()
            && let Err(error) = write_within(&mut socket, &piece, deadline)
        {
            if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) {
                end(registry, open, Some(NOT_READING));
                return;
            }
            let _ = socket.shutdown(Shutdown::Write);
            open.refused.store(true, Ordering::SeqCst);
            refused = Some((Instant::now(), format!("could not write to it: {error}")));
        }
        open.took(piece.len());
    }
}

/// Write all of `piece` to `socket` within `deadline` overall, however
/// many writes it takes.
fn write_within(
    socket: &mut TcpStream,
    mut piece: &[u8],
    deadline: Duration,
) -> std::io::Result<()> {
    let until = Instant::now() + deadline;
    while !piece.is_empty() {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(ErrorKind::TimedOut.into());
        }
        socket.set_write_timeout(Some(left))?;
        match socket.write(piece) {
            Ok(0) => return Err(ErrorKind::WriteZero.into()),
            Ok(written) => piece = &piece[written..],
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use pi_rpc::remote::Stream;
    use std::net::Ipv4Addr;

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

    /// A port that stops taking data (a write to it fails) but neither
    /// closes its connection nor sends anything more ends its stream once
    /// it has lingered that long, saying why; not before.
    #[test]
    fn a_port_that_stops_taking_data_and_never_closes_ends_its_stream() {
        let linger = Duration::from_millis(400);
        let streams = Streams::lingering(linger);
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let server = Arc::new(Connection::plain(Stream::Unix(theirs), "server".into()).unwrap());
        let client = Connection::plain(Stream::Unix(ours), "client".into()).unwrap();
        // A port that keeps its connection open and says nothing.
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let (done, held) = mpsc::channel::<()>();
        let holding = std::thread::spawn(move || {
            let (_socket, _) = listener.accept().unwrap();
            let _ = held.recv_timeout(Duration::from_secs(30));
        });
        let open = DeviceMessage::TcpOpen {
            id: "o".into(),
            port,
        };
        assert_eq!(streams.act(1, &server, |_| None, open), Ok(None));
        let stream = heard(&client, "tcp_opened")["stream"]
            .as_str()
            .unwrap()
            .to_string();
        // Writes to the port fail from now on; it still could send.
        let found = streams.find(1, &stream).unwrap();
        found.socket.shutdown(Shutdown::Write).unwrap();
        let data = DeviceMessage::TcpData {
            stream: stream.clone(),
            data: b"refused".to_vec(),
        };
        let sent = Instant::now();
        assert_eq!(streams.act(1, &server, |_| None, data), Ok(None));
        let closed = heard(&client, "tcp_closed");
        assert!(sent.elapsed() >= linger, "after {:?}", sent.elapsed());
        assert_eq!(closed["stream"], stream.as_str(), "{closed}");
        let reason = closed["reason"].as_str().unwrap();
        assert!(reason.starts_with("could not write to it: "), "{reason}");
        assert!(streams.find(1, &stream).is_none());
        drop(done);
        holding.join().unwrap();
    }

    /// Give `socket` a fixed 16 KiB for `buffer`.
    fn small(socket: &impl std::os::fd::AsRawFd, buffer: libc::c_int) {
        let size: libc::c_int = 16 * 1024;
        // SAFETY: `size` outlives the call, and its length is the one given.
        let set = unsafe {
            libc::setsockopt(
                socket.as_raw_fd(),
                libc::SOL_SOCKET,
                buffer,
                (&raw const size).cast(),
                size_of_val(&size) as libc::socklen_t,
            )
        };
        assert_eq!(set, 0);
    }

    /// A closed stream gives its place back though its port takes what was
    /// queued a drop at a time: after `linger` in all, not a deadline a piece.
    #[test]
    fn a_closed_stream_never_waits_long_for_a_port_that_barely_reads() {
        let streams = Streams::lingering(Duration::from_millis(400));
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let server = Arc::new(Connection::plain(Stream::Unix(theirs), "server".into()).unwrap());
        let client = Connection::plain(Stream::Unix(ours), "client".into()).unwrap();
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        // Small and fixed, or the system could keep the whole window itself.
        small(&listener, libc::SO_RCVBUF);
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut drop = [0u8; 4096];
            while matches!(socket.read(&mut drop), Ok(1..)) {
                std::thread::sleep(Duration::from_millis(100));
            }
        });
        let open = DeviceMessage::TcpOpen {
            id: "o".into(),
            port,
        };
        assert_eq!(streams.act(1, &server, |_| None, open), Ok(None));
        let stream = heard(&client, "tcp_opened")["stream"]
            .as_str()
            .unwrap()
            .to_string();
        small(&streams.find(1, &stream).unwrap().socket, libc::SO_SNDBUF);
        for _ in 0..TCP_WINDOW / TCP_CHUNK {
            let data = DeviceMessage::TcpData {
                stream: stream.clone(),
                data: vec![7; TCP_CHUNK],
            };
            assert_eq!(streams.act(1, &server, |_| None, data), Ok(None));
        }
        let closing = Instant::now();
        let data = DeviceMessage::TcpClose {
            stream: stream.clone(),
        };
        assert_eq!(streams.act(1, &server, |_| None, data), Ok(None));
        // Closed again, its port isn't given that long anew.
        let open = streams.find(1, &stream).unwrap();
        let since = *open.closing.lock().unwrap();
        std::thread::sleep(Duration::from_millis(20));
        let again = DeviceMessage::TcpClose {
            stream: stream.clone(),
        };
        let again = streams.act(1, &server, |_| None, again);
        assert_eq!(again, Err(NO_STREAM.into()));
        assert_eq!(*open.closing.lock().unwrap(), since);
        assert_eq!(heard(&client, "tcp_closed")["reason"], NOT_READING);
        let took = closing.elapsed();
        assert!(took < Duration::from_secs(5), "after {took:?}");
        assert!(streams.find(1, &stream).is_none());
    }

    /// A port slow to take its connection holds back only its own
    /// `tcp_open`: the client's other streams go on meanwhile, those still
    /// connecting count against its cap, and once one is given up its place
    /// is free.
    #[test]
    fn a_port_slow_to_connect_holds_back_only_its_own_stream() {
        const SLOW: Duration = Duration::from_millis(1500);
        /// Port 9 takes [`SLOW`] to be found with nobody there.
        fn dial(port: u16) -> Option<TcpStream> {
            if port == 9 {
                std::thread::sleep(SLOW);
                return None;
            }
            gateway::connect(port)
        }
        let mut streams = Streams::new();
        streams.dial = dial;
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let server = Arc::new(Connection::plain(Stream::Unix(theirs), "server".into()).unwrap());
        let client = Connection::plain(Stream::Unix(ours), "client".into()).unwrap();
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let open = |id: &str, port| {
            let id = id.to_string();
            streams.act(1, &server, |_| None, DeviceMessage::TcpOpen { id, port })
        };
        let asked = Instant::now();
        for n in 0..TCP_STREAMS_LIMIT - 1 {
            assert_eq!(open(&format!("slow{n}"), 9), Ok(None));
        }
        assert_eq!(open("quick", port), Ok(None));
        assert_eq!(heard(&client, "tcp_opened")["id"], "quick");
        assert_eq!(
            open("over", port),
            Err("at most 32 streams may be open on one connection".into())
        );
        assert!(asked.elapsed() < SLOW, "held back {:?}", asked.elapsed());
        for _ in 0..TCP_STREAMS_LIMIT - 1 {
            let refused = heard(&client, "error");
            assert!(refused["id"].as_str().unwrap().starts_with("slow"));
            assert_eq!(
                refused["message"],
                "nothing answers on port 9 of this machine"
            );
        }
        for n in 0..TCP_STREAMS_LIMIT - 1 {
            assert_eq!(open(&format!("again{n}"), port), Ok(None));
            heard(&client, "tcp_opened");
        }
        streams.stop();
    }
}
