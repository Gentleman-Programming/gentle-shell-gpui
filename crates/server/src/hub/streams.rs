//! Byte streams to the ports of the machines the hub reaches
//! ([`Hub::open_stream`], `tcp_open`), each used as a `TcpStream` is
//! ([`RemoteStream`]), over a few connections of their own to each machine's
//! server ([`Pools`]), never the machine's shared one, so they never hold it
//! back.
//!
//! - How many: up to [`wire::TCP_STREAMS_LIMIT`] on each connection, a new one
//!   reached only when all are full, [`POOLS`] at most; one with no stream is
//!   closed after [`POOL_IDLE`]. A stream closed here keeps its place until its
//!   server says it let go of it: there it counts until then.
//! - One whose server left a `tcp_open` unanswered takes no more streams and
//!   isn't one of those [`POOLS`]: it closes once those it has ended here and
//!   there, or as the oldest of more than [`BROKEN`] such.
//! - Past them, one more waits its turn ([`Turns`]) for up to [`TURN`]. A place
//!   freed goes to whoever's address (the gateway's port it is for) has the
//!   fewest streams to that machine, the first to come of those: a page that
//!   takes them all holds back the others only until one ends. [`WAITING`] of
//!   an address wait at most; past either, [`NoStream::Busy`]. Whoever asked is
//!   looked at every [`LOOK`] and once its turn comes; one that left gives it up.
//! - How fast: each stream holds to its window both ways
//!   ([`wire::TCP_WINDOW`], `tcp_ack`): what its port sends waits for its
//!   reader, a window at most, acknowledged as the reader takes it, so a slow
//!   reader slows its own stream only, never cut and never holding the others
//!   back; what it is sent waits until its server acknowledged enough of what
//!   came before.
//! - Ending: what came before a stream's end is read first, then the end: 0
//!   only when its port closed it ([`wire::tcp_closed_cleanly`]), else an error
//!   saying why. The hub letting go of the machine, or its connection lost, ends
//!   its streams with an error, and whoever waits, at once.
//! - A server that breaks the rules: data beyond a stream's window, or an
//!   acknowledgement of more than was sent, ends that stream
//!   ([`wire::TCP_OVERRUN`], [`wire::TCP_OVERACK`]); a stream message not as
//!   the relay says it, its connection with every stream on it. What it says
//!   of a stream that isn't open is dropped, and why it refused or ended one
//!   cut at [`SAID`] characters.

use std::collections::{HashMap, VecDeque};
use std::io::{ErrorKind, Read, Write};
use std::net::Shutdown;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, Weak, mpsc};
use std::time::{Duration, Instant};

use pi_rpc::remote::relay as wire;
use pi_rpc::remote::{Connection, plain};
use serde_json::Value;

use super::{ANSWER_DEADLINE, Hub, Link, THIS};
use crate::web::for_log;

/// The most connections of their own for streams the hub keeps to one
/// machine ([`Pools`]).
const POOLS: usize = 4;

/// The most connections of those a machine left a stream unanswered on that
/// stay open for the streams they have, besides the [`POOLS`].
const BROKEN: usize = 4;

/// How long a connection for streams stays open with no stream: longer than
/// its server takes to let go of those closed (30 s).
const POOL_IDLE: Duration = Duration::from_secs(60);

/// How long a stream waits for a place, as a connection does at the gateway.
const TURN: Duration = Duration::from_secs(30);

/// The most streams to one machine that wait for a place for one address: as
/// many as the connections the gateway serves at once on it.
const WAITING: usize = 128;

/// How often whoever waits for a stream looks whether it is still wanted.
const LOOK: Duration = Duration::from_millis(250);

/// How often a stream's writer waiting on its connection looks again.
const WAIT_STEP: Duration = Duration::from_millis(20);

/// Bytes a connection may have unsent (its peer behind on all its streams)
/// before a stream's writer waits for it, as `tcp.rs`'s other end does.
const BACKLOG: usize = 1024 * 1024;

/// The most characters kept of why a server refused or ended a stream.
const SAID: usize = 300;

/// The longest id a server may give a stream.
const ID_LIMIT: usize = 128;

/// Why a stream's reader fails once its connection is gone.
const LOST: &str = "the connection to that machine was lost";

/// Why a stream failed when its server didn't answer the `tcp_open` in time.
const UNANSWERED: &str = "that machine did not open the stream";

/// Why a connection ended when its server said something of a stream that
/// isn't as the relay says it, or why its pages aren't known
/// ([`super::pages`]).
pub(super) const MALFORMED: &str = "that machine's answer was malformed";

/// Why a stream's reader fails once the hub lets its machine go.
const LET_GO: &str = "the hub no longer follows that machine";

/// Why there is no stream ([`Hub::open_stream`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoStream {
    /// No such machine among the others: this one included.
    Unknown,
    /// A machine only paired: its key is the desktop app's, not the host's.
    Paired,
    /// It doesn't answer: why.
    OutOfReach(String),
    /// Its server doesn't open its ports.
    TooOld,
    /// The port is one of that machine's own services': which
    /// ([`wire::tcp_own_port`]), and why as it says it.
    OwnPort { code: String, why: String },
    /// Nothing answers on the port there.
    NoAnswer,
    /// That machine refused it for another reason, as it says it.
    Refused(String),
    /// Too many streams to it are open, and too many wait or this one waited
    /// too long: which.
    Busy(String),
    /// Whoever asked left.
    Gone,
}

impl NoStream {
    fn lost(why: &str) -> Self {
        Self::OutOfReach(why.into())
    }

    /// Why that machine refused a port, from its `error`.
    fn refused(error: &Value) -> Self {
        let why = said(error["message"].as_str().unwrap_or("refused"));
        match error["ownPort"].as_str() {
            Some(code) => Self::OwnPort {
                code: said(code),
                why,
            },
            None if error["noAnswer"] == true => Self::NoAnswer,
            None => Self::Refused(why),
        }
    }
}

/// `text` as a server said it, cut at [`SAID`] characters.
pub(super) fn said(text: &str) -> String {
    text.chars().take(SAID).collect()
}

impl Hub {
    /// A byte stream to `port` on `machine`, another one the hub reaches,
    /// for the gateway's `address` (its port), which shares that machine's
    /// streams with the others. It waits for a place, for the connection and
    /// for that machine's answer while `gone` says nobody left; asked often,
    /// that never waits.
    pub fn open_stream(
        self: &Arc<Self>,
        machine: &str,
        port: u16,
        address: u16,
        gone: &dyn Fn() -> bool,
    ) -> Result<RemoteStream, NoStream> {
        let link = self.other(machine)?;
        // As last connected: one too old is not reached again for nothing.
        let old = |peer: &super::Peer| !peer.tcp;
        if link.connection.lock().unwrap().as_ref().is_some_and(old) {
            return Err(NoStream::TooOld);
        }
        let (hub, target) = (self.clone(), link.target.clone());
        let reach = move || {
            let (connection, hello) = hub
                .reach(&target)
                .map_err(|error| NoStream::OutOfReach(format!("{error:#}")))?;
            // This server, listed by another of its addresses.
            if hello["instance"] == hub.instance.as_str() {
                return Err(NoStream::Unknown);
            }
            Ok((connection, hello))
        };
        link.pools.open(port, address, gone, reach)
    }

    /// Whether streams may go to `machine`, another one of the list the hub
    /// reaches, answering now or not; why not.
    pub fn follows(&self, machine: &str) -> Result<(), NoStream> {
        self.other(machine).map(drop)
    }

    pub(super) fn other(&self, machine: &str) -> Result<Arc<Link>, NoStream> {
        if machine == THIS {
            return Err(NoStream::Unknown);
        }
        self.link(machine).map_err(|_| {
            if self.paired.lock().unwrap().contains(machine) {
                NoStream::Paired
            } else {
                NoStream::Unknown
            }
        })
    }
}

/// The bounds a machine's [`Pools`] keep; tests shorten them.
#[derive(Clone, Copy)]
struct Limits {
    idle: Duration,
    /// How long a `tcp_open` may go unanswered.
    answer: Duration,
    turn: Duration,
    waiting: usize,
}

const LIMITS: Limits = Limits {
    idle: POOL_IDLE,
    answer: ANSWER_DEADLINE,
    turn: TURN,
    waiting: WAITING,
};

/// A machine's connections of their own for streams ([`Hub::open_stream`]):
/// at most [`POOLS`], each carrying up to [`wire::TCP_STREAMS_LIMIT`]
/// streams; a new one is reached only when all are full. Those that take no
/// more ([`PoolState::broken`]) aren't among them, [`BROKEN`] at most.
pub(super) struct Pools {
    /// Its id in the machine list, for the log.
    machine: String,
    /// Locked before any of its pools' state, never after.
    turns: Mutex<Turns>,
    limits: Limits,
    counter: AtomicU64,
}

/// A machine's connections and who waits for a place on them.
struct Turns {
    /// None once closed: no stream opens after.
    pools: Option<Vec<Arc<Pool>>>,
    /// The first to come first.
    waiting: Vec<Waiting>,
}

struct Waiting {
    number: u64,
    address: u16,
    /// Given its place, and whether its connection is still to be reached.
    turn: mpsc::Sender<(Arc<Pool>, bool)>,
}

impl Pools {
    /// Those of `machine`, its id in the list: none yet.
    pub(super) fn of(machine: &str) -> Self {
        Self::with(machine, LIMITS)
    }

    fn with(machine: &str, limits: Limits) -> Self {
        Self {
            machine: machine.into(),
            turns: Mutex::new(Turns {
                pools: Some(Vec::new()),
                waiting: Vec::new(),
            }),
            limits,
            counter: AtomicU64::new(0),
        }
    }

    /// What the log says once reaching its machine failed for `why`.
    fn trying_again(&self, why: &str) -> String {
        format!(
            "hub: could not reach {} for streams, trying again: {}",
            for_log(&self.machine),
            for_log(why)
        )
    }

