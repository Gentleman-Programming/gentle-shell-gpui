//! An authenticated, full-duplex connection: either end sends a JSON object
//! whenever it wants while the other's arrive on a channel.
//!
//! Two threads per connection, like the Pi child's readers in `lib.rs`. The
//! reader blocks on the socket and decrypts; [`Connection::send`] encrypts on
//! the caller's thread; a writer thread puts the encrypted bytes on the wire.
//! The TLS state is shared under a mutex held only to encrypt or decrypt,
//! never across a socket read or write, so a send never waits for the peer to
//! say something and a slow peer never blocks the reader. Encrypted records
//! are queued while that lock is held, so they leave in the order they were
//! made.
//!
//! Every bound is the [`Limits`] the connection started with:
//!
//! - Liveness: each end sends a keepalive (an empty line) every
//!   `ping_interval`, and closes when it has heard nothing for
//!   `silence_limit` or a write has made no progress for that long. The
//!   writer sends the keepalives: it waits for bytes to write until the next
//!   one is due. The reader watches the silence: its socket reads time out at
//!   the silence deadline.
//! - Back-pressure: at most [`INCOMING_MESSAGES`] received messages wait for
//!   the caller; past that the reader stops reading until the caller takes
//!   one, and TCP holds the peer back. Keepalives keep going out meanwhile,
//!   and the time the reader waits for the caller is not counted as the
//!   peer's silence, so a caller that stops taking messages does not make
//!   either end close a live connection (a peer whose own writes then make
//!   no progress for `silence_limit` still closes, as for any peer that
//!   stops reading). A peer that vanishes meanwhile is noticed when the
//!   kernel gives up on the unacknowledged keepalives, or `silence_limit`
//!   after the caller takes messages again, whichever comes first.
//! - Memory: at most `max_queued` encrypted bytes wait for the peer; past
//!   that the connection closes. A line is at most `line_limit` bytes.
//! - Orderly close: [`Connection::finish`] queues TLS's `close_notify` behind
//!   what is queued; the writer shuts the write side once it is out, and the
//!   reader, discarding what still arrives, closes the rest when the peer
//!   closes in turn, or `silence_limit` after finish at the latest: what
//!   the peer sends after it, keepalives included, no longer counts as
//!   heard. Closing at once instead would discard what is queued, or make
//!   the kernel reset the connection before the peer read it.

use super::Limits;
use anyhow::{Result, anyhow, bail};
use serde_json::Value;
use std::io::{ErrorKind, Read as _, Write as _};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

/// How many received messages wait for the caller at most. Past it the
/// connection stops reading, and TCP holds the peer back.
pub(super) const INCOMING_MESSAGES: usize = 64;

/// An authenticated connection to a host or from a device. Dropping it
/// closes it at once: bytes the kernel already has still go out, messages
/// still queued in the connection do not.
pub struct Connection {
    peer_key: String,
    wire: Arc<Wire>,
}

/// What the connection, its two threads and its host share.
pub(super) struct Wire {
    tls: Mutex<rustls::Connection>,
    socket: TcpStream,
    /// To the writer, which waits on it with a timeout to send keepalives.
    outgoing: mpsc::Sender<Vec<u8>>,
    incoming: async_channel::Receiver<Value>,
    /// Encrypted bytes queued for the writer and not written yet.
    queued: AtomicUsize,
    max_queued: usize,
    closed: AtomicBool,
    /// Set by [`Connection::finish`]: nothing more is sent.
    finishing: AtomicBool,
    /// Woken each time the writer hands bytes to the kernel; see
    /// [`Connection::catch_up`].
    drained: Mutex<Vec<async_channel::Sender<()>>>,
}

impl Wire {
    /// Encrypt `plain` and queue it for the writer.
    fn send(&self, plain: &[u8]) -> Result<()> {
        if self.closed.load(Ordering::SeqCst) {
            bail!("the connection is closed");
        }
        let mut tls = self.tls.lock().unwrap();
        if self.finishing.load(Ordering::SeqCst) {
            bail!("the connection is closing");
        }
        tls.writer().write_all(plain)?;
        self.queue(&mut tls)
    }

    /// Queue `close_notify` behind everything queued, then an empty write
    /// that tells the writer to shut the write side. Incoming messages are
    /// no longer delivered.
    fn finish(&self) {
        let mut tls = self.tls.lock().unwrap();
        if self.closed.load(Ordering::SeqCst) || self.finishing.swap(true, Ordering::SeqCst) {
            return;
        }
        tls.send_close_notify();
        if self.queue(&mut tls).is_ok() {
            let _ = self.outgoing.send(Vec::new());
        }
        drop(tls);
        self.incoming.close();
    }

