//! The host side: its identity, its paired devices, the pairing code, and the
//! listener that admits devices.

use super::connection::Wire;
use super::devices::{self, Device};
use super::identity::{Identity, parse_key};
use super::pairing::{PairingLink, PendingCode, valid_host};
use super::tls::Handshake;
use super::{Connection, LIMITS, Limits, PROTOCOL_VERSION};
use anyhow::{Context as _, Result, anyhow, bail};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::ErrorKind;
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const NOT_PAIRED: &str = "this device is not paired with this host";
const BAD_CODE: &str = "the pairing code is wrong, expired or already used";

/// How many connections may be authenticating at once; one more is closed
/// as soon as it is accepted. Authenticated connections do not count.
pub(super) const MAX_AUTHENTICATING: usize = 32;

/// How many of those may come from one source address, so that one address
/// alone can't hold them all. A device needs one.
pub(super) const MAX_AUTHENTICATING_PER_ADDRESS: usize = 4;

/// The authentication slots in use, in total and per source address.
#[derive(Default)]
pub(super) struct Slots {
    total: usize,
    per_address: HashMap<IpAddr, usize>,
}

impl Slots {
    /// Take a slot for a connection from `address`; `false` when none is free.
    pub(super) fn take(&mut self, address: IpAddr) -> bool {
        let held = self.per_address.get(&address).copied().unwrap_or(0);
        if self.total >= MAX_AUTHENTICATING || held >= MAX_AUTHENTICATING_PER_ADDRESS {
            return false;
        }
        self.total += 1;
        self.per_address.insert(address, held + 1);
        true
    }

    /// Give back the slot a connection from `address` took.
    pub(super) fn release(&mut self, address: IpAddr) {
        self.total -= 1;
        if let Some(held) = self.per_address.get_mut(&address) {
            *held -= 1;
            if *held == 0 {
                self.per_address.remove(&address);
            }
        }
    }
}

/// The slots, also after a panic while they were locked: the count itself
/// is always consistent.
fn lock_slots(slots: &Mutex<Slots>) -> MutexGuard<'_, Slots> {
    slots.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A slot one connection holds while it authenticates. Dropping it gives it
/// back on every exit, a panic included.
struct Slot {
    slots: Arc<Mutex<Slots>>,
    address: IpAddr,
}

impl Drop for Slot {
    fn drop(&mut self) {
        lock_slots(&self.slots).release(self.address);
    }
}

/// How long the listener sleeps when there is nothing to accept, or when
/// `accept` failed (out of file descriptors, say), before trying again. It
/// is also the longest dropping the [`Listener`] waits for its thread.
const ACCEPT_PAUSE: Duration = Duration::from_millis(50);

/// A machine other devices reach: its identity and its device list, both in
/// the directory the caller passes, and the current pairing code.
pub struct Host {
    dir: PathBuf,
    identity: Identity,
    config: Arc<rustls::ServerConfig>,
    limits: Limits,
    /// Serializes changes to the device list.
    devices: Mutex<()>,
    /// The code minted last, until it is used.
    code: Mutex<Option<PendingCode>>,
    /// The connections admitted, by device key, so revoking a device closes
    /// them. Entries of closed connections go when the next one is added.
    live: Mutex<Vec<(String, Weak<Wire>)>>,
}

impl Host {
    /// Open the host whose identity (`identity.key`) and device list
    /// (`devices.json`) live in `dir`, creating the identity on first use.
    pub fn open(dir: &Path) -> Result<Arc<Self>> {
        Self::open_with(dir, LIMITS)
    }

    /// [`Self::open`] with other bounds, for tests.
    pub(super) fn open_with(dir: &Path, limits: Limits) -> Result<Arc<Self>> {
        let identity = Identity::load_or_create(dir)?;
        let config = super::tls::server_config(identity.certified_key()?)?;
        Ok(Arc::new(Self {
            dir: dir.to_owned(),
            identity,
            config,
            limits,
            devices: Mutex::default(),
            code: Mutex::default(),
            live: Mutex::default(),
        }))
    }

    pub fn identity(&self) -> &Identity {
        &self.identity
    }

    /// The paired devices, oldest first.
    pub fn devices(&self) -> Result<Vec<Device>> {
        let _guard = self.devices.lock().unwrap();
        devices::list(&self.dir)
    }

    /// Add the device with public key `key` (in
    /// [`Identity::public_key`]'s form). A key already listed stays as it is.
    pub fn add_device(&self, name: &str, key: &str, added: SystemTime) -> Result<()> {
        let name = name.trim();
        if name.is_empty() {
            bail!("a device needs a name");
        }
        if parse_key(key).is_none() {
            bail!("{key:?} is not a device key");
        }
        let added = added
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let _guard = self.devices.lock().unwrap();
        devices::add(
            &self.dir,
            Device {
                name: name.into(),
                key: key.into(),
                added,
            },
        )
    }

