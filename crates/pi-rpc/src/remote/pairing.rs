//! The one-time pairing code and the link that carries it to a device, and
//! the short code a device that presented it shows while the host's owner
//! confirms it.
//!
//! The link is `gentle-shell://pair?v=1&host=<address>&port=<port>&code=<code>&fp=<fingerprint>`.
//! Every value is plain ASCII that needs no escaping: an address or host
//! name, a decimal port, a base64url code and `SHA256:` + base64url. While it
//! is valid, the link is an access token: whoever holds it can pair once.

use anyhow::{Context as _, Result, anyhow, bail};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use std::fmt;
use std::time::{Duration, SystemTime};
use subtle::ConstantTimeEq as _;

/// How long a pairing code stays valid after it is minted.
pub const CODE_LIFETIME: Duration = Duration::from_secs(10 * 60);

/// How long a device that presented the code waits for the host's owner to
/// confirm it.
pub const CONFIRM_LIFETIME: Duration = Duration::from_secs(2 * 60);

const LINK_PREFIX: &str = "gentle-shell://pair?";
const LINK_VERSION: &str = "1";

/// The code a host minted, not yet used.
pub(super) struct PendingCode {
    code: String,
    issued: SystemTime,
}

impl PendingCode {
    /// A fresh random code (128 bits, base64url) issued at `issued`.
    pub(super) fn mint(issued: SystemTime) -> Result<Self> {
        let mut bytes = [0u8; 16];
        ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut bytes)
            .map_err(|_| anyhow!("could not generate a pairing code"))?;
        Ok(Self {
            code: URL_SAFE_NO_PAD.encode(bytes),
            issued,
        })
    }

    pub(super) fn code(&self) -> &str {
        &self.code
    }

    /// Whether `presented` is this code and `now` is within its lifetime: from
    /// its issue to [`CODE_LIFETIME`] later, that instant excluded. The codes
    /// are compared in constant time.
    pub(super) fn accepts(&self, presented: &str, now: SystemTime) -> bool {
        let same: bool = self.code.as_bytes().ct_eq(presented.as_bytes()).into();
        let fresh = now
            .duration_since(self.issued)
            .is_ok_and(|age| age < CODE_LIFETIME);
        same && fresh
    }
}

/// Six random digits, as `123 456`: what a device asking to pair shows, and
/// what the host's owner checks it shows before confirming it.
pub(super) fn confirmation_code() -> Result<String> {
    let mut bytes = [0u8; 4];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut bytes)
        .map_err(|_| anyhow!("could not generate a confirmation code"))?;
    let number = u32::from_be_bytes(bytes) % 1_000_000;
    Ok(format!("{:03} {:03}", number / 1000, number % 1000))
}

/// Whether `code` reads as [`confirmation_code`] writes them.
pub(super) fn valid_confirmation_code(code: &str) -> bool {
    let bytes = code.as_bytes();
    bytes.len() == 7
        && bytes[3] == b' '
        && bytes
            .iter()
            .enumerate()
            .all(|(at, b)| at == 3 || b.is_ascii_digit())
}

/// What a device needs to pair with a host: where to reach it, the one-time
/// code, and the fingerprint of the host key to pin. Its `Debug` leaves the
/// code out.
#[derive(Clone, PartialEq, Eq)]
pub struct PairingLink {
    /// The address or host name the device dials.
    pub host: String,
    pub port: u16,
    pub code: String,
    /// The host key's [`super::Identity::fingerprint`].
    pub fingerprint: String,
}

impl fmt::Debug for PairingLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PairingLink")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("code", &"<hidden>")
            .field("fingerprint", &self.fingerprint)
            .finish()
    }
}

impl PairingLink {
    /// Parse a link [`fmt::Display`] wrote. A malformed link or another
    /// format version is an error, which never repeats the link's contents
    /// (they may carry a code).
    pub fn parse(link: &str) -> Result<Self> {
        let query = link
            .strip_prefix(LINK_PREFIX)
            .context("not a Gentle Shell pairing link")?;
        let mut fields: Vec<(&str, &str)> = Vec::new();
        for pair in query.split('&') {
            let (key, value) = pair
                .split_once('=')
                .context("malformed pairing link field")?;
            if fields.iter().any(|(seen, _)| *seen == key) {
                bail!("the pairing link repeats a field");
            }
            fields.push((key, value));
        }
        let field = |name: &str| {
            fields
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| *value)
                .with_context(|| format!("the pairing link has no {name:?}"))
        };
        let version = field("v")?;
        if version != LINK_VERSION {
            bail!("unsupported pairing link version");
        }
        if fields
            .iter()
            .any(|(key, _)| !["v", "host", "port", "code", "fp"].contains(key))
        {
            bail!("unknown pairing link field");
        }
        let host = field("host")?;
        if !valid_host(host) {
            bail!("malformed pairing link host");
        }
        let port = field("port")?
            .parse::<u16>()
            .ok()
            .filter(|port| *port != 0)
            .context("malformed pairing link port")?;
        let code = field("code")?;
        if code.is_empty() || !code.bytes().all(base64url_byte) {
            bail!("malformed pairing code");
        }
        let fingerprint = field("fp")?;
        let digest = fingerprint
            .strip_prefix("SHA256:")
            .and_then(|digest| URL_SAFE_NO_PAD.decode(digest).ok());
        if digest.is_none_or(|digest| digest.len() != 32) {
            bail!("malformed host key fingerprint");
        }
        Ok(Self {
            host: host.into(),
            port,
            code: code.into(),
            fingerprint: fingerprint.into(),
        })
    }
}

impl fmt::Display for PairingLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{LINK_PREFIX}v={LINK_VERSION}&host={}&port={}&code={}&fp={}",
            self.host, self.port, self.code, self.fingerprint
        )
    }
}

/// An IP address or host name: ASCII letters, digits, `.`, `-` and `:`.
pub(super) fn valid_host(host: &str) -> bool {
    !host.is_empty()
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':'))
}

fn base64url_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_is_valid_for_ten_minutes_from_its_issue() {
        let issued = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let pending = PendingCode::mint(issued).unwrap();
        let code = pending.code().to_owned();
        assert!(pending.accepts(&code, issued));
        assert!(pending.accepts(&code, issued + CODE_LIFETIME - Duration::from_secs(1)));
        assert!(!pending.accepts(&code, issued + CODE_LIFETIME));
        assert!(!pending.accepts(&code, issued - Duration::from_secs(1)));
        assert!(!pending.accepts(&format!("{code}x"), issued));
        assert!(!pending.accepts("", issued));
    }

    #[test]
    fn a_confirmation_code_is_six_digits_in_two_groups() {
        for _ in 0..100 {
            let code = confirmation_code().unwrap();
            assert!(valid_confirmation_code(&code), "{code:?}");
        }
        for bad in [
            "", "123456", "123 45", "12 3456", "123-456", "abc def", "123 4567",
        ] {
            assert!(!valid_confirmation_code(bad), "{bad:?}");
        }
    }
}