    /// Queue every encrypted record `tls` has for the writer, closing the
    /// connection instead when the queue would pass its bound.
    fn queue(&self, tls: &mut rustls::Connection) -> Result<()> {
        let mut bytes = Vec::new();
        while tls.wants_write() {
            tls.write_tls(&mut bytes)?;
        }
        if bytes.is_empty() {
            return Ok(());
        }
        let queued = self.queued.fetch_add(bytes.len(), Ordering::SeqCst) + bytes.len();
        if queued > self.max_queued {
            self.close();
            bail!("the peer is not reading; the connection is closed");
        }
        self.outgoing
            .send(bytes)
            .map_err(|_| anyhow!("the connection is closed"))
    }

    /// Close the connection now: the incoming channel and the socket, and
    /// wake the writer with an empty write, which it drops. Messages already
    /// in the incoming channel can still be taken; lines the reader had not
    /// delivered yet are dropped.
    pub(super) fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        let _ = self.outgoing.send(Vec::new());
        self.incoming.close();
        let _ = self.socket.shutdown(Shutdown::Both);
        // Their waits end.
        self.drained.lock().unwrap().clear();
    }

    /// Wake every [`Connection::catch_up`] waiting; forget those gone.
    fn wake(&self) {
        self.drained
            .lock()
            .unwrap()
            .retain(|waiter| waiter.try_send(()).is_ok() || waiter.is_full());
    }
}

impl Connection {
    /// Start the reader and writer threads. `received` is plaintext already
    /// read during authentication and not yet consumed.
    pub(super) fn start(
        mut tls: rustls::Connection,
        socket: TcpStream,
        received: Vec<u8>,
        peer_key: String,
        limits: Limits,
    ) -> Result<Self> {
        socket.set_write_timeout(Some(limits.silence_limit))?;
        // Encrypted bytes go to our own queue right away, so rustls holds at
        // most one message; the queue has the bound.
        tls.set_buffer_limit(None);
        let (outgoing, to_write) = mpsc::channel::<Vec<u8>>();
        let (deliver, incoming) = async_channel::bounded(INCOMING_MESSAGES);
        let wire = Arc::new(Wire {
            tls: Mutex::new(tls),
            socket: socket.try_clone()?,
            outgoing,
            incoming,
            queued: AtomicUsize::new(0),
            max_queued: limits.max_queued,
            closed: AtomicBool::new(false),
            finishing: AtomicBool::new(false),
            drained: Mutex::default(),
        });

        let writer = socket.try_clone()?;
        {
            let wire = wire.clone();
            std::thread::Builder::new()
                .name("remote-write".into())
                .spawn(move || write_bytes(writer, &wire, &to_write, limits.ping_interval))?;
        }
        let reading = {
            let wire = wire.clone();
            std::thread::Builder::new()
                .name("remote-read".into())
                .spawn(move || read_lines(socket, &wire, received, &deliver, limits))
        };
        if let Err(error) = reading {
            // The writer is running: closing wakes it and shuts the socket.
            wire.close();
            return Err(error.into());
        }
        Ok(Self { peer_key, wire })
    }

    /// The peer's public key, in [`super::Identity::public_key`]'s text form.
    pub fn peer_key(&self) -> &str {
        &self.peer_key
    }

    /// Every JSON object the peer sends, in order. The channel closes when the
    /// connection ends.
    pub fn incoming(&self) -> async_channel::Receiver<Value> {
        self.wire.incoming.clone()
    }

    /// Send `message` as one line. Never waits for the peer: when the peer
    /// has left too much unread, the connection closes and this fails.
    pub fn send(&self, message: &Value) -> Result<()> {
        let mut line = serde_json::to_vec(message)?;
        line.push(b'\n');
        self.wire.send(&line)
    }

    /// Close in order: what was sent before goes out, then the connection
    /// closes once the peer closes too, or within the silence limit of this
    /// call whatever the peer does; what is still queued then is dropped.
    /// Later sends fail, and incoming messages are no longer delivered.
    /// Dropping the connection afterwards does not cut this short.
    pub fn finish(&self) {
        self.wire.finish();
    }

    /// Encrypted bytes sent and not yet handed to the kernel: how far the
    /// peer is behind.
    pub fn unsent(&self) -> usize {
        self.wire.queued.load(Ordering::SeqCst)
    }

    /// Wait until at most `bytes` are [`Self::unsent`], or the connection
    /// closes.
    pub async fn catch_up(&self, bytes: usize) {
        let (waiter, woken) = async_channel::bounded(1);
        self.wire.drained.lock().unwrap().push(waiter);
        while self.unsent() > bytes && !self.wire.closed.load(Ordering::SeqCst) {
            if woken.recv().await.is_err() {
                return;
            }
        }
    }

    /// A handle that closes this connection, held by its host.
    pub(super) fn wire(&self) -> Weak<Wire> {
        Arc::downgrade(&self.wire)
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        if !self.wire.finishing.load(Ordering::SeqCst) {
            self.wire.close();
        }
    }
}

