//! The socket to an external player: one thread that connects, hands over
//! what the player says (`gentle_core::external_player`) and sends the
//! controls, reconnecting with a growing wait. The connection is loopback
//! only and has no TLS; dropping the [`Client`] ends the thread.

use std::io::ErrorKind;
use std::net::{TcpStream, ToSocketAddrs as _};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel};
use std::time::{Duration, Instant};

use gentle_core::external_player::{Control, Message, parse};
use tungstenite::client::IntoClientRequest as _;
use tungstenite::protocol::WebSocketConfig;
use tungstenite::protocol::frame::coding::CloseCode;
use tungstenite::{Error, WebSocket};

/// The wait before the first reconnection, doubled after each failure.
const MIN_WAIT: Duration = Duration::from_secs(1);
const MAX_WAIT: Duration = Duration::from_secs(15);
/// A connection that lasted this long starts the waits over.
const STEADY: Duration = Duration::from_secs(5);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a read blocks before the controls are looked at.
const READ_SLICE: Duration = Duration::from_millis(100);
/// A state update carries the whole queue, far below this.
const MAX_MESSAGE: usize = 8 << 20;

/// What the thread reports.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// The player answered: the connection is up.
    Connected,
    Message(Message),
    /// No connection; the thread keeps trying.
    Unreachable,
    /// The player closed it on purpose (a wrong token), with its reason.
    Refused(String),
}

enum Command {
    Send(Control),
    Retry,
}

/// The running connection.
pub struct Client {
    commands: Sender<Command>,
}

impl Client {
    /// Connect to `url` (already checked by `external_player::connect_url`)
    /// and report to `events`.
    pub fn start(url: String, events: async_channel::Sender<Event>) -> std::io::Result<Self> {
        let (commands, received) = channel();
        std::thread::Builder::new()
            .name("external-player".into())
            .spawn(move || run(&url, &received, &events))?;
        Ok(Self { commands })
    }

    /// Send a control. Without a connection it is dropped: an old press is
    /// not replayed when the player comes back.
    pub fn send(&self, control: Control) {
        let _ = self.commands.send(Command::Send(control));
    }

    /// Don't wait out the rest of a reconnection pause.
    pub fn retry(&self) {
        let _ = self.commands.send(Command::Retry);
    }
}

/// Why [`serve`] returned.
enum Ended {
    /// The app dropped the client.
    Stop,
    Lost(Box<Event>),
}

fn run(url: &str, commands: &Receiver<Command>, events: &async_channel::Sender<Event>) {
    let mut wait = MIN_WAIT;
    loop {
        let started = Instant::now();
        let lost = match connect(url) {
            Some(socket) => match serve(socket, commands, events) {
                Ended::Stop => return,
                Ended::Lost(event) => {
                    if started.elapsed() >= STEADY {
                        wait = MIN_WAIT;
                    }
                    *event
                }
            },
            None => Event::Unreachable,
        };
        if events.send_blocking(lost).is_err() {
            return;
        }
        let deadline = Instant::now() + wait;
        loop {
            match commands.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(Command::Send(_)) => continue,
                Ok(Command::Retry) | Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
        wait = (wait * 2).min(MAX_WAIT);
    }
}

fn connect(url: &str) -> Option<WebSocket<TcpStream>> {
    let request = url.into_client_request().ok()?;
    let host = request.uri().host()?;
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let port = request.uri().port_u16().unwrap_or(80);
    let stream = (host, port)
        .to_socket_addrs()
        .ok()?
        .filter(|address| address.ip().is_loopback())
        .find_map(|address| TcpStream::connect_timeout(&address, CONNECT_TIMEOUT).ok())?;
    stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT)).ok()?;
    stream.set_write_timeout(Some(HANDSHAKE_TIMEOUT)).ok()?;
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE))
        .max_frame_size(Some(MAX_MESSAGE));
    let (socket, _) =
        tungstenite::client::client_with_config(request, stream, Some(config)).ok()?;
    socket.get_ref().set_read_timeout(Some(READ_SLICE)).ok()?;
    Some(socket)
}

