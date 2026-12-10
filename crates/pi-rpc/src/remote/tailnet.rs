//! Reaching a headless server (`gentle-shell-server`) over Tailscale, as
//! Rex's tailnet listener: the server listens on its machine's tailnet
//! addresses and asks that machine's Tailscale who each caller is
//! (`tailscale whois`), letting in by default only the person who owns the
//! machine. This computer, on the same tailnet, connects with plain TCP:
//! WireGuard already encrypts and authenticates the link.
//!
//! An address is dialed only when it is a tailnet one ([`is_tailnet`]), so
//! a name that resolves elsewhere (MagicDNS off, a stale name) is never
//! sent the session in the clear.

use super::client::connect_any;
use super::connection::Stream;
use super::plain::greet;
use super::{Connection, Unreachable};
use anyhow::{Context as _, Result, anyhow, bail};
use serde_json::Value;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs as _};
use std::time::{Duration, Instant};

/// The port a server listens on in the tailnet unless told another.
pub const DEFAULT_PORT: u16 = 47471;

/// How long the TCP connection and the server's `hello` may take.
const DEADLINE: Duration = Duration::from_secs(15);

/// Whether `ip` is a Tailscale address: `100.64.0.0/10` or
/// `fd7a:115c:a1e0::/48`.
pub fn is_tailnet(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, ..] = ip.octets();
            a == 100 && (64..128).contains(&b)
        }
        IpAddr::V6(ip) => ip.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0],
    }
}

/// Connect to the server at `host` (a MagicDNS name or a tailnet address)
/// on `port`, with the server's `hello`.
pub fn connect(host: &str, port: u16) -> Result<(Connection, Value)> {
    connect_within(host, port, DEADLINE)
}

/// Whether a Gentle Shell server answers at `host:port` within `within`:
/// the same connection and `hello` as [`connect`], dropped at once.
pub fn answers(host: &str, port: u16, within: Duration) -> bool {
    connect_within(host, port, within).is_ok()
}

fn connect_within(host: &str, port: u16, within: Duration) -> Result<(Connection, Value)> {
    let deadline = Instant::now() + within;
    let resolved: Vec<SocketAddr> = (host, port)
        .to_socket_addrs()
        .with_context(|| {
            Unreachable(format!(
                "could not resolve {host}; is Tailscale on here, with MagicDNS?"
            ))
        })?
        .collect();
    let tailnet: Vec<SocketAddr> = resolved
        .iter()
        .copied()
        .filter(|address| is_tailnet(address.ip()))
        .collect();
    if tailnet.is_empty() {
        bail!(
            "{host} is not a tailnet address here (it resolves to {}); is Tailscale on, and is \
             it the machine's tailnet name?",
            resolved
                .iter()
                .map(|address| address.ip().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    let socket = connect_any(&tailnet, deadline)
        .with_context(|| Unreachable(format!("could not reach {host}:{port} on the tailnet")))?;
    let connection = Connection::plain(Stream::Tcp(socket), format!("tailscale://{host}:{port}"))?;
    let left = deadline.saturating_duration_since(Instant::now());
    match greet(&connection, left)? {
        Some(hello) => Ok((connection, hello)),
        None => Err(anyhow!(
            "{host}:{port} answered, but not as a gentle-shell-server"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_tailscale_ranges_count_as_tailnet() {
        for ip in ["100.64.0.1", "100.127.255.254", "fd7a:115c:a1e0::1"] {
            assert!(is_tailnet(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "100.63.255.255",
            "100.128.0.1",
            "127.0.0.1",
            "10.0.0.5",
            "::1",
            "fd7a:115c:a1e1::1",
        ] {
            assert!(!is_tailnet(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn a_name_outside_the_tailnet_is_never_dialed() {
        let error = connect("127.0.0.1", 9).err().unwrap();
        assert!(
            error.to_string().contains("is not a tailnet address"),
            "{error:#}"
        );
    }
}