    /// Remove the device with public key `key`, and only it; `false` when no
    /// device has it. Its live connections close, and its next one is refused.
    pub fn revoke(&self, key: &str) -> Result<bool> {
        let removed = {
            let _guard = self.devices.lock().unwrap();
            devices::remove(&self.dir, key)?
        };
        for (owner, wire) in self.live.lock().unwrap().iter() {
            if owner == key
                && let Some(wire) = wire.upgrade()
            {
                wire.close();
            }
        }
        Ok(removed)
    }

    /// Track `connection` so revoking its device closes it; `false` when its
    /// device was revoked since it was admitted, which [`Self::revoke`] may
    /// have missed.
    fn track(&self, connection: &Connection) -> bool {
        {
            let mut live = self.live.lock().unwrap();
            live.retain(|(_, wire)| wire.strong_count() > 0);
            live.push((connection.peer_key().to_owned(), connection.wire()));
        }
        self.devices().is_ok_and(|listed| {
            listed
                .iter()
                .any(|entry| entry.key == connection.peer_key())
        })
    }

    /// Mint a one-time pairing code, issued at `issued` and valid for
    /// [`super::CODE_LIFETIME`], and return the link that carries it to a
    /// device dialing `address`:`port`. Replaces a code not used yet.
    pub fn pairing_link(
        &self,
        address: &str,
        port: u16,
        issued: SystemTime,
    ) -> Result<PairingLink> {
        if !valid_host(address) {
            bail!("{address:?} is not an address or host name");
        }
        if port == 0 {
            bail!("a pairing link needs a port");
        }
        let pending = PendingCode::mint(issued)?;
        let link = PairingLink {
            host: address.into(),
            port,
            code: pending.code().into(),
            fingerprint: self.identity.fingerprint(),
        };
        *self.code.lock().unwrap() = Some(pending);
        Ok(link)
    }

    /// Listen on `address` (any address and port the caller chooses; port 0
    /// picks one). Each device that authenticates arrives on
    /// [`Listener::connections`]; a refused one never does.
    pub fn listen(self: &Arc<Self>, address: SocketAddr) -> Result<Listener> {
        let listener =
            TcpListener::bind(address).with_context(|| format!("could not listen on {address}"))?;
        let local_addr = listener.local_addr()?;
        close_on_fork(&listener);
        // Polled, so the thread notices a stop without a connection to wake
        // it, and dropping the listener can wait for the port to close.
        listener.set_nonblocking(true)?;
        let stopped = Arc::new(AtomicBool::new(false));
        let (admitted, connections) = async_channel::unbounded();
        let slots = Arc::new(Mutex::new(Slots::default()));
        let host = self.clone();
        let stop = stopped.clone();
        let held = slots.clone();
        let accepting = std::thread::Builder::new()
            .name("remote-listen".into())
            .spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    let (socket, peer) = match listener.accept() {
                        Ok(accepted) => accepted,
                        Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                        Err(_) => {
                            std::thread::sleep(ACCEPT_PAUSE);
                            continue;
                        }
                    };
                    host.accept(socket, peer, &held, &admitted);
                }
            })?;
        Ok(Listener {
            local_addr,
            connections,
            stopped,
            accepting: Some(accepting),
            #[cfg(test)]
            slots,
        })
    }

    /// Authenticate `socket` from `peer` on a thread of its own when a slot
    /// is free, and deliver it to `admitted`; close it at once otherwise.
    fn accept(
        self: &Arc<Self>,
        socket: TcpStream,
        peer: SocketAddr,
        slots: &Arc<Mutex<Slots>>,
        admitted: &async_channel::Sender<Connection>,
    ) {
        let start = Instant::now();
        let address = peer.ip().to_canonical();
        // Accepted sockets may inherit the listener's non-blocking mode.
        if socket.set_nonblocking(false).is_err() || !lock_slots(slots).take(address) {
            return;
        }
        let slot = Slot {
            slots: slots.clone(),
            address,
        };
        let host = self.clone();
        let admitted = admitted.clone();
        // A thread that can't start drops the closure, and the slot with it.
        let _ = std::thread::Builder::new()
            .name("remote-admit".into())
            .spawn(move || {
                let result = host.admit(socket, start);
                drop(slot);
                if let Ok(connection) = result
                    && host.track(&connection)
                {
                    // Fails once the listener is gone, which closes it.
                    let _ = admitted.send_blocking(connection);
                }
            });
    }

    /// Authenticate the peer on `socket`, accepted at `start`, within the
    /// authentication deadline.
    fn admit(&self, socket: TcpStream, start: Instant) -> Result<Connection> {
        let tls = rustls::ServerConnection::new(self.config.clone())?;
        let deadline = start + self.limits.auth_deadline;
        let mut session = Handshake::complete(tls.into(), socket, deadline)?;
        let key = session.peer_key()?;
        let mut message = session.receive_line()?;
        // Decided once the first line is in, so a device revoked while the
        // host waited for that line is refused.
        let known = self.devices()?.iter().any(|device| device.key == key);
        if message["type"] == "pair" {
            if !known && let Err(reason) = self.redeem(&key, &message) {
                return Err(refuse(&mut session, reason));
            }
            session.send(&json!({"type": "paired"}))?;
            message = session.receive_line()?;
        } else if !known {
            return Err(refuse(&mut session, NOT_PAIRED));
        }
        if message["type"] != "hello" {
            return Err(refuse(&mut session, "expected hello"));
        }
        if message["version"] != PROTOCOL_VERSION {
            return Err(refuse(
                &mut session,
                &format!("this host speaks protocol version {PROTOCOL_VERSION}"),
            ));
        }
        session.send(&json!({"type": "hello", "version": PROTOCOL_VERSION}))?;
        session.into_connection(key, self.limits)
    }

    /// Poison the pairing code's lock, so the next pairing panics.
    #[cfg(test)]
    pub(super) fn poison_code(&self) {
        std::thread::scope(|scope| {
            let _ = scope
                .spawn(|| {
                    let _guard = self.code.lock().unwrap();
                    panic!("poisoned for a test");
                })
                .join();
        });
    }

    /// Add the device with `key` when `request` carries the pending code,
    /// and spend the code. Otherwise nothing changes.
    fn redeem(&self, key: &str, request: &Value) -> Result<(), &'static str> {
        let name = request["name"].as_str().unwrap_or_default();
        let code = request["code"].as_str().unwrap_or_default();
        let mut pending = self.code.lock().unwrap();
        if !pending
            .as_ref()
            .is_some_and(|pending| pending.accepts(code, SystemTime::now()))
        {
            return Err(BAD_CODE);
        }
        if name.trim().is_empty() {
            return Err("pairing needs a device name");
        }
        self.add_device(name, key, SystemTime::now())
            .map_err(|_| "the host could not save this device")?;
        *pending = None;
        Ok(())
    }
}