fn serve(
    mut socket: WebSocket<TcpStream>,
    commands: &Receiver<Command>,
    events: &async_channel::Sender<Event>,
) -> Ended {
    let mut connected = false;
    let mut refused = None;
    let lost = |refused: Option<String>| {
        Ended::Lost(Box::new(refused.map_or(Event::Unreachable, Event::Refused)))
    };
    loop {
        loop {
            match commands.try_recv() {
                // Not up yet: what is pressed now is dropped.
                Ok(Command::Send(_)) if !connected => {}
                Ok(Command::Send(control)) => {
                    let message = tungstenite::Message::text(control.encode());
                    if socket.send(message).is_err() {
                        return lost(refused);
                    }
                }
                Ok(Command::Retry) => {}
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    let _ = socket.close(None);
                    let _ = socket.flush();
                    return Ended::Stop;
                }
            }
        }
        match socket.read() {
            Ok(tungstenite::Message::Text(text)) => {
                // A refusal is not a connection.
                let message = parse(&text);
                if !connected && !matches!(message, Some(Message::Refused(_))) {
                    connected = true;
                    // Pressed while connecting: dropped, before the app is
                    // told it can send.
                    while commands.try_recv().is_ok() {}
                    if events.send_blocking(Event::Connected).is_err() {
                        return Ended::Stop;
                    }
                }
                match message {
                    // The player may leave the socket open after it.
                    Some(Message::Refused(reason)) => return lost(Some(reason)),
                    Some(message) => {
                        if events.send_blocking(Event::Message(message)).is_err() {
                            return Ended::Stop;
                        }
                    }
                    None => {}
                }
            }
            Ok(tungstenite::Message::Close(Some(frame))) if frame.code == CloseCode::Policy => {
                refused = Some(frame.reason.to_string());
            }
            Ok(_) => {}
            Err(Error::Io(error))
                if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(_) => return lost(refused),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn next(events: &async_channel::Receiver<Event>) -> Event {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            match events.try_recv() {
                Ok(event) => return event,
                Err(async_channel::TryRecvError::Empty) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(error) => panic!("no event: {error}"),
            }
        }
    }

    #[test]
    fn controls_pressed_before_the_connection_is_up_are_dropped() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!(
            "ws://127.0.0.1:{}/ws",
            listener.local_addr().unwrap().port()
        );
        let (step, steps) = channel::<()>();
        let (reached, reach) = channel::<()>();
        let server = std::thread::spawn(move || {
            let stream = listener.accept().unwrap().0;
            // The handshake waits for the first press.
            reached.send(()).unwrap();
            steps.recv().unwrap();
            let mut ws = tungstenite::accept(stream).unwrap();
            // Up, but nothing said yet: the app still shows it connecting.
            reached.send(()).unwrap();
            steps.recv().unwrap();
            ws.send(tungstenite::Message::text(
                r#"{"type":"state-update","state":{"isPlaying":true}}"#,
            ))
            .unwrap();
            // Everything the player receives until the app hangs up.
            let mut received = Vec::new();
            while let Ok(tungstenite::Message::Text(text)) = ws.read() {
                received.push(text.to_string());
            }
            received
        });
        let (tx, events) = async_channel::unbounded();
        let client = Client::start(url, tx).unwrap();
        reach.recv().unwrap();
        client.send(Control::Next);
        step.send(()).unwrap();
        reach.recv().unwrap();
        client.send(Control::Previous);
        step.send(()).unwrap();
        assert_eq!(next(&events), Event::Connected);
        client.send(Control::Pause);
        std::thread::sleep(Duration::from_millis(300));
        drop(client);
        assert_eq!(server.join().unwrap(), [Control::Pause.encode()]);
    }

    #[test]
    fn a_refusal_is_reported_while_the_socket_stays_open() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!(
            "ws://127.0.0.1:{}/ws",
            listener.local_addr().unwrap().port()
        );
        let server = std::thread::spawn(move || {
            let mut ws = tungstenite::accept(listener.accept().unwrap().0).unwrap();
            ws.send(tungstenite::Message::text(
                r#"{"type":"auth","success":false,"message":"Authentication failed"}"#,
            ))
            .unwrap();
            // Open until the app hangs up.
            while ws.read().is_ok() {}
        });
        let (tx, events) = async_channel::unbounded();
        let client = Client::start(url, tx).unwrap();
        assert_eq!(
            next(&events),
            Event::Refused("Authentication failed".into())
        );
        drop(client);
        server.join().unwrap();
    }

    #[test]
    fn oversized_and_malformed_frames_only_lose_the_connection() {
        use std::io::Write as _;
        let mut huge = vec![0x81, 127];
        huge.extend_from_slice(&(9u64 << 20).to_be_bytes());
        for bytes in [huge, vec![0x81, 2, 0xff, 0xfe], vec![0xf1, 0]] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!(
                "ws://127.0.0.1:{}/ws",
                listener.local_addr().unwrap().port()
            );
            let server = std::thread::spawn(move || {
                let mut ws = tungstenite::accept(listener.accept().unwrap().0).unwrap();
                ws.get_mut().write_all(&bytes).unwrap();
                std::thread::sleep(Duration::from_millis(600));
            });
            let (tx, events) = async_channel::unbounded();
            let client = Client::start(url, tx).unwrap();
            assert_eq!(next(&events), Event::Unreachable);
            drop(client);
            server.join().unwrap();
        }
    }

    #[test]
    fn talks_to_a_player_and_comes_back_after_it_goes() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!(
            "ws://127.0.0.1:{}/ws",
            listener.local_addr().unwrap().port()
        );
        let server = std::thread::spawn(move || {
            let accept = || tungstenite::accept(listener.accept().unwrap().0).unwrap();
            let mut first = accept();
            first
                .send(tungstenite::Message::text(
                    r#"{"type":"state-update","state":{"isPlaying":true}}"#,
                ))
                .unwrap();
            let sent = first.read().unwrap().into_text().unwrap().to_string();
            drop(first);
            // Refused: a policy close and no message.
            let mut second = accept();
            second
                .close(Some(tungstenite::protocol::CloseFrame {
                    code: CloseCode::Policy,
                    reason: "Authentication failed".into(),
                }))
                .unwrap();
            while second.read().is_ok() {}
            sent
        });
        let (tx, events) = async_channel::unbounded();
        let client = Client::start(url, tx).unwrap();
        assert_eq!(next(&events), Event::Connected);
        assert!(matches!(next(&events), Event::Message(Message::State(_))));
        client.send(Control::Next);
        assert_eq!(next(&events), Event::Unreachable);
        client.retry();
        assert_eq!(
            next(&events),
            Event::Refused("Authentication failed".into())
        );
        assert_eq!(server.join().unwrap(), Control::Next.encode());
        drop(client);
    }
}
