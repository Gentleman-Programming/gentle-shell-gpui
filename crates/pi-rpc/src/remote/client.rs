//! The device side: pair with a host from its link, or reach a host already
//! paired. Both pin the host key and finish with `hello`.

use super::pairing::valid_confirmation_code;
use super::tls::Handshake;
use super::{Connection, Identity, LIMITS, PROTOCOL_VERSION, PairingLink};
use anyhow::{Context as _, Result, anyhow, bail};
use rustls::pki_types::ServerName;
use serde_json::{Value, json};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs as _};
use std::time::{Duration, Instant};

/// Resolution or TCP connection failed, before the client reached a peer.
#[derive(Debug)]
pub struct Unreachable(pub(super) String);

impl std::fmt::Display for Unreachable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Pair `identity` with the host in `link` under the device name `name`,
/// spending the link's code, and return the authenticated connection with
/// the host's `hello` (a server's says what it does, as
/// [`super::plain`]'s helpers read it). While the host's owner confirms
/// this device, `show` gets the code it is to show, the one the owner sees
/// next to its name.
pub fn pair(
    link: &PairingLink,
    name: &str,
    identity: &Identity,
    show: impl FnOnce(&str),
) -> Result<(Connection, Value)> {
    let mut session = open(&link.host, link.port, &link.fingerprint, identity)?;
    session.send(&json!({"type": "pair", "code": link.code, "name": name}))?;
    let mut reply = session.receive_line()?;
    if reply["type"] == "confirming" {
        let code = reply["code"]
            .as_str()
            .filter(|code| valid_confirmation_code(code))
            .context("the host sent no code to show")?;
        show(code);
        session.extend(Instant::now() + LIMITS.confirm_lifetime + LIMITS.auth_deadline);
        reply = session.receive_line()?;
    }
    expect(&reply, "paired")?;
    hello(session)
}

/// Connect `identity` to a host it paired with, at `host`:`port`, accepting
/// it only when its key's fingerprint is `fingerprint`; the connection
/// with the host's `hello`, as [`pair`] gives it.
pub fn connect(
    host: &str,
    port: u16,
    fingerprint: &str,
    identity: &Identity,
) -> Result<(Connection, Value)> {
    hello(open(host, port, fingerprint, identity)?)
}

fn open(host: &str, port: u16, fingerprint: &str, identity: &Identity) -> Result<Handshake> {
    let deadline = Instant::now() + LIMITS.auth_deadline;
    let config = super::tls::client_config(identity.certified_key()?, fingerprint)?;
    let addresses: Vec<SocketAddr> = (host, port)
        .to_socket_addrs()
        .with_context(|| Unreachable(format!("could not resolve {host}")))?
        .collect();
    let socket = connect_any(&addresses, deadline)
        .with_context(|| Unreachable(format!("could not reach {host}:{port}")))?;
    let name = ServerName::from(socket.peer_addr()?.ip());
    let tls = rustls::ClientConnection::new(config, name)?;
    Handshake::complete(tls.into(), socket, deadline)
        .with_context(|| format!("could not open a secure connection to {host}:{port}"))
}

/// Connect to the first of `addresses` that answers by `deadline`, trying
/// each in turn with an equal share of the time left, so an address that
/// never answers can't use up the time of those after it.
pub(super) fn connect_any(addresses: &[SocketAddr], deadline: Instant) -> Result<TcpStream> {
    let mut failure = anyhow!("no address");
    for (index, address) in addresses.iter().enumerate() {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            failure = anyhow!("timed out");
            break;
        }
        let tries = u32::try_from(addresses.len() - index).unwrap_or(u32::MAX);
        let share = (left / tries).max(Duration::from_millis(1));
        match TcpStream::connect_timeout(address, share) {
            Ok(connected) => return Ok(connected),
            Err(error) => failure = error.into(),
        }
    }
    Err(failure)
}

fn hello(mut session: Handshake) -> Result<(Connection, Value)> {
    session.send(&json!({"type": "hello", "version": PROTOCOL_VERSION}))?;
    let reply = session.receive_line()?;
    expect(&reply, "hello")?;
    if reply["version"] != PROTOCOL_VERSION {
        bail!("the host speaks protocol version {}", reply["version"]);
    }
    let key = session.peer_key()?;
    Ok((session.into_connection(key, LIMITS)?, reply))
}

/// `reply` must be of type `kind`; a refusal becomes its reason.
fn expect(reply: &Value, kind: &str) -> Result<()> {
    match reply["type"].as_str() {
        Some(found) if found == kind => Ok(()),
        Some("refused") => bail!(
            "the host refused: {}",
            reply["reason"].as_str().unwrap_or("no reason given")
        ),
        _ => bail!("the host sent an unexpected reply"),
    }
}