/// Keep `socket` out of children started with fork (a `Command` with
/// `pre_exec`, or one that sets `PATH` for a bare program name). Such a child
/// holds a copy of every descriptor until it execs, close-on-exec ones
/// included, so a listener dropped meanwhile would keep its port. A macOS
/// that doesn't know the flag (before macOS 27) ignores it or refuses it, and
/// listening goes on as before: there the port is free once such a child
/// execs. Whether the flag took.
#[cfg(target_os = "macos")]
pub(super) fn close_on_fork(socket: &TcpListener) -> bool {
    use std::ffi::c_int;
    use std::os::fd::AsRawFd as _;
    unsafe extern "C" {
        fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
    }
    // <sys/fcntl.h>
    const F_GETFD: c_int = 1;
    const F_SETFD: c_int = 2;
    const FD_CLOFORK: c_int = 2;
    let fd = socket.as_raw_fd();
    // SAFETY: `fd` stays open while `socket` is borrowed, and these commands
    // only read and set its descriptor flags.
    unsafe {
        let flags = fcntl(fd, F_GETFD);
        flags != -1
            && fcntl(fd, F_SETFD, flags | FD_CLOFORK) != -1
            && fcntl(fd, F_GETFD) & FD_CLOFORK != 0
    }
}

#[cfg(not(target_os = "macos"))]
fn close_on_fork(_: &TcpListener) -> bool {
    false
}

/// Tell the peer why it is refused; the error for the host's side.
fn refuse(session: &mut Handshake, reason: &str) -> anyhow::Error {
    let _ = session.send(&json!({"type": "refused", "reason": reason}));
    anyhow!("refused: {reason}")
}

/// A listening host. Dropping it stops accepting and frees its port before
/// it returns; connections already admitted stay open, and none is delivered
/// after.
pub struct Listener {
    local_addr: SocketAddr,
    connections: async_channel::Receiver<Connection>,
    stopped: Arc<AtomicBool>,
    accepting: Option<JoinHandle<()>>,
    #[cfg(test)]
    slots: Arc<Mutex<Slots>>,
}

impl Listener {
    /// The address and port actually bound.
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Every connection that authenticated, as it does.
    pub fn connections(&self) -> async_channel::Receiver<Connection> {
        self.connections.clone()
    }

    /// How many connections are authenticating now.
    #[cfg(test)]
    pub(super) fn authenticating(&self) -> usize {
        lock_slots(&self.slots).total
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        // Connections still authenticating can no longer be delivered, and
        // those delivered but not taken close.
        self.connections.close();
        while self.connections.try_recv().is_ok() {}
        self.stopped.store(true, Ordering::SeqCst);
        // The thread owns the socket: once it returns, the port is free.
        if let Some(accepting) = self.accepting.take() {
            let _ = accepting.join();
        }
    }
}
