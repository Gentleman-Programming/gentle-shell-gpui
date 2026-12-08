//! A relay terminal owns a connection separate from the machine's agent follower.

use std::cell::Cell;

use anyhow::{Context as _, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use pi_rpc::remote::{Connection, plain};
use serde::Deserialize;
use serde_json::{Value, json};

use super::SavedMachine;
use super::machines::{on_own_thread, reach};

#[cfg(test)]
#[derive(Default)]
pub(crate) struct TestTerminalConnections(pub std::collections::VecDeque<(Connection, Value)>);

#[cfg(test)]
impl gpui_kit::Global for TestTerminalConnections {}

const MAX_ID: usize = 256;
const MAX_CWD: usize = 4096;
const MAX_OUTPUT: usize = 4096;
const MAX_INPUT: usize = 16 * 1024;

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct TerminalInfo {
    pub terminal: String,
    pub cwd: String,
}

pub(crate) enum StartTerminal {
    Open { rows: u16, cols: u16 },
    Attach(String),
}

#[derive(Debug)]
pub(crate) enum TerminalRecord {
    Output(Vec<u8>),
    Ended,
    Refused(String),
}

pub(crate) struct RelayTerminal {
    connection: Connection,
    id: String,
    serial: Cell<u64>,
    close: Cell<Option<u64>>,
    size: Cell<Option<(u16, u16)>>,
}

impl RelayTerminal {
    #[cfg(test)]
    pub(crate) fn for_test(connection: Connection, id: &str) -> Self {
        Self {
            connection,
            id: id.into(),
            serial: Cell::new(0),
            close: Cell::new(None),
            size: Cell::new(None),
        }
    }

    pub(crate) fn id(&self) -> &str {
        &self.id
    }

    pub(crate) fn incoming(&self) -> async_channel::Receiver<Value> {
        self.connection.incoming()
    }

    pub(crate) fn closing(&self) -> bool {
        self.close.get().is_some()
    }

    fn send(&self, mut message: Value) -> Result<u64> {
        let serial = self.serial.get() + 1;
        message["id"] = json!(serial.to_string());
        message["terminal"] = json!(self.id);
        self.connection.send(&message)?;
        self.serial.set(serial);
        Ok(serial)
    }

    pub(crate) fn input(&self, bytes: &[u8]) -> Result<()> {
        if !self.closing() {
            for chunk in bytes.chunks(MAX_INPUT) {
                self.send(json!({"type": "terminal_input", "data": STANDARD.encode(chunk)}))?;
            }
        }
        Ok(())
    }

    pub(crate) fn resize(&self, rows: u16, cols: u16) -> Result<()> {
        if !self.closing() && self.size.get() != Some((rows, cols)) {
            self.send(json!({"type": "terminal_resize", "rows": rows, "cols": cols}))?;
            self.size.set(Some((rows, cols)));
        }
        Ok(())
    }

    pub(crate) fn end(&self) -> Result<()> {
        if !self.closing() {
            self.close
                .set(Some(self.send(json!({"type": "terminal_close"}))?));
        }
        Ok(())
    }

    pub(crate) fn record(&self, message: &Value) -> Result<Option<TerminalRecord>> {
        let for_terminal = message["terminal"].as_str() == Some(&self.id);
        let id = message["id"].as_str().and_then(|id| {
            let serial: u64 = id.parse().ok()?;
            (serial != 0 && serial <= self.serial.get() && id == serial.to_string())
                .then_some(serial)
        });
        Ok(match message["type"].as_str() {
            Some("terminal_output") if for_terminal && message.get("id").is_none() => {
                let encoded = message["data"]
                    .as_str()
                    .context("missing terminal output")?;
                ensure!(
                    encoded.len() <= MAX_OUTPUT.div_ceil(3) * 4,
                    "terminal output record too large"
                );
                let bytes = STANDARD.decode(encoded)?;
                ensure!(
                    bytes.len() <= MAX_OUTPUT,
                    "terminal output record too large"
                );
                Some(TerminalRecord::Output(bytes))
            }
            Some("terminal_exit") if for_terminal && message.get("id").is_none() => {
                Some(TerminalRecord::Ended)
            }
            Some("terminal_closed") if for_terminal && id.is_some() && id == self.close.get() => {
                Some(TerminalRecord::Ended)
            }
            Some("error")
                if id.is_some() && (for_terminal || message.get("terminal").is_none()) =>
            {
                if id == self.close.get() {
                    self.close.set(None);
                }
                Some(TerminalRecord::Refused(error(message)?))
            }
            _ => None,
        })
    }
}

/// The saved target dictates SSH or tailnet; the new connection must also
/// advertise the capability before receiving *any* terminal request.
async fn connect(target: SavedMachine, unavailable: String) -> Result<Connection> {
    ensure!(
        target.ssh().is_some() || target.tailnet().is_some(),
        "{unavailable}"
    );
    let (connection, hello) = on_own_thread(move || reach(&target, None)).await?;
    eligible(connection, &hello, &unavailable)
}

fn eligible(connection: Connection, hello: &Value, unavailable: &str) -> Result<Connection> {
    plain::check_hello(hello)?;
    ensure!(plain::supports_terminal_sessions(hello), "{unavailable}");
    Ok(connection)
}

// One-shot requests own their receiver; they never read
// from the machine follower or an attached pane's connection.
async fn connect_for_request(
    target: SavedMachine,
    unavailable: String,
    _cx: &mut gpui_kit::AsyncApp,
) -> Result<Connection> {
    #[cfg(test)]
    if let Some((connection, hello)) = _cx.update(|cx| {
        if cx.has_global::<TestTerminalConnections>() {
            cx.global_mut::<TestTerminalConnections>().0.pop_front()
        } else {
            None
        }
    }) {
        return eligible(connection, &hello, &unavailable);
    }
    connect(target, unavailable).await
}

pub(super) async fn list_terminals(
    target: SavedMachine,
    unavailable: String,
    cx: &mut gpui_kit::AsyncApp,
) -> Result<Vec<TerminalInfo>> {
    let connection = connect_for_request(target, unavailable, cx).await?;
    let reply = request(
        &connection,
        json!({"type": "terminal_list", "id": "list"}),
        "terminals",
    )
    .await?;
    let terminals: Vec<TerminalInfo> = serde_json::from_value(reply["terminals"].clone())?;
    for terminal in &terminals {
        ensure!(
            valid_id(&terminal.terminal) && terminal.cwd.len() <= MAX_CWD,
            "invalid terminal listing"
        );
    }
    Ok(terminals)
}

pub(super) async fn close_terminal(
    target: SavedMachine,
    id: &str,
    unavailable: String,
    cx: &mut gpui_kit::AsyncApp,
) -> Result<()> {
    ensure!(valid_id(id), "invalid terminal id");
    let connection = connect_for_request(target, unavailable, cx).await?;
    let reply = request(
        &connection,
        json!({"type": "terminal_close", "id": "close", "terminal": id}),
        "terminal_closed",
    )
    .await?;
    ensure!(
        reply["terminal"] == id,
        "the relay closed a different terminal"
    );
    Ok(())
}

pub(crate) async fn start_terminal(
    target: SavedMachine,
    start: StartTerminal,
    unavailable: String,
    cx: &mut gpui_kit::AsyncApp,
) -> Result<RelayTerminal> {
    start_on(connect_for_request(target, unavailable, cx).await?, start).await
}

async fn start_on(connection: Connection, start: StartTerminal) -> Result<RelayTerminal> {
    let (message, answer, size) = match &start {
        StartTerminal::Open { rows, cols } => (
            json!({"type": "terminal_open", "id": "open", "cwd": "~", "rows": rows, "cols": cols}),
            "terminal_opened",
            Some((*rows, *cols)),
        ),
        StartTerminal::Attach(terminal) => {
            ensure!(valid_id(terminal), "invalid terminal id");
            (
                json!({"type": "terminal_attach", "id": "attach", "terminal": terminal}),
                "terminal_attached",
                None,
            )
        }
    };
    let reply = request(&connection, message, answer).await?;
    let id = reply["terminal"]
        .as_str()
        .filter(|id| valid_id(id))
        .context("invalid terminal id")?;
    if let StartTerminal::Attach(terminal) = &start {
        ensure!(terminal == id, "the relay attached a different terminal");
    }
    Ok(RelayTerminal {
        connection,
        id: id.into(),
        serial: Cell::new(0),
        close: Cell::new(None),
        size: Cell::new(size),
    })
}

/// Read through the correlated reply, leaving all subsequent output in the
/// same queue for the terminal's reader. Unrelated machine records are ignored.
async fn request(connection: &Connection, message: Value, answer: &str) -> Result<Value> {
    let incoming = connection.incoming();
    connection.send(&message)?;
    while let Ok(reply) = incoming.recv().await {
        if reply["id"] != message["id"] {
            continue;
        }
        if reply["type"] == "error" {
            bail!("{}", error(&reply)?);
        }
        ensure!(reply["type"] == answer, "unexpected terminal response");
        return Ok(reply);
    }
    bail!("the terminal connection ended before the relay replied")
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= MAX_ID
}

fn error(message: &Value) -> Result<String> {
    Ok(message["message"]
        .as_str()
        .context("missing terminal error message")?
        .into())
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::net::{TcpListener, TcpStream};
    use std::time::Duration;

    use pi_rpc::remote::Stream;

    use super::*;

    fn pair() -> (Connection, Connection) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let desktop = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (relay, _) = listener.accept().unwrap();
        (
            Connection::plain(Stream::Tcp(desktop), "relay".into()).unwrap(),
            Connection::plain(Stream::Tcp(relay), "desktop".into()).unwrap(),
        )
    }

    fn run<T>(future: impl Future<Output = T>) -> T {
        smol::block_on(smol::future::or(future, async {
            smol::Timer::after(Duration::from_secs(5)).await;
            panic!("the terminal exchange did not complete")
        }))
    }

    #[test]
    fn relay_terminal_fresh_hello_must_explicitly_allow_terminals() {
        for capability in [
            None,
            Some(json!(false)),
            Some(json!("true")),
            Some(json!(1)),
        ] {
            let (desktop, relay) = pair();
            let mut hello = plain::hello();
            if let Some(capability) = capability {
                hello["terminalSessions"] = capability;
            }
            assert_eq!(
                eligible(desktop, &hello, "unavailable")
                    .err()
                    .unwrap()
                    .to_string(),
                "unavailable"
            );
            // Refusing the fresh connection means it gets EOF without a shell request.
            assert!(run(relay.incoming().recv()).is_err());
        }
        let (desktop, _relay) = pair();
        assert!(
            eligible(
                desktop,
                &json!({"type":"hello", "version":1, "terminalSessions":true}),
                "unavailable"
            )
            .is_ok()
        );
    }

    #[test]
    fn relay_terminal_correlates_home_open_output_and_explicit_close() {
        let (desktop, relay) = pair();
        let incoming = relay.incoming();
        let (terminal, ()) = run(smol::future::zip(
            start_on(desktop, StartTerminal::Open { rows: 24, cols: 80 }),
            async {
                assert_eq!(
                    incoming.recv().await.unwrap(),
                    json!({
                        "type":"terminal_open", "id":"open", "cwd":"~", "rows":24, "cols":80
                    })
                );
                relay
                    .send(&json!({"type":"terminal_opened", "id":"other", "terminal":"wrong"}))
                    .unwrap();
                relay
                    .send(&json!({"type":"terminal_opened", "id":"open", "terminal":"shell"}))
                    .unwrap();
                relay
                    .send(&json!({"type":"terminal_output", "terminal":"shell", "data":"AGH/"}))
                    .unwrap();
            },
        ));
        let terminal = terminal.unwrap();
        let output = run(terminal.incoming().recv()).unwrap();
        assert!(
            matches!(terminal.record(&output).unwrap(), Some(TerminalRecord::Output(data)) if data == [0, b'a', 255])
        );
        assert!(
            terminal
                .record(&json!({"type":"terminal_output", "terminal":"other", "data":"AGH/"}))
                .unwrap()
                .is_none()
        );
        assert!(
            terminal
                .record(&json!({"type":"terminal_output", "terminal":"shell", "data":"?"}))
                .is_err()
        );
        assert!(terminal.record(&json!({"type":"terminal_output", "terminal":"shell", "data":STANDARD.encode(vec![0; MAX_OUTPUT + 1])})).is_err());
        terminal.resize(32, 90).unwrap();
        assert_eq!(
            run(incoming.recv()).unwrap(),
            json!({"type":"terminal_resize", "terminal":"shell", "id":"1", "rows":32, "cols":90})
        );
        terminal.input(b"abc\x03").unwrap();
        assert_eq!(
            run(incoming.recv()).unwrap(),
            json!({"type":"terminal_input", "terminal":"shell", "id":"2", "data":"YWJjAw=="})
        );
        terminal.end().unwrap();
        assert_eq!(
            run(incoming.recv()).unwrap(),
            json!({"type":"terminal_close", "terminal":"shell", "id":"3"})
        );
        for (id, shell) in [("2", "shell"), ("3", "other")] {
            assert!(
                terminal
                    .record(&json!({"type":"terminal_closed", "terminal":shell, "id":id}))
                    .unwrap()
                    .is_none()
            );
            assert!(terminal.closing());
        }
        relay
            .send(&json!({"type":"terminal_closed", "terminal":"shell", "id":"3"}))
            .unwrap();
        let closed = run(terminal.incoming().recv()).unwrap();
        assert!(matches!(
            terminal.record(&closed).unwrap(),
            Some(TerminalRecord::Ended)
        ));
    }

    #[test]
    fn relay_terminal_attach_and_drop_only_detaches() {
        let (desktop, relay) = pair();
        let incoming = relay.incoming();
        let (terminal, ()) = run(smol::future::zip(
            start_on(desktop, StartTerminal::Attach("existing".into())),
            async {
                assert_eq!(
                    incoming.recv().await.unwrap(),
                    json!({"type":"terminal_attach", "id":"attach", "terminal":"existing"})
                );
                relay
                    .send(
                        &json!({"type":"terminal_attached", "id":"attach", "terminal":"existing"}),
                    )
                    .unwrap();
            },
        ));
        let terminal = terminal.unwrap();
        assert_eq!(terminal.id(), "existing");
        drop(terminal);
        assert!(
            run(incoming.recv()).is_err(),
            "dropping a pane must not send terminal_close"
        );
    }
}