/// Put the encrypted bytes `to_write` brings on the wire, and a keepalive
/// every `ping_interval`, until a write fails or makes no progress for the
/// socket's write timeout, or the connection is closed.
fn write_bytes(
    mut writer: TcpStream,
    wire: &Wire,
    to_write: &mpsc::Receiver<Vec<u8>>,
    ping_interval: Duration,
) {
    let mut ping_due = Instant::now() + ping_interval;
    loop {
        let now = Instant::now();
        if now >= ping_due {
            // Queued behind what is already waiting, like any other line.
            // Once finishing, none is due.
            if wire.send(b"\n").is_err() && !wire.finishing.load(Ordering::SeqCst) {
                break;
            }
            ping_due = now + ping_interval;
        }
        let bytes = match to_write.recv_timeout(ping_due.saturating_duration_since(now)) {
            Ok(bytes) => bytes,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        if wire.closed.load(Ordering::SeqCst) {
            break;
        }
        if bytes.is_empty() && wire.finishing.load(Ordering::SeqCst) {
            // Everything before it, `close_notify` last, is out: the reader
            // closes the rest.
            let _ = writer.shutdown(Shutdown::Write);
            return;
        }
        let written = writer.write_all(&bytes);
        wire.queued.fetch_sub(bytes.len(), Ordering::SeqCst);
        wire.wake();
        if written.is_err() {
            break;
        }
    }
    wire.close();
}

/// Decrypt what the socket brings and deliver each line as a JSON object,
/// until the peer closes or goes silent, the socket fails, the peer breaks
/// the protocol, or the connection is closed.
fn read_lines(
    mut socket: TcpStream,
    wire: &Wire,
    mut pending: Vec<u8>,
    deliver: &async_channel::Sender<Value>,
    limits: Limits,
) {
    let mut chunk = vec![0u8; 16 * 1024];
    // How much of `pending` is known to hold no newline.
    let mut scanned = 0;
    let mut heard = Instant::now();
    // Plaintext rustls decrypted during authentication that nobody read.
    let mut open = drain_plaintext(&mut wire.tls.lock().unwrap(), &mut pending);
    loop {
        // Lines already in go out before stopping, and before the next read.
        let delivering = Instant::now();
        let delivered = deliver_lines(&mut pending, &mut scanned, deliver, limits.line_limit);
        let finishing = wire.finishing.load(Ordering::SeqCst);
        if !open || !(delivered || finishing) {
            break;
        }
        if finishing {
            // Nobody takes them any more.
            pending.clear();
            scanned = 0;
        }
        // Waiting for the caller to take messages is not the peer's silence.
        heard += delivering.elapsed();
        if pending.len() > limits.line_limit || wire.closed.load(Ordering::SeqCst) {
            break;
        }
        let wait = (heard + limits.silence_limit).saturating_duration_since(Instant::now());
        if wait.is_zero() || socket.set_read_timeout(Some(wait)).is_err() {
            break;
        }
        let read = match socket.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => read,
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                ) =>
            {
                continue;
            }
            Err(_) => break,
        };
        // Once finishing, nothing the peer says keeps the connection open.
        if !wire.finishing.load(Ordering::SeqCst) {
            heard = Instant::now();
        }
        let mut tls = wire.tls.lock().unwrap();
        let mut data = &chunk[..read];
        while open && !data.is_empty() {
            open = tls.read_tls(&mut data).is_ok()
                && tls.process_new_packets().is_ok()
                && drain_plaintext(&mut tls, &mut pending);
        }
        // Whatever TLS answers on its own (a key update, an alert).
        open &= wire.queue(&mut tls).is_ok();
    }
    wire.close();
}

/// Move what rustls has decrypted into `pending`; `false` once the peer has
/// closed or TLS has failed.
fn drain_plaintext(tls: &mut rustls::Connection, pending: &mut Vec<u8>) -> bool {
    let mut plain = [0u8; 16 * 1024];
    loop {
        match tls.reader().read(&mut plain) {
            Ok(0) => return false,
            Ok(n) => pending.extend_from_slice(&plain[..n]),
            Err(e) if e.kind() == ErrorKind::WouldBlock => return true,
            Err(_) => return false,
        }
    }
}

/// Deliver every complete line in `pending`, skipping keepalives (empty
/// lines). The first `scanned` bytes are known to hold no newline, so each
/// byte is searched once. `false` once a line is longer than `line_limit` or
/// not a JSON object, or the connection is closed.
fn deliver_lines(
    pending: &mut Vec<u8>,
    scanned: &mut usize,
    deliver: &async_channel::Sender<Value>,
    line_limit: usize,
) -> bool {
    while let Some(found) = pending[*scanned..].iter().position(|b| *b == b'\n') {
        let end = *scanned + found;
        *scanned = 0;
        let line: Vec<u8> = pending.drain(..=end).collect();
        if end == 0 {
            continue;
        }
        if end > line_limit {
            return false;
        }
        let message = serde_json::from_slice::<Value>(&line[..end])
            .ok()
            .filter(Value::is_object);
        let Some(message) = message else {
            return false;
        };
        if deliver.send_blocking(message).is_err() {
            return false;
        }
    }
    *scanned = pending.len();
    true
}