    /// A stream to `port` for `address`, on a connection with room for it or
    /// reached with `reach` (tried twice before the streams waiting for it
    /// fail), once its turn comes.
    fn open(
        self: &Arc<Self>,
        port: u16,
        address: u16,
        gone: &dyn Fn() -> bool,
        reach: impl Fn() -> Result<(Connection, Value), NoStream> + Send + 'static,
    ) -> Result<RemoteStream, NoStream> {
        let (pool, new) = self.place(address, gone)?;
        if new {
            pool.connect(reach, self.limits.idle);
        }
        pool.open(port, address, gone, self.limits.answer)
    }

    /// Wait for a place for `address`: its connection, and whether it is
    /// still to be reached.
    fn place(
        self: &Arc<Self>,
        address: u16,
        gone: &dyn Fn() -> bool,
    ) -> Result<(Arc<Pool>, bool), NoStream> {
        let Limits { turn, waiting, .. } = self.limits;
        let number = self.counter.fetch_add(1, Ordering::Relaxed);
        let (sender, given) = mpsc::channel();
        {
            let mut turns = self.turns.lock().unwrap();
            if turns.pools.is_none() {
                return Err(NoStream::lost(LET_GO));
            }
            let same = turns
                .waiting
                .iter()
                .filter(|other| other.address == address);
            if same.count() >= waiting {
                return Err(NoStream::Busy(format!(
                    "{waiting} more already wait for a stream to that machine"
                )));
            }
            turns.waiting.push(Waiting {
                number,
                address,
                turn: sender,
            });
            self.give(&mut turns);
        }
        let until = Instant::now() + turn;
        let gave_up = loop {
            let left = until.saturating_duration_since(Instant::now());
            match given.recv_timeout(left.min(LOOK)) {
                Ok(place) => return Ok(place),
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err(NoStream::lost(LET_GO)),
                Err(mpsc::RecvTimeoutError::Timeout) if gone() => break NoStream::Gone,
                Err(mpsc::RecvTimeoutError::Timeout) if left.is_zero() => {
                    break NoStream::Busy(format!(
                        "the {} streams to that machine stayed taken for {turn:?}",
                        POOLS * wire::TCP_STREAMS_LIMIT
                    ));
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        };
        let mut turns = self.turns.lock().unwrap();
        turns.waiting.retain(|other| other.number != number);
        // Given just then: its place is used, or given up, as any other.
        given.try_recv().map_err(|_| gave_up)
    }

    /// Give every place free to whose turn it is.
    fn give(self: &Arc<Self>, turns: &mut Turns) {
        let Turns { pools, waiting } = turns;
        let Some(pools) = pools else { return };
        while let Some(next) = next(pools, waiting) {
            let address = waiting[next].address;
            let place = match pools.iter().find(|pool| pool.reserve(address)) {
                Some(pool) => (pool.clone(), false),
                None if pools.iter().filter(|pool| !pool.broken()).count() < POOLS => {
                    let pool = Pool::reserved(Arc::downgrade(self), address);
                    pools.push(pool.clone());
                    (pool, true)
                }
                None => return,
            };
            // Taken: it leaves the line before it stops listening.
            let _ = waiting.remove(next).turn.send(place);
        }
    }

    /// Close the connections that take no more streams past the newest
    /// [`BROKEN`]: several may have been left unanswered at once.
    fn shed(&self) {
        let older: Vec<Arc<Pool>> = {
            let turns = self.turns.lock().unwrap();
            let open = turns.pools.iter().flatten();
            let broken = open.filter(|pool| pool.broken()).rev();
            broken.skip(BROKEN).cloned().collect()
        };
        for pool in older {
            pool.shut(NoStream::lost(LOST), None);
        }
    }

    /// Let go of `pool`, closed: another may take its place.
    fn forget(self: &Arc<Self>, pool: &Pool) {
        let mut turns = self.turns.lock().unwrap();
        if let Some(pools) = turns.pools.as_mut() {
            pools.retain(|open| !std::ptr::eq(Arc::as_ptr(open), pool));
        }
        self.give(&mut turns);
    }

    /// Close every connection, ending their streams and whoever waits; none
    /// opens after.
    pub(super) fn close(&self) {
        let pools = {
            let mut turns = self.turns.lock().unwrap();
            turns.waiting.clear();
            turns.pools.take()
        };
        for pool in pools.into_iter().flatten() {
            pool.shut(NoStream::lost(LET_GO), None);
        }
    }
}

/// Whose turn it is among `waiting`: the first to come of the address with
/// the fewest places on `pools`.
fn next(pools: &[Arc<Pool>], waiting: &[Waiting]) -> Option<usize> {
    let mut held = HashMap::<u16, usize>::new();
    for pool in pools {
        for address in &pool.state.lock().unwrap().places {
            *held.entry(*address).or_default() += 1;
        }
    }
    let holds = |at: &usize| held.get(&waiting[*at].address).copied().unwrap_or(0);
    (0..waiting.len()).min_by_key(holds)
}

/// Where a [`Pool`]'s connection stands.
enum Phase {
    Connecting,
    Ready,
    /// Closed, or never reached: why, for whoever still asks.
    Closed(NoStream),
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

/// A `tcp_open` not answered yet.
struct Asked {
    address: u16,
    /// Told the stream's id and data, or why not.
    answer: mpsc::Sender<Result<(String, Arc<Inbox>), NoStream>>,
}

struct PoolState {
    phase: Phase,
    /// The address of each place taken, at most [`wire::TCP_STREAMS_LIMIT`]:
    /// one for each stream asked for, open, `leaving` or `given_up`.
    places: Vec<u16>,
    /// Each open stream's data and address, by its server's id for it.
    streams: HashMap<String, (Arc<Inbox>, u16)>,
    /// Who waits for which `tcp_open`, by its id.
    waiting: HashMap<String, Asked>,
    /// The address of each stream closed here, by its id, until its server
    /// lets go of it: what it was sent last may still be on its way.
    leaving: HashMap<String, u16>,
    /// The address of each `tcp_open` given up, by its id, until its server
    /// answers it.
    given_up: HashMap<String, u16>,
    /// Since when it has had no stream.
    idle_since: Instant,
    /// Whether its server left a `tcp_open` unanswered: it takes no new
    /// stream, and closes once those it has end.
    broken: bool,
}

impl PoolState {
    fn idle(&self) -> bool {
        self.places.len() == self.leaving.len() + self.given_up.len()
    }

    /// Free one of `address`'s places.
    fn release(&mut self, address: u16) {
        if let Some(at) = self.places.iter().position(|other| *other == address) {
            self.places.swap_remove(at);
        }
    }
}

impl Pool {
    /// A pool not connected yet, with a place kept for `address`.
    fn reserved(home: Weak<Pools>, address: u16) -> Arc<Self> {
        Arc::new(Self {
            connection: OnceLock::new(),
            state: Mutex::new(PoolState {
                phase: Phase::Connecting,
                places: vec![address],
                streams: HashMap::new(),
                waiting: HashMap::new(),
                leaving: HashMap::new(),
                given_up: HashMap::new(),
                idle_since: Instant::now(),
                broken: false,
            }),
            changed: Condvar::new(),
            home,
            counter: AtomicU64::new(0),
        })
    }

    fn broken(&self) -> bool {
        self.state.lock().unwrap().broken
    }

    /// Keep a place for `address`: whether it had one.
    fn reserve(&self, address: u16) -> bool {
        let mut state = self.state.lock().unwrap();
        let room = !matches!(state.phase, Phase::Closed(_))
            && !state.broken
            && state.places.len() < wire::TCP_STREAMS_LIMIT;
        if room {
            state.places.push(address);
        }
        room
    }

    /// Reach its machine's server with `reach`, read it and close it once
    /// idle for `idle`, on threads of its own: whoever waits for it can leave.
    fn connect(
        self: &Arc<Self>,
        reach: impl Fn() -> Result<(Connection, Value), NoStream> + Send + 'static,
        idle: Duration,
    ) {
        let pool = self.clone();
        let spawned = std::thread::Builder::new()
            .name("hub-streams".into())
            .spawn(move || pool.run(reach, idle));
        if let Err(error) = spawned {
            self.shut(NoStream::OutOfReach(error.to_string()), None);
        }
    }

    fn run(
        self: &Arc<Self>,
        reach: impl Fn() -> Result<(Connection, Value), NoStream>,
        idle: Duration,
    ) {
        let let_go = || matches!(self.state.lock().unwrap().phase, Phase::Closed(_));
        let reached = match reach() {
            Err(NoStream::OutOfReach(why)) if !let_go() => {
                if let Some(home) = self.home.upgrade() {
                    eprintln!("{}", home.trying_again(&why));
                }
                reach()
            }
            reached => reached,
        };
        drop(reach);
        let connection = match reached {
            Ok((connection, hello)) if plain::runs_tcp(&hello) => connection,
            Ok(_) => {
                self.shut(NoStream::TooOld, None);
                return;
            }
            Err(why) => {
                self.shut(why, None);
                return;
            }
        };
        let incoming = connection.incoming();
        {
            let mut state = self.state.lock().unwrap();
            // Let go of while it was being reached: closed here.
            if matches!(state.phase, Phase::Closed(_)) {
                return;
            }
            let _ = self.connection.set(connection);
            state.phase = Phase::Ready;
        }
        self.changed.notify_all();
        let pool = self.clone();
        let watching = std::thread::Builder::new()
            .name("hub-streams-idle".into())
            .spawn(move || pool.watch(idle));
        if let Err(error) = watching {
            self.shut(NoStream::OutOfReach(error.to_string()), None);
            return;
        }
        while let Ok(message) = incoming.recv_blocking() {
            self.heard(&message);
        }
        self.shut(NoStream::lost(LOST), None);
    }

    /// Close it once it has had no stream for `idle`, or, broken, at once
    /// once it has none, not even leaving.
    fn watch(&self, idle: Duration) {
        let mut state = self.state.lock().unwrap();
        loop {
            if matches!(state.phase, Phase::Closed(_)) {
                return;
            }
            if !state.idle() {
                state = self.changed.wait(state).unwrap();
                continue;
            }
            let over = state.broken && state.leaving.is_empty();
            let idle = if over { Duration::ZERO } else { idle };
            let left = (state.idle_since + idle).saturating_duration_since(Instant::now());
            if left.is_zero() {
                drop(state);
                // Unless a stream came in the meantime.
                if self.shut(NoStream::lost(LOST), Some(idle)) {
                    return;
                }
                state = self.state.lock().unwrap();
                continue;
            }
            state = self.changed.wait_timeout(state, left).unwrap().0;
        }
    }

    /// Close it, its streams ending and whoever waits failing with `why`;
    /// with `idle`, only if it has had no stream that long. Whether it is
    /// closed.
    fn shut(&self, why: NoStream, idle: Option<Duration>) -> bool {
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
            state.phase = Phase::Closed(why.clone());
            (
                std::mem::take(&mut state.streams),
                std::mem::take(&mut state.waiting),
            )
        };
        self.changed.notify_all();
        for (inbox, _) in streams.into_values() {
            inbox.end(End::Failed(match &why {
                NoStream::OutOfReach(why) => why.clone(),
                _ => LOST.into(),
            }));
        }
        for asked in waiting.into_values() {
            let _ = asked.answer.send(Err(why.clone()));
        }
        if let Some(connection) = self.connection.get() {
            connection.finish();
        }
        if let Some(home) = self.home.upgrade() {
            home.forget(self);
        }
        true
    }

    /// Done with `state`, a stream of it fewer: it may be idle from now on,
    /// and a place free for whoever waits.
    fn settle(&self, mut state: MutexGuard<PoolState>) {
        if state.idle() {
            state.idle_since = Instant::now();
        }
        drop(state);
        self.changed.notify_all();
        if let Some(home) = self.home.upgrade() {
            home.give(&mut home.turns.lock().unwrap());
        }
    }

    /// Send `message` on its connection. Failing, the connection is gone: its
    /// reader says so.
    fn send(&self, message: &Value) {
        if let Some(connection) = self.connection.get() {
            let _ = connection.send(message);
        }
    }

    /// Open a stream to `port` on the place kept for `address`
    /// ([`Self::reserve`]), its server answering within `deadline`.
    fn open(
        self: &Arc<Self>,
        port: u16,
        address: u16,
        gone: &dyn Fn() -> bool,
        deadline: Duration,
    ) -> Result<RemoteStream, NoStream> {
        let mut state = self.state.lock().unwrap();
        loop {
            if let Phase::Closed(why) = &state.phase {
                return Err(why.clone());
            }
            if gone() {
                state.release(address);
                self.settle(state);
                return Err(NoStream::Gone);
            }
            if matches!(state.phase, Phase::Ready) {
                break;
            }
            state = self.changed.wait_timeout(state, LOOK).unwrap().0;
        }
        let id = format!("open-{}", self.counter.fetch_add(1, Ordering::Relaxed) + 1);
        let (answer, answered) = mpsc::channel();
        let asked = Asked { address, answer };
        state.waiting.insert(id.clone(), asked);
        self.send(&wire::tcp_open(&id, port));
        drop(state);
        let until = Instant::now() + deadline;
        let (stream, inbox) = loop {
            let left = until.saturating_duration_since(Instant::now());
            let why = match answered.recv_timeout(left.min(LOOK)) {
                Ok(reply) => break reply?,
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err(NoStream::lost(LOST)),
                Err(mpsc::RecvTimeoutError::Timeout) if gone() => NoStream::Gone,
                Err(mpsc::RecvTimeoutError::Timeout) if left.is_zero() => {
                    NoStream::lost(UNANSWERED)
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
            };
            let mut state = self.state.lock().unwrap();
            if state.waiting.remove(&id).is_some() {
                // Its server may still open it: closed then.
                state.given_up.insert(id, address);
                // One that doesn't answer may not be there: no new stream
                // goes on this connection.
                state.broken |= why != NoStream::Gone;
                self.settle(state);
                if let Some(home) = self.home.upgrade() {
                    home.shed();
                }
                return Err(why);
            }
            // Answered in the meantime.
        };
        Ok(RemoteStream(Arc::new(Remote {
            pool: self.clone(),
            stream,
            inbox,
            sending: Mutex::new(()),
        })))
    }

    /// Take `message` from its machine's server, without ever waiting on a
    /// stream's reader.
    fn heard(&self, message: &Value) {
        let kind = message["type"].as_str().unwrap_or_default();
        let mut state = self.state.lock().unwrap();
        match wire::parse_tcp_reply(message) {
            Some(wire::TcpReply::Opened { id, stream })
                if stream.len() <= ID_LIMIT
                    && !state.streams.contains_key(&stream)
                    && !state.leaving.contains_key(&stream) =>
            {
                if let Some(asked) = state.waiting.remove(&id) {
                    let inbox = Arc::new(Inbox::default());
                    let opened = (inbox.clone(), asked.address);
                    state.streams.insert(stream.clone(), opened);
                    let _ = asked.answer.send(Ok((stream, inbox)));
                } else if let Some(address) = state.given_up.remove(&id) {
                    self.send(&wire::tcp_close(&stream));
                    state.leaving.insert(stream, address);
                } else {
                    self.malformed(state);
                }
            }
            Some(wire::TcpReply::Data { stream, data }) => {
                let open = state.streams.get(&stream);
                if open.is_some_and(|(inbox, _)| !inbox.push(&data)) {
                    self.leave(state, &stream, End::Failed(wire::TCP_OVERRUN.into()));
                }
            }
            Some(wire::TcpReply::Acked { stream, bytes }) => {
                let open = state.streams.get(&stream);
                if open.is_some_and(|(inbox, _)| !inbox.acked(bytes)) {
                    self.leave(state, &stream, End::Failed(wire::TCP_OVERACK.into()));
                }
            }
            Some(wire::TcpReply::Closed { stream, reason }) => {
                // A failure reads as one, never as the port's end.
                let end = if wire::tcp_closed_cleanly(&reason) {
                    End::Closed
                } else {
                    End::Failed(said(&reason))
                };
                self.closed(state, &stream, end);
            }
            // Opened as no server names it, or not as the relay says it:
            // what it means of the others can't be told either.
            Some(wire::TcpReply::Opened { .. }) => self.malformed(state),
            None if kind.starts_with("tcp_") => self.malformed(state),
            // One that names a stream crossed with that stream's end, which
            // its server says after it: only that ends it.
            None if kind == "error" => {
                let id = message["id"].as_str().unwrap_or_default();
                if let Some(asked) = state.waiting.remove(id) {
                    state.release(asked.address);
                    self.settle(state);
                    let why = NoStream::refused(message);
                    let _ = asked.answer.send(Err(why));
                } else if let Some(address) = state.given_up.remove(id) {
                    state.release(address);
                    self.settle(state);
                }
            }
            None => {}
        }
    }

    fn malformed(&self, state: MutexGuard<PoolState>) {
        drop(state);
        self.shut(NoStream::lost(MALFORMED), None);
    }

    /// Its server let go of `stream`, if it had it: it ends with `end`, unless
    /// it did here, and its place is free.
    fn closed(&self, mut state: MutexGuard<PoolState>, stream: &str, end: End) {
        let address = match state.streams.remove(stream) {
            Some((inbox, address)) => {
                inbox.end(end);
                Some(address)
            }
            None => state.leaving.remove(stream),
        };
        if let Some(address) = address {
            state.release(address);
            self.settle(state);
        }
    }

    /// End `stream`, open, with `end`, and tell its server to close it; its
    /// place is free once it did.
    fn leave(&self, mut state: MutexGuard<PoolState>, stream: &str, end: End) {
        if let Some((inbox, address)) = state.streams.remove(stream) {
            inbox.end(end);
            state.leaving.insert(stream.into(), address);
            self.send(&wire::tcp_close(stream));
            self.settle(state);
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

/// A stream's data, waiting for its reader (its window at most), and its
/// window both ways.
#[derive(Default)]
struct Inbox {
    state: Mutex<InboxState>,
    /// Told when data came, its server acknowledged some of what it was
    /// sent, or it ended.
    ready: Condvar,
}

#[derive(Default)]
struct InboxState {
    data: VecDeque<u8>,
    /// Bytes the reader took and its server wasn't told of yet.
    taken: usize,
    /// Bytes sent its port its server hasn't acknowledged.
    sent: usize,
    end: Option<End>,
    /// Nothing more is written to it.
    unwritable: bool,
    write_timeout: Option<Duration>,
}

/// When what begins now and may take `timeout` is over.
fn deadline(timeout: Option<Duration>) -> Option<Instant> {
    timeout.and_then(|timeout| Instant::now().checked_add(timeout))
}

impl Inbox {
    /// Add `data` for the reader: false, adding nothing, when its server
    /// sent it beyond the window. Once ended, dropped.
    fn push(&self, data: &[u8]) -> bool {
        let mut state = self.state.lock().unwrap();
        if state.end.is_some() {
            return true;
        }
        if state.data.len() + state.taken + data.len() > wire::TCP_WINDOW {
            return false;
        }
        state.data.extend(data);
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

    /// Wait, for its write timeout at most, for room in the window to send
    /// its port some of `wanted` bytes, on `connection` (and for it to catch
    /// up, [`BACKLOG`] unsent at most): how many it may send now, counted as
    /// sent.
    fn room(&self, wanted: usize, connection: &Connection) -> std::io::Result<usize> {
        let mut state = self.state.lock().unwrap();
        let until = deadline(state.write_timeout);
        loop {
            if state.end.is_some() || state.unwritable || connection.incoming().is_closed() {
                return Err(ErrorKind::BrokenPipe.into());
            }
            if state.sent < wire::TCP_WINDOW && connection.unsent() <= BACKLOG {
                let size = wanted
                    .min(wire::TCP_CHUNK)
                    .min(wire::TCP_WINDOW - state.sent);
                state.sent += size;
                return Ok(size);
            }
            if until.is_some_and(|until| Instant::now() >= until) {
                return Err(ErrorKind::TimedOut.into());
            }
            state = self.ready.wait_timeout(state, WAIT_STEP).unwrap().0;
        }
    }

    /// End it, unless it ended already; a cut always, dropping what waits.
    fn end(&self, end: End) {
        let mut state = self.state.lock().unwrap();
        if end == End::Cut {
            state.data = VecDeque::new();
            state.end = Some(End::Cut);
        } else if state.end.is_none() {
            state.end = Some(end);
        }
        self.ready.notify_all();
    }

    fn ended(&self) -> bool {
        self.state.lock().unwrap().end.is_some()
    }

    /// Read what came into `into`, waiting for it: how much, 0 at its end, and
    /// how many bytes taken to acknowledge now (0 until
    /// [`wire::TCP_ACK_STEP`]).
    fn read(&self, into: &mut [u8]) -> std::io::Result<(usize, usize)> {
        let mut state = self.state.lock().unwrap();
        while state.data.is_empty() {
            match &state.end {
                Some(End::Closed | End::Cut) => return Ok((0, 0)),
                Some(End::Failed(why)) => return Err(std::io::Error::other(why.clone())),
                None => {}
            }
            state = self.ready.wait(state).unwrap();
        }
        let size = state.data.read(into)?;
        state.taken += size;
        let ack = if state.taken >= wire::TCP_ACK_STEP {
            std::mem::take(&mut state.taken)
        } else {
            0
        };
        Ok((size, ack))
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
        let state = self.pool.state.lock().unwrap();
        // Not another its server named the same since.
        let own = state.streams.get(&self.stream);
        if own.is_some_and(|(own, _)| Arc::ptr_eq(own, &self.inbox)) {
            self.pool.leave(state, &self.stream, End::Cut);
        }
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        self.close();
    }
}

/// A byte stream to a port of another machine ([`Hub::open_stream`]), used
/// as a `TcpStream` is: its clones are the same stream, closed once the last
/// is dropped. A read gives what the port sent, 0 once it closed, or an error
/// once the stream failed; a write past either fails, and one that takes longer
/// than its timeout with `TimedOut`, on every system.
#[derive(Clone)]
pub struct RemoteStream(Arc<Remote>);

impl RemoteStream {
    /// How long a write waits for the port to take some of what it was sent,
    /// forever by default.
    pub fn set_write_timeout(&self, timeout: Option<Duration>) {
        self.0.inbox.state.lock().unwrap().write_timeout = timeout;
    }

    /// Close it now, from any thread: a read waiting returns 0, a write
    /// fails, and what was written still goes to the port, which has 30 s in
    /// all to take it, and as long as the piece being written then still has
    /// (`tcp.rs`, Closing). With
    /// [`Shutdown::Write`] only writes end, and the port isn't told: the relay
    /// has no message for it.
    pub fn shutdown(&self, how: Shutdown) {
        match how {
            Shutdown::Write => self.0.inbox.state.lock().unwrap().unwritable = true,
            Shutdown::Read | Shutdown::Both => self.0.close(),
        }
        self.0.inbox.ready.notify_all();
    }
}

impl Read for RemoteStream {
    fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
        if into.is_empty() {
            return Ok(0);
        }
        let Remote {
            pool,
            stream,
            inbox,
            sending,
        } = &*self.0;
        let (size, ack) = inbox.read(into)?;
        if ack > 0 {
            let _turn = sending.lock().unwrap();
            if !inbox.ended() {
                pool.send(&wire::tcp_ack(stream, ack));
            }
        }
        Ok(size)
    }
}

impl Write for RemoteStream {
    /// At most [`wire::TCP_CHUNK`] bytes, once the window has room for them.
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let closed = || std::io::Error::from(ErrorKind::BrokenPipe);
        if bytes.is_empty() {
            return Ok(0);
        }
        let Remote {
            pool,
            stream,
            inbox,
            sending,
        } = &*self.0;
        let connection = pool.connection.get().ok_or_else(closed)?;
        let size = inbox.room(bytes.len(), connection)?;
        let _turn = sending.lock().unwrap();
        if inbox.ended() {
            return Err(closed());
        }
        connection
            .send(&wire::tcp_data(stream, &bytes[..size]))
            .map_err(|_| closed())?;
        Ok(size)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::net::{TcpListener, TcpStream};
    use std::os::unix::net::UnixListener;
    use std::path::PathBuf;
    use std::sync::atomic::AtomicBool;

    use pi_rpc::remote::Stream;
    use serde_json::json;

    use super::super::Target;
    use super::*;
    use crate::gateway::Reason;
    use crate::paths::Paths;

    /// The address streams are for when it doesn't matter.
    const ANY: u16 = 47474;

    /// Every stream one machine may have open at once.
    const ALL: usize = POOLS * wire::TCP_STREAMS_LIMIT;

    /// The port a [`far_end`] says is one of its own.
    const OWN: u16 = 1;

    /// A loopback listener serving each connection with `serve`: its port,
    /// and how many of its connections ended, but those `serve` says came
    /// from another program of this machine probing loopback ports.
    fn stub(serve: fn(TcpStream) -> bool) -> (u16, Arc<AtomicU64>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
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
    fn echo(mut socket: TcpStream) -> bool {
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

    /// Send bytes for ever once told `ours`, until the write fails.
    fn flood(mut socket: TcpStream) -> bool {
        let mut mark = [0u8; 4];
        if socket.read_exact(&mut mark).is_err() || &mark != b"ours" {
            return false;
        }
        let chunk = vec![7u8; 64 * 1024];
        while socket.write_all(&chunk).is_ok() {}
        true
    }

    /// An answer longer than a stream's window.
    fn long_answer() -> Vec<u8> {
        (0..2 * wire::TCP_WINDOW + 12_345)
            .map(|i| (i % 251) as u8)
            .collect()
    }

    /// Answer [`long_answer`] and close.
    fn answer(mut socket: TcpStream) -> bool {
        let _ = socket.write_all(&long_answer());
        true
    }

    /// A port nothing listens on.
    fn nobody() -> u16 {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.local_addr().unwrap().port()
    }

    fn wait_for(what: &str, done: impl Fn() -> bool) {
        let until = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < until, "{what} never happened");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Write `sent` and read as much back.
    fn round_trip(stream: &mut RemoteStream, sent: &[u8]) -> Vec<u8> {
        stream.write_all(sent).unwrap();
        let mut back = vec![0u8; sent.len()];
        stream.read_exact(&mut back).unwrap();
        back
    }

    /// All a stream still had to read, and how it ends.
    fn rest(stream: &mut RemoteStream) -> (Vec<u8>, Result<(), String>) {
        let mut all = Vec::new();
        let read = stream.read_to_end(&mut all);
        (all, read.map(drop).map_err(|error| error.to_string()))
    }

    fn write_fails(stream: &mut RemoteStream) -> bool {
        let failed = stream.write(b"x").map_err(|error| error.kind());
        failed == Err(ErrorKind::BrokenPipe)
    }

    /// Whether what came for `stream` fills its window.
    fn full(stream: &RemoteStream) -> bool {
        stream.0.inbox.state.lock().unwrap().data.len() == wire::TCP_WINDOW
    }

    /// Both ends of a relay connection. Over TCP: once in a great while macOS
    /// doesn't tell a Unix socket's reader that its peer said all it will.
    fn pair() -> (Connection, Connection) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let ours = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let theirs = loop {
            let (theirs, peer) = listener.accept().unwrap();
            // Not another program of this machine probing loopback ports.
            if peer == ours.local_addr().unwrap() {
                break theirs;
            }
        };
        let plain = |socket: TcpStream, name: &str| {
            socket.set_nodelay(true).unwrap();
            Connection::plain(Stream::Tcp(socket), name.into()).unwrap()
        };
        (plain(ours, "ours"), plain(theirs, "far"))
    }

    /// What a server that opens its ports says first.
    fn tcp_hello() -> Value {
        json!({"type": "hello", "version": 1, "tcp": true, "instance": "far"})
    }

    /// Serve `connection` as another machine's server: its streams as one
    /// does ([`crate::tcp::Streams`]), but for a `tcp_open` to `deaf`, never
    /// answered; and `hello` and `browse`.
    fn serve(connection: Arc<Connection>, deaf: Option<u16>) {
        let own = |port| {
            let why = "it is phone access's".to_string();
            (port == OWN).then_some((Reason::PhoneAccess, why))
        };
        std::thread::spawn(move || {
            let streams = crate::tcp::Streams::new();
            let incoming = connection.incoming();
            while let Ok(message) = incoming.recv_blocking() {
                let answer = match wire::DeviceMessage::parse(&message) {
                    _ if message["type"] == "hello" => Ok(Some(tcp_hello())),
                    Ok(wire::DeviceMessage::Browse { .. }) => {
                        Ok(Some(json!({"type": "folder", "id": message["id"]})))
                    }
                    Ok(wire::DeviceMessage::TcpOpen { port, .. }) if Some(port) == deaf => Ok(None),
                    Ok(
                        parsed @ (wire::DeviceMessage::TcpOpen { .. }
                        | wire::DeviceMessage::TcpData { .. }
                        | wire::DeviceMessage::TcpAck { .. }
                        | wire::DeviceMessage::TcpClose { .. }),
                    ) => streams.act(1, &connection, own, parsed),
                    Ok(_) => Ok(None),
                    Err(why) => Err(why),
                };
                let sent = match answer {
                    Ok(Some(answer)) => connection.send(&answer),
                    Ok(None) => Ok(()),
                    Err(why) => connection.send(&wire::error(&message, &why)),
                };
                if sent.is_err() {
                    break;
                }
            }
            streams.detach(1);
        });
    }

    /// A connection to another machine's server ([`serve`]), past `hello`,
    /// and its far end, to close it.
    fn far_end(deaf: Option<u16>) -> (Connection, Arc<Connection>) {
        let (ours, theirs) = pair();
        let server = Arc::new(theirs);
        serve(server.clone(), deaf);
        (ours, server)
    }

    /// A machine's connections for streams, each reached as a far server of
    /// its own, counted.
    struct Far {
        pools: Arc<Pools>,
        ends: Arc<Mutex<Vec<Arc<Connection>>>>,
        /// A port whose `tcp_open` its far ends never answer.
        deaf: Option<u16>,
    }

    impl Far {
        fn new() -> Arc<Self> {
            Self::with(LIMITS, None)
        }

        fn with(limits: Limits, deaf: Option<u16>) -> Arc<Self> {
            Arc::new(Self {
                pools: Arc::new(Pools::with("far", limits)),
                ends: Arc::default(),
                deaf,
            })
        }

        fn open(&self, port: u16) -> Result<RemoteStream, NoStream> {
            self.open_for(port, ANY, &|| false)
        }

        fn open_for(
            &self,
            port: u16,
            address: u16,
            gone: &dyn Fn() -> bool,
        ) -> Result<RemoteStream, NoStream> {
            let (ends, deaf) = (self.ends.clone(), self.deaf);
            self.pools.open(port, address, gone, move || {
                let (ours, end) = far_end(deaf);
                ends.lock().unwrap().push(end);
                Ok((ours, tcp_hello()))
            })
        }

        /// `count` streams to `port` for `address`.
        fn take(&self, count: usize, port: u16, address: u16) -> Vec<RemoteStream> {
            let open = |_| self.open_for(port, address, &|| false).expect("a stream");
            (0..count).map(open).collect()
        }

        /// Ask for a stream to `port` for `address` on a thread, once it
        /// waits its turn: what it gets, and to say whoever asked left.
        fn wait(self: &Arc<Self>, port: u16, address: u16) -> Asking {
            let already = self.waiting();
            let left = Arc::new(AtomicBool::new(false));
            let (sent, got) = mpsc::channel();
            let (far, gone) = (self.clone(), left.clone());
            std::thread::spawn(move || {
                let gone = || gone.load(Ordering::SeqCst);
                let _ = sent.send(far.open_for(port, address, &gone));
            });
            wait_for("it waits its turn", || self.waiting() > already);
            Asking { got, left }
        }

        fn waiting(&self) -> usize {
            self.pools.turns.lock().unwrap().waiting.len()
        }

        fn pools(&self) -> Vec<Arc<Pool>> {
            let turns = self.pools.turns.lock().unwrap();
            turns.pools.clone().unwrap_or_default()
        }

        /// How many times a connection was reached.
        fn reached(&self) -> usize {
            self.ends.lock().unwrap().len()
        }
    }

    struct Asking {
        got: mpsc::Receiver<Result<RemoteStream, NoStream>>,
        left: Arc<AtomicBool>,
    }

    impl Asking {
        fn get(&self) -> Result<RemoteStream, NoStream> {
            let got = self.got.recv_timeout(Duration::from_secs(10));
            got.expect("it waits on")
        }

        fn waits(&self) -> bool {
            matches!(self.got.try_recv(), Err(mpsc::TryRecvError::Empty))
        }
    }

    /// A machine's server played by the test, message by message.
    struct Played {
        far: Connection,
        pools: Arc<Pools>,
        ours: Arc<Mutex<Option<Connection>>>,
    }

    impl Played {
        fn new() -> Self {
            Self::with(LIMITS)
        }

        fn with(limits: Limits) -> Self {
            let (ours, far) = pair();
            Self {
                far,
                pools: Arc::new(Pools::with("far", limits)),
                ours: Arc::new(Mutex::new(Some(ours))),
            }
        }

        /// What asking for a stream gives, `answer` said to its `tcp_open`.
        fn open(&self, answer: impl Fn(&str) -> Value) -> Result<RemoteStream, NoStream> {
            let (pools, ours) = (self.pools.clone(), self.ours.clone());
            let opening = std::thread::spawn(move || {
                pools.open(5173, ANY, &|| false, move || {
                    let ours = ours.lock().unwrap().take();
                    Ok((ours.ok_or(NoStream::Unknown)?, tcp_hello()))
                })
            });
            let asked = heard(&self.far, "tcp_open");
            self.say(&answer(asked["id"].as_str().unwrap()));
            opening.join().unwrap()
        }

        fn stream(&self, name: &str) -> RemoteStream {
            let opened = self.open(|id| wire::tcp_opened(id, name));
            opened.expect("a stream")
        }

        fn say(&self, message: &Value) {
            self.far.send(message).unwrap();
        }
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

    /// Another machine's server ([`serve`]) on a local socket in a folder of
    /// its own, each connection to it its own; the folder is removed when
    /// dropped.
    struct Machine {
        dir: PathBuf,
        reached: Arc<AtomicU64>,
    }

    impl Machine {
        fn start(name: &str) -> Self {
            // Short: the socket path must fit in sun_path.
            let dir = std::env::temp_dir().join(format!("gsh-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let listener = UnixListener::bind(Paths::in_dir(&dir).endpoint).unwrap();
            let reached = Arc::new(AtomicU64::new(0));
            let counted = reached.clone();
            std::thread::spawn(move || {
                for socket in listener.incoming().flatten() {
                    counted.fetch_add(1, Ordering::SeqCst);
                    let connection = Connection::plain(Stream::Unix(socket), "hub".into());
                    serve(Arc::new(connection.unwrap()), None);
                }
            });
            Self { dir, reached }
        }

        /// A hub that is `instance` and reaches it as `box`, connected.
        fn hub(&self, instance: &str) -> Arc<Hub> {
            let hub = Hub::start(Paths::in_dir(&self.dir), instance.into(), &[]);
            hub.spawn("box".into(), "box".into(), Target::This);
            let connected = |id: &str| {
                let link = hub.link(id).unwrap();
                link.connection.lock().unwrap().is_some()
            };
            wait_for("the hub reaches it", || connected("box") && connected(THIS));
            hub
        }
    }

    impl Drop for Machine {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// A stream over another machine's connection carries bytes both ways
    /// exactly, more than one piece at a time; dropping its last clone closes
    /// the far port's connection; a port that closes ends the reads after its
    /// whole answer, longer than a window, and then the writes.
    #[test]
    fn a_stream_to_another_machine_goes_over_a_connection_of_its_own() {
        let (port, ended) = stub(echo);
        let far = Far::new();
        let mut stream = far.open(port).expect("a stream");
        let sent: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
        assert!(round_trip(&mut stream, &sent) == sent);
        drop(stream.clone());
        assert_eq!(round_trip(&mut stream, b"z"), b"z");
        drop(stream);
        wait_for("the far port's connection ended", || {
            ended.load(Ordering::SeqCst) == 1
        });

        let (answering, _) = stub(answer);
        let mut stream = far.open(answering).expect("a stream");
        let (all, end) = rest(&mut stream);
        assert!(all == long_answer(), "{} bytes came", all.len());
        assert_eq!(end, Ok(()));
        assert!(write_fails(&mut stream));
    }

    /// A stream shut down reads 0 at once and writes no more, from another
    /// thread than the one reading.
    #[test]
    fn a_stream_to_another_machine_is_shut_down_from_any_thread() {
        let (port, ended) = stub(echo);
        let mut stream = Far::new().open(port).expect("a stream");
        let mut reader = stream.clone();
        let reading = std::thread::spawn(move || rest(&mut reader));
        stream.shutdown(Shutdown::Both);
        assert_eq!(reading.join().unwrap(), (Vec::new(), Ok(())));
        assert!(write_fails(&mut stream));
        wait_for("the far port's connection ended", || {
            ended.load(Ordering::SeqCst) == 1
        });
    }

    /// Writes end at their deadline with nothing lost, and with
    /// its writes shut down a stream still reads.
    #[test]
    fn a_stream_keeps_its_deadline_and_reads_on_with_its_writes_shut_down() {
        let short = Some(Duration::from_millis(50));
        let played = Played::new();
        let mut stream = played.stream("s1");
        let (sent, did) = mpsc::channel();
        let late = std::thread::spawn({
            let mut stream = stream.clone();
            move || {
                // Its server acknowledges nothing: a window goes, and no more.
                stream.write_all(&vec![1; wire::TCP_WINDOW]).unwrap();
                stream.set_write_timeout(short);
                let _ = sent.send(stream.write(b"x").map_err(|error| error.kind()));
            }
        });
        let did = did.recv_timeout(Duration::from_secs(10));
        assert_eq!(did, Ok(Err(ErrorKind::TimedOut)));
        late.join().unwrap();
        stream.set_write_timeout(None);
        played.say(&wire::tcp_ack("s1", 1));
        assert_eq!(stream.write(b"xy").unwrap(), 1);

        stream.shutdown(Shutdown::Write);
        assert!(write_fails(&mut stream));
        played.say(&wire::tcp_data("s1", b"still"));
        played.say(&wire::tcp_closed("s1", wire::TCP_PORT_CLOSED));
        assert_eq!(rest(&mut stream), (b"still".to_vec(), Ok(())));
    }

    /// Streams to a machine share its connections: a new one is reached
    /// only once every one open is full, [`POOLS`] at most, and many asked
    /// at once while none is open yet share the first.
    #[test]
    fn streams_to_a_machine_share_its_connections_up_to_their_limits() {
        let (port, _) = stub(echo);
        let far = Far::new();
        let at_once: Vec<_> = (0..20)
            .map(|_| {
                let far = far.clone();
                std::thread::spawn(move || far.open(port))
            })
            .collect();
        let mut held: Vec<RemoteStream> = at_once
            .into_iter()
            .map(|opening| opening.join().unwrap().expect("a stream"))
            .collect();
        assert_eq!(far.reached(), 1, "20 at once");
        held.extend(far.take(wire::TCP_STREAMS_LIMIT - held.len(), port, ANY));
        assert_eq!(far.reached(), 1, "one full connection");
        held.extend(far.take(1, port, ANY));
        assert_eq!(far.reached(), 2, "a second once the first is full");
        held.extend(far.take(ALL - held.len(), port, ANY));
        assert_eq!(far.reached(), POOLS);
        for (n, stream) in held.iter_mut().enumerate().step_by(7) {
            let sent = format!("stream {n}");
            assert_eq!(round_trip(stream, sent.as_bytes()), sent.as_bytes());
        }
    }

    /// With every stream taken, one more waits until one ends.
    #[test]
    fn one_more_stream_waits_until_one_ends() {
        let (port, _) = stub(echo);
        let far = Far::new();
        let mut held = far.take(ALL, port, ANY);
        let next = far.wait(port, ANY);
        assert!(next.waits());
        drop(held.pop());
        let mut next = next.get().expect("a stream");
        assert_eq!(round_trip(&mut next, b"next"), b"next");
        assert_eq!(far.reached(), POOLS);
    }

    /// A stream closed here keeps its place until its server lets go of it,
    /// which counts it until then: another isn't refused for it.
    #[test]
    fn a_closed_stream_keeps_its_place_until_its_server_lets_go() {
        let played = Played::new();
        let _held: Vec<_> = (1..wire::TCP_STREAMS_LIMIT)
            .map(|n| played.stream(&format!("s{n}")))
            .collect();
        let closing = played.stream("s0");
        let pool = closing.0.pool.clone();
        drop(closing);
        assert_eq!(heard(&played.far, "tcp_close"), wire::tcp_close("s0"));
        assert!(!pool.reserve(ANY), "its server still counts it");
        played.say(&wire::tcp_closed("s0", wire::TCP_CLOSED));
        wait_for("its place is free", || pool.reserve(ANY));
    }

    /// Whoever waits gives up in time, saying why; so does one more than may
    /// wait for its address, at once, while another address's still waits.
    #[test]
    fn waiting_for_a_stream_is_bounded_in_time_and_in_how_many_wait() {
        let (port, _) = stub(echo);
        let turn = Duration::from_millis(1500);
        let limits = Limits {
            turn,
            waiting: 2,
            ..LIMITS
        };
        let far = Far::with(limits, None);
        let _held = far.take(ALL, port, 1);
        let asked = Instant::now();
        let waiting = [far.wait(port, 1), far.wait(port, 1), far.wait(port, 2)];
        assert_eq!(
            far.open_for(port, 1, &|| false).err(),
            Some(NoStream::Busy(
                "2 more already wait for a stream to that machine".into()
            ))
        );
        for one in waiting {
            assert_eq!(
                one.get().err(),
                Some(NoStream::Busy(
                    "the 128 streams to that machine stayed taken for 1.5s".into()
                ))
            );
        }
        assert!(asked.elapsed() >= turn, "after {:?}", asked.elapsed());
        assert_eq!(far.waiting(), 0);
    }

    /// A stream that ends goes to the address with the fewest of those that
    /// wait, whoever came first; among one address's, to the first to come.
    #[test]
    fn a_busy_address_never_starves_the_others() {
        let (port, _) = stub(echo);
        let far = Far::new();
        let mut held = far.take(ALL, port, 1);
        let busy = [far.wait(port, 1), far.wait(port, 1)];
        // 2 has none, then 3 has none and 2 has one, then 2 has the fewest.
        let others = [far.wait(port, 2), far.wait(port, 3), far.wait(port, 2)];
        let order: Vec<&Asking> = others.iter().chain(&busy).collect();
        let mut got = Vec::new();
        for (at, one) in order.iter().enumerate() {
            held.pop();
            got.push(one.get().expect("a stream"));
            assert!(order[at + 1..].iter().all(|later| later.waits()), "{at}");
        }
    }

    /// Whoever leaves while waiting gives its turn up to the next; while the
    /// machine is reached or its server doesn't answer, it goes at once, and
    /// the connection serves the others.
    #[test]
    fn whoever_leaves_frees_its_turn() {
        let (port, _) = stub(echo);
        let far = Far::new();
        let mut held = far.take(ALL, port, 1);
        let (leaves, next) = (far.wait(port, 1), far.wait(port, 1));
        let early = far.wait(port, 2);
        early.left.store(true, Ordering::SeqCst);
        assert_eq!(early.get().err(), Some(NoStream::Gone));
        assert_eq!(far.waiting(), 2);
        // Just as its turn comes.
        leaves.left.store(true, Ordering::SeqCst);
        held.pop();
        next.get().expect("a stream");
        assert_eq!(leaves.get().err(), Some(NoStream::Gone));

        // Its server never answers.
        let deaf = nobody();
        let answer = Duration::from_secs(5);
        let far = Far::with(Limits { answer, ..LIMITS }, Some(deaf));
        let mut held = far.open(port).expect("a stream");
        let looked = AtomicU64::new(0);
        let left = || looked.fetch_add(1, Ordering::SeqCst) > 0;
        let gone = far.open_for(deaf, ANY, &left);
        assert_eq!(gone.err(), Some(NoStream::Gone));
        far.open(port).expect("a stream");
        assert_eq!(far.reached(), 1);
        assert_eq!(round_trip(&mut held, b"held"), b"held");

        // Its machine is still being reached.
        let pools = Arc::new(Pools::of("far"));
        let (reaching, reached) = mpsc::channel::<()>();
        let (sent, got) = mpsc::channel();
        let opening = pools.clone();
        std::thread::spawn(move || {
            let _ = sent.send(opening.open(port, ANY, &|| true, move || {
                let _ = reached.recv();
                Err(NoStream::Unknown)
            }));
        });
        let gone = got.recv_timeout(Duration::from_secs(5));
        assert_eq!(gone.expect("it left").err(), Some(NoStream::Gone));
        let pool = pools.turns.lock().unwrap().pools.as_ref().unwrap()[0].clone();
        assert!(pool.state.lock().unwrap().places.is_empty());
        drop(reaching);
    }

    /// The machine let go of ends its streams and whoever waits, for a
    /// place or for its connection, at once; none opens after.
    #[test]
    fn a_machine_let_go_ends_its_streams_and_whoever_waits() {
        let (port, _) = stub(echo);
        let far = Far::new();
        let mut held = far.take(ALL, port, ANY);
        let waiting = [far.wait(port, 1), far.wait(port, 2)];
        far.pools.close();
        let let_go = NoStream::OutOfReach(LET_GO.into());
        for one in waiting {
            assert_eq!(one.get().err(), Some(let_go.clone()));
        }
        assert_eq!(rest(&mut held[0]), (Vec::new(), Err(LET_GO.into())));
        assert!(write_fails(&mut held[0]));
        assert_eq!(far.open(port).err(), Some(let_go.clone()));

        // Reached only after it was let go: closed, and nothing asked.
        let pools = Arc::new(Pools::of("far"));
        let (go_on, reached) = mpsc::channel::<()>();
        let (ours, theirs) = pair();
        let ours = Mutex::new(Some(ours));
        let opening = {
            let pools = pools.clone();
            std::thread::spawn(move || {
                pools.open(port, ANY, &|| false, move || {
                    let _ = reached.recv();
                    Ok((ours.lock().unwrap().take().unwrap(), tcp_hello()))
                })
            })
        };
        wait_for("it is being reached", || {
            let turns = pools.turns.lock().unwrap();
            turns.pools.as_ref().unwrap().len() == 1
        });
        pools.close();
        assert_eq!(opening.join().unwrap().err(), Some(let_go));
        go_on.send(()).unwrap();
        assert!(theirs.incoming().recv_blocking().is_err(), "it was asked");
    }

    /// The hub ends a machine's streams once it leaves the list, and
    /// everyone's once it stops.
    #[test]
    fn a_machine_out_of_the_list_or_the_hub_stopped_ends_the_streams() {
        let (port, _) = stub(echo);
        let dir = std::env::temp_dir().join(format!("gsh-none-{}", std::process::id()));
        // Not a tailnet address: never dialed.
        let entry = json!({"name": "box", "host": "127.0.0.1", "port": 1,
            "fingerprint": "tailscale://box"});
        let hub = Hub::start(Paths::in_dir(&dir), "test".into(), &[]);
        for stop in [false, true] {
            hub.set_machines(std::slice::from_ref(&entry));
            let link = hub.link("tailscale://box").unwrap();
            let reach = || Ok((far_end(None).0, tcp_hello()));
            let mut stream = link.pools.open(port, ANY, &|| false, reach).unwrap();
            if stop {
                hub.stop();
            } else {
                hub.set_machines(&[]);
            }
            assert_eq!(rest(&mut stream), (Vec::new(), Err(LET_GO.into())));
            let after = hub.open_stream("tailscale://box", port, ANY, &|| false);
            assert_eq!(after.err(), Some(NoStream::Unknown));
        }
    }

    /// Only another machine the hub reaches has streams: this one, one not in
    /// the list and one only paired are told apart from each other.
    #[test]
    fn a_machine_the_hub_does_not_reach_says_which_way() {
        let dir = std::env::temp_dir().join(format!("gsh-few-{}", std::process::id()));
        let paired = json!({"name": "mac", "host": "10.0.0.2", "port": 47470,
            "fingerprint": "SHA256:abc"});
        let hub = Hub::start(Paths::in_dir(&dir), "test".into(), &[paired]);
        let why = |machine: &str| hub.open_stream(machine, 5173, ANY, &|| false).err();
        assert_eq!(why("SHA256:abc"), Some(NoStream::Paired));
        assert_eq!(why("SHA256:other"), Some(NoStream::Unknown));
        assert_eq!(why("ssh://me@box"), Some(NoStream::Unknown));
        assert_eq!(why(THIS), Some(NoStream::Unknown));
        hub.set_machines(&[]);
        assert_eq!(why("SHA256:abc"), Some(NoStream::Unknown));
        hub.stop();
    }

    /// Through the hub, over a machine's socket: one of its own ports and one
    /// nobody answers on are told apart; streams full of data nobody reads
    /// leave the hub's usual connection to it answering; one too old, as last
    /// connected, isn't reached at all.
    #[test]
    fn the_hub_opens_a_machines_ports_apart_from_its_usual_connection() {
        let machine = Machine::start("hub");
        let hub = machine.hub("test");
        let open = |port| hub.open_stream("box", port, ANY, &|| false);
        let refused = NoStream::OwnPort {
            code: "phone-access".into(),
            why: "port 1 can't be opened: it is phone access's".into(),
        };
        assert_eq!(open(OWN).err(), Some(refused));
        assert_eq!(open(nobody()).err(), Some(NoStream::NoAnswer));

        let (flooding, _) = stub(flood);
        let mut behind: Vec<_> = (0..8).map(|_| open(flooding).expect("a stream")).collect();
        for stream in &mut behind {
            stream.write_all(b"ours").unwrap();
        }
        wait_for("their windows filled", || behind.iter().all(full));
        assert_eq!(hub.browse("box", "").expect("an answer")["type"], "folder");
        // This machine's, its usual one and the streams'.
        assert_eq!(machine.reached.load(Ordering::SeqCst), 3);

        let link = hub.link("box").unwrap();
        link.connection.lock().unwrap().as_mut().unwrap().tcp = false;
        assert_eq!(open(flooding).err(), Some(NoStream::TooOld));
        assert_eq!(machine.reached.load(Ordering::SeqCst), 3);
        hub.stop();
    }

    /// A machine of the list whose server turns out to be this one has no
    /// streams, though the hub didn't know yet.
    #[test]
    fn this_machine_under_another_address_has_no_streams() {
        let machine = Machine::start("self");
        let hub = machine.hub("far");
        let (port, _) = stub(echo);
        let refused = hub.open_stream("box", port, ANY, &|| false);
        assert_eq!(refused.err(), Some(NoStream::Unknown));
        hub.stop();
    }

    /// A server too old to open ports is asked nothing and keeps no
    /// connection; a machine that can't be reached is tried twice, and says
    /// why.
    #[test]
    fn a_server_too_old_and_a_machine_out_of_reach_are_told_apart() {
        let pools = Arc::new(Pools::of("far"));
        let none = || {
            let turns = pools.turns.lock().unwrap();
            turns.pools.as_ref().unwrap().is_empty()
        };
        let (ours, old) = pair();
        let ours = Mutex::new(Some(ours));
        let refused = pools.open(5173, ANY, &|| false, move || {
            let ours = ours.lock().unwrap().take().unwrap();
            Ok((ours, json!({"type": "hello", "version": 1})))
        });
        assert_eq!(refused.err(), Some(NoStream::TooOld));
        assert!(old.incoming().recv_blocking().is_err(), "it was asked");
        wait_for("its connection is forgotten", none);

        let tries = Arc::new(AtomicU64::new(0));
        let tried = tries.clone();
        let why = || NoStream::OutOfReach("ssh: no route".into());
        let refused = pools.open(5173, ANY, &|| false, move || {
            tried.fetch_add(1, Ordering::SeqCst);
            Err(why())
        });
        assert_eq!(refused.err(), Some(why()));
        assert_eq!(tries.load(Ordering::SeqCst), 2);
    }

    /// Reaching a machine's server that fails once is tried again before
    /// any stream waiting for that connection fails: all of them open.
    #[test]
    fn a_failed_reach_is_tried_again_before_its_streams_fail() {
        let (port, _) = stub(echo);
        let pools = Arc::new(Pools::of("far"));
        let tries = Arc::new(AtomicU64::new(0));
        let (fail, failing) = mpsc::channel::<()>();
        let failing = Arc::new(Mutex::new(failing));
        let openings: Vec<_> = (0..3)
            .map(|_| {
                let (pools, tries, failing) = (pools.clone(), tries.clone(), failing.clone());
                std::thread::spawn(move || {
                    pools.open(port, ANY, &|| false, move || {
                        if tries.fetch_add(1, Ordering::SeqCst) == 0 {
                            let _ = failing.lock().unwrap().recv();
                            return Err(NoStream::OutOfReach("ssh: connection reset".into()));
                        }
                        Ok((far_end(None).0, tcp_hello()))
                    })
                })
            })
            .collect();
        wait_for("all three wait for it", || {
            let turns = pools.turns.lock().unwrap();
            let pools = turns.pools.as_ref().unwrap();
            let places = |pool: &Arc<Pool>| pool.state.lock().unwrap().places.len();
            pools.iter().map(places).sum::<usize>() == 3
        });
        fail.send(()).unwrap();
        for opening in openings {
            let mut stream = opening.join().unwrap().expect("a stream");
            assert_eq!(round_trip(&mut stream, b"again"), b"again");
        }
        assert_eq!(tries.load(Ordering::SeqCst), 2);
    }

    /// A stream whose reader stops reading only waits for it, a window at
    /// most, never cut: another stream on the same connection goes on as if
    /// nothing happened, and the slow one goes on, far past its window, once
    /// read; letting it go closes its port.
    #[test]
    fn a_slow_reader_holds_back_only_its_own_stream() {
        let (flooding, flood_ended) = stub(flood);
        let (echoing, _) = stub(echo);
        let far = Far::new();
        let mut behind = far.open(flooding).expect("a stream");
        behind.write_all(b"ours").unwrap();
        let mut other = far.open(echoing).expect("a stream");
        wait_for("its window filled", || full(&behind));
        assert_eq!(round_trip(&mut other, b"still here"), b"still here");
        assert_eq!(far.reached(), 1);
        assert_eq!(flood_ended.load(Ordering::SeqCst), 0, "cut while waiting");
        let mut all = vec![0u8; 8 * wire::TCP_WINDOW];
        behind.read_exact(&mut all).unwrap();
        assert!(all.iter().all(|byte| *byte == 7), "not the port's bytes");
        assert_eq!(round_trip(&mut other, b"and on"), b"and on");
        drop(behind);
        wait_for("the slow stream closed at its port", || {
            flood_ended.load(Ordering::SeqCst) == 1
        });
    }

    /// A server that breaks a stream's window (data beyond it, or an
    /// acknowledgement of more than was sent) ends that stream: it is told
    /// to close it, the reader gets what came within the window and then
    /// why, and writes fail; the connection's other streams go on.
    #[test]
    fn a_server_breaking_a_streams_window_ends_the_stream() {
        for (overrun, why) in [(true, wire::TCP_OVERRUN), (false, wire::TCP_OVERACK)] {
            let played = Played::new();
            let mut other = played.stream("s0");
            let mut stream = played.stream("s1");
            if overrun {
                for _ in 0..wire::TCP_WINDOW / wire::TCP_CHUNK {
                    played.say(&wire::tcp_data("s1", &[1u8; wire::TCP_CHUNK]));
                }
                // Dropped from the first beyond it on.
                for _ in 0..100 {
                    played.say(&wire::tcp_data("s1", b"!"));
                }
            } else {
                stream.write_all(b"hi").unwrap();
                played.say(&wire::tcp_ack("s1", 3));
            }
            assert_eq!(heard(&played.far, "tcp_close"), wire::tcp_close("s1"));
            let (read, end) = rest(&mut stream);
            assert_eq!(end, Err(why.into()));
            let within = if overrun { wire::TCP_WINDOW } else { 0 };
            assert_eq!(read.len(), within);
            assert!(write_fails(&mut stream));
            played.say(&wire::tcp_data("s0", b"on"));
            assert_eq!(other.read(&mut [0; 8]).unwrap(), 2);
        }
    }

    /// What a server says of a stream that isn't open is dropped, and the
    /// others go on.
    #[test]
    fn what_a_server_says_of_an_unknown_stream_is_dropped() {
        let played = Played::new();
        let mut stream = played.stream("s1");
        for n in 0..100 {
            let name = format!("no{n}");
            played.say(&wire::tcp_data(&name, b"for nobody"));
            played.say(&wire::tcp_ack(&name, 1));
            played.say(&wire::tcp_closed(&name, "x"));
            played.say(&json!({"type": "error", "stream": name, "message": "no such stream"}));
        }
        played.say(&wire::tcp_data("s1", b"mine"));
        assert_eq!(stream.read(&mut [0; 8]).unwrap(), 4);
        let pool = stream.0.pool.state.lock().unwrap();
        assert_eq!((pool.places.len(), pool.leaving.len()), (1, 0));
    }

    /// A stream message that isn't as the relay says it ends its connection:
    /// its streams read what came first, then why, never past a hole in it.
    #[test]
    fn a_malformed_stream_message_ends_its_connection() {
        for malformed in [
            json!({"type": "tcp_data", "stream": "s1", "data": "%%"}),
            json!({"type": "tcp_data", "data": "aGk="}),
            json!({"type": "tcp_ack", "stream": "s1", "bytes": -1}),
            json!({"type": "tcp_closed", "reason": "closed"}),
            json!({"type": "tcp_opened", "id": "open-9"}),
            json!({"type": "tcp_what", "stream": "s1"}),
            // Nobody asked for it, and named as one open.
            wire::tcp_opened("open-9", "s2"),
            wire::tcp_opened("open-9", "s1"),
        ] {
            let played = Played::new();
            let mut stream = played.stream("s1");
            played.say(&wire::tcp_data("s1", b"first"));
            played.say(&malformed);
            // Read as sound, it would end so instead.
            played.say(&wire::tcp_closed("s1", wire::TCP_PORT_CLOSED));
            let ended = (b"first".to_vec(), Err(MALFORMED.to_string()));
            assert_eq!(rest(&mut stream), ended, "{malformed}");
            wait_for("its connection closed", || {
                played.far.incoming().is_closed()
            });
            // The next is reached again, over another connection.
            let (port, _) = stub(echo);
            let reach = || Ok((far_end(None).0, tcp_hello()));
            let next = played.pools.open(port, ANY, &|| false, reach);
            assert_eq!(round_trip(&mut next.unwrap(), b"next"), b"next");
        }
        let long = "x".repeat(ID_LIMIT + 1);
        let named = Played::new().open(|id| wire::tcp_opened(id, &long));
        assert_eq!(named.err(), Some(NoStream::OutOfReach(MALFORMED.into())));
    }

    /// However long a server's reasons, little of them is kept.
    #[test]
    fn an_endless_reason_is_cut() {
        let endless = "é".repeat(1024 * 1024);
        let cut = "é".repeat(SAID);
        let played = Played::new();
        let refused = |own: Option<&str>| {
            played.open(|id| {
                let mut error = json!({"type": "error", "id": id, "message": endless});
                if let Some(own) = own {
                    error["ownPort"] = json!(own);
                }
                error
            })
        };
        assert!(refused(None).err() == Some(NoStream::Refused(cut.clone())));
        let own = NoStream::OwnPort {
            code: cut.clone(),
            why: cut.clone(),
        };
        assert!(refused(Some(&endless)).err() == Some(own));
        let mut stream = played.stream("s1");
        played.say(&wire::tcp_closed("s1", &endless));
        assert!(rest(&mut stream) == (Vec::new(), Err(cut)));
    }

    /// A machine's connection lost mid-stream ends its streams with an
    /// error, and the next stream reaches the machine again.
    #[test]
    fn a_lost_connection_ends_its_streams_and_the_next_reaches_again() {
        let (port, ended) = stub(echo);
        let far = Far::new();
        let mut first = far.open(port).expect("a stream");
        assert_eq!(round_trip(&mut first, b"one"), b"one");
        far.ends.lock().unwrap()[0].finish();
        assert_eq!(rest(&mut first), (Vec::new(), Err(LOST.into())));
        assert!(write_fails(&mut first));
        wait_for("the far port's connection ended", || {
            ended.load(Ordering::SeqCst) == 1
        });
        wait_for("the lost connection let go", || far.pools().is_empty());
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
        let far = Far::with(Limits { idle, ..LIMITS }, None);
        let mut held = far.open(port).expect("a stream");
        std::thread::sleep(idle * 3);
        assert_eq!(round_trip(&mut held, b"held"), b"held");
        let let_go = Instant::now();
        drop(held);
        let end = far.ends.lock().unwrap()[0].clone();
        wait_for("the idle connection closed", || {
            end.incoming().is_closed() && far.pools().is_empty()
        });
        assert!(let_go.elapsed() >= idle, "{:?}", let_go.elapsed());
        let mut next = far.open(port).expect("a stream");
        assert_eq!(round_trip(&mut next, b"next"), b"next");
        assert_eq!(far.reached(), 2);
    }

    /// A stream its server ends for a fault (anything but its port
    /// closing it, or being asked to close) reads what came first, then an
    /// error saying why, never a clean end; one whose port closed it reads
    /// what came, then 0.
    #[test]
    fn a_stream_that_fails_there_reads_as_an_error_not_an_end() {
        for (reason, fault) in [
            ("the port is not reading", true),
            ("could not read it: Connection reset by peer", true),
            ("the server stopped", true),
            (wire::TCP_PORT_CLOSED, false),
            (wire::TCP_PORT_CLOSED_EARLY, false),
        ] {
            let played = Played::new();
            let mut stream = played.stream("s1");
            played.say(&wire::tcp_data("s1", b"partial"));
            played.say(&wire::tcp_closed("s1", reason));
            let inbox = stream.0.inbox.clone();
            wait_for("its end came", || inbox.ended());
            let end = if fault { Err(reason.into()) } else { Ok(()) };
            assert_eq!(rest(&mut stream), (b"partial".to_vec(), end));
            assert!(write_fails(&mut stream));
        }
    }

    /// A server refuses what crosses with a stream's end, before it says that
    /// end: the stream ends as it then says, not for the refusal.
    #[test]
    fn a_refusal_that_crosses_with_a_streams_end_is_not_its_end() {
        let played = Played::new();
        let mut stream = played.stream("s1");
        played.say(&wire::tcp_data("s1", b"whole"));
        let crossed = wire::error(&wire::tcp_ack("s1", 5), "there is no such stream");
        assert_eq!(crossed["stream"], "s1");
        played.say(&crossed);
        played.say(&wire::tcp_closed("s1", wire::TCP_PORT_CLOSED));
        assert_eq!(rest(&mut stream), (b"whole".to_vec(), Ok(())));
    }

    /// A connection whose server doesn't answer a `tcp_open` in time
    /// takes no new stream: the next is opened on another connection; the
    /// streams it has go on, and it closes once they end.
    #[test]
    fn a_connection_that_leaves_a_stream_unanswered_takes_no_more_and_closes_once_done() {
        let (port, _) = stub(echo);
        let deaf = nobody();
        let answer = Duration::from_millis(300);
        let far = Far::with(Limits { answer, ..LIMITS }, Some(deaf));
        let mut held = far.open(port).expect("a stream");
        assert_eq!(
            far.open(deaf).err(),
            Some(NoStream::OutOfReach(UNANSWERED.into()))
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
        assert_eq!(far.pools().len(), 1);
    }

    /// Connections whose server left a `tcp_open` unanswered never keep the
    /// machine from being reached, with streams still on them; past
    /// [`BROKEN`] of those, the oldest closes.
    #[test]
    fn connections_left_unanswered_never_hold_the_machine_back() {
        let (port, _) = stub(echo);
        let deaf = nobody();
        let limits = Limits {
            answer: Duration::from_secs(1),
            turn: Duration::from_millis(1500),
            ..LIMITS
        };
        let far = Far::with(limits, Some(deaf));
        let mut held = Vec::new();
        let leave_one = |held: &mut Vec<RemoteStream>| {
            held.push(far.open(port).expect("a stream"));
            let unanswered = NoStream::OutOfReach(UNANSWERED.into());
            assert_eq!(far.open(deaf).err(), Some(unanswered));
        };
        for _ in 0..BROKEN {
            leave_one(&mut held);
        }
        for stream in &mut held {
            assert_eq!(round_trip(stream, b"held"), b"held");
        }
        leave_one(&mut held);
        assert_eq!(rest(&mut held[0]), (Vec::new(), Err(LOST.into())));
        for stream in &mut held[1..] {
            assert_eq!(round_trip(stream, b"held"), b"held");
        }
        // Every place of the usual ones, besides.
        let mut all = far.take(ALL, port, ANY);
        assert_eq!(round_trip(&mut all[0], b"all"), b"all");
    }

    /// Several left unanswered at once, before any was let go of, still leave
    /// only the newest [`BROKEN`]: one look closes every one past them.
    #[test]
    fn of_many_connections_unanswered_at_once_only_the_newest_stay() {
        const OLDER: usize = 3;
        let (port, _) = stub(echo);
        let far = Far::new();
        let mut held = Vec::new();
        for _ in 0..OLDER + BROKEN {
            held.push(far.open(port).expect("a stream"));
            // As its server leaving a `tcp_open` unanswered does; its own look
            // comes later, here the only one.
            let newest = far.pools().pop().unwrap();
            newest.state.lock().unwrap().broken = true;
        }
        assert_eq!(far.pools().len(), OLDER + BROKEN);
        far.pools.shed();
        assert_eq!(far.pools().len(), BROKEN);
        for stream in &mut held[..OLDER] {
            assert_eq!(rest(stream), (Vec::new(), Err(LOST.into())));
        }
        for stream in &mut held[OLDER..] {
            assert_eq!(round_trip(stream, b"held"), b"held");
        }
    }

    /// A connection left unanswered waits for the streams closed on it to end
    /// at its server, which still has what they were sent.
    #[test]
    fn a_connection_left_unanswered_waits_for_the_streams_leaving_it() {
        let limits = Limits {
            answer: Duration::from_millis(100),
            ..LIMITS
        };
        let played = Played::with(limits);
        let mut stream = played.stream("s1");
        stream.write_all(b"the last bytes").unwrap();
        let unanswered = played.open(|_| json!({"type": "nothing"}));
        assert_eq!(
            unanswered.err(),
            Some(NoStream::OutOfReach(UNANSWERED.into()))
        );
        drop(stream);
        assert_eq!(heard(&played.far, "tcp_close"), wire::tcp_close("s1"));
        // Longer than it took to close before.
        std::thread::sleep(Duration::from_millis(500));
        assert!(!played.far.incoming().is_closed(), "closed on its stream");
        played.say(&wire::tcp_closed("s1", wire::TCP_CLOSED));
        wait_for("its connection closed", || {
            played.far.incoming().is_closed()
        });
    }

    /// Nobody there is told by its field, never by what the message says.
    #[test]
    fn nobody_on_a_port_is_told_by_a_field_not_the_text() {
        let played = Played::new();
        let said = "nothing answers on port 5173 of this machine";
        let refused = played.open(|id| json!({"type": "error", "id": id, "message": said}));
        assert_eq!(refused.err(), Some(NoStream::Refused(said.into())));
        let refused = played.open(|id| wire::tcp_no_answer(id, "nadie responde"));
        assert_eq!(refused.err(), Some(NoStream::NoAnswer));
    }

    /// The log names the machine that couldn't be reached, on one line.
    #[test]
    fn the_log_names_the_machine_out_of_reach() {
        let pools = Pools::of("ssh://me@box\n");
        assert_eq!(
            pools.trying_again("ssh: no route\nto host"),
            "hub: could not reach ssh://me@box\\n for streams, trying again: \
             ssh: no route\\nto host"
        );
    }
}
