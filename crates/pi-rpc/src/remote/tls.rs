//! TLS 1.3 with raw public keys (RFC 7250) over ring, and the bounded
//! exchange that authenticates a peer before a [`Connection`] starts.
//!
//! Both verifiers check the handshake signature with the provider's
//! [`verify_tls13_signature_with_raw_key`]: a peer proves it holds the key it
//! presents. Who may connect is decided on the key alone: the client pins the
//! host's fingerprint here; the host accepts any Ed25519 key at this layer and
//! decides after the first message (see [`super::host`]).

use super::identity::{fingerprint, key_from_spki, key_text};
use super::{Connection, Limits};
use anyhow::{Context as _, Result, anyhow, bail};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{WebPkiSupportedAlgorithms, verify_tls13_signature_with_raw_key};
use rustls::pki_types::{CertificateDer, ServerName, SubjectPublicKeyInfoDer, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::sign::CertifiedKey;
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, DistinguishedName, ServerConfig,
    SignatureScheme,
};
use serde_json::Value;
use std::io::{ErrorKind, Read as _, Write as _};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The longest line accepted before authentication, newline excluded.
const AUTH_LINE_LIMIT: usize = 4 * 1024;

fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// The client side: present `key` (an [`super::Identity`]'s), accept only
/// the host key whose fingerprint is `pinned`.
pub(super) fn client_config(key: Arc<CertifiedKey>, pinned: &str) -> Result<Arc<ClientConfig>> {
    let provider = provider();
    let verifier = PinnedHost {
        fingerprint: pinned.to_owned(),
        algorithms: provider.signature_verification_algorithms,
    };
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_client_cert_resolver(Arc::new(
            rustls::client::AlwaysResolvesClientRawPublicKeys::new(key),
        ));
    // A resumed session skips the key checks above.
    config.resumption = rustls::client::Resumption::disabled();
    Ok(Arc::new(config))
}

/// The host side: present `key` (an [`super::Identity`]'s), require an
/// Ed25519 key from the peer.
pub(super) fn server_config(key: Arc<CertifiedKey>) -> Result<Arc<ServerConfig>> {
    let provider = provider();
    let verifier = DeviceKey {
        algorithms: provider.signature_verification_algorithms,
    };
    let mut config = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_client_cert_verifier(Arc::new(verifier))
        .with_cert_resolver(Arc::new(
            rustls::server::AlwaysResolvesServerRawPublicKeys::new(key),
        ));
    // No resumption tickets: every connection authenticates its key.
    config.send_tls13_tickets = 0;
    Ok(Arc::new(config))
}

/// Accepts the host key only when its fingerprint is the pinned one.
#[derive(Debug)]
struct PinnedHost {
    fingerprint: String,
    algorithms: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for PinnedHost {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        match key_from_spki(end_entity) {
            Some(key) if fingerprint(&key) == self.fingerprint => {
                Ok(ServerCertVerified::assertion())
            }
            _ => Err(rustls::Error::General(
                "the host's key does not match the pinned fingerprint".into(),
            )),
        }
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("TLS 1.2 is not offered".into()))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature_with_raw_key(
            message,
            &SubjectPublicKeyInfoDer::from(cert.as_ref()),
            dss,
            &self.algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

/// Accepts any Ed25519 key that signs the handshake; the host decides after.
#[derive(Debug)]
struct DeviceKey {
    algorithms: WebPkiSupportedAlgorithms,
}

impl ClientCertVerifier for DeviceKey {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        key_from_spki(end_entity)
            .map(|_| ClientCertVerified::assertion())
            .ok_or(rustls::Error::InvalidCertificate(
                CertificateError::BadEncoding,
            ))
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("TLS 1.2 is not offered".into()))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature_with_raw_key(
            message,
            &SubjectPublicKeyInfoDer::from(cert.as_ref()),
            dss,
            &self.algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

/// A TLS session in its authentication phase: blocking reads and writes,
/// each bounded by what is left of its deadline, and lines bounded by
/// [`AUTH_LINE_LIMIT`].
pub(super) struct Handshake {
    tls: rustls::Connection,
    socket: TcpStream,
    deadline: Instant,
    /// Plaintext received and not yet consumed as a line.
    buffer: Vec<u8>,
}

impl Handshake {
    /// Run the TLS handshake on `socket`; it and the authentication exchange
    /// must be over by `deadline`.
    pub(super) fn complete(
        tls: rustls::Connection,
        socket: TcpStream,
        deadline: Instant,
    ) -> Result<Self> {
        let mut session = Self {
            tls,
            socket,
            deadline,
            buffer: Vec::new(),
        };
        while session.tls.is_handshaking() {
            session.flush()?;
            if session.tls.is_handshaking() && session.tls.wants_read() {
                session.receive()?;
            }
        }
        session.flush()?;
        Ok(session)
    }

    /// The peer's public key, in [`super::Identity::public_key`]'s text form.
    pub(super) fn peer_key(&self) -> Result<String> {
        let key = self
            .tls
            .peer_certificates()
            .and_then(|keys| keys.first())
            .and_then(|spki| key_from_spki(spki))
            .context("the peer presented no Ed25519 key")?;
        Ok(key_text(&key))
    }

    pub(super) fn send(&mut self, message: &Value) -> Result<()> {
        let mut line = serde_json::to_vec(message)?;
        line.push(b'\n');
        self.send_bytes(&line)
    }

    /// Send `bytes` as they are; [`Self::send`] sends a JSON line.
    pub(super) fn send_bytes(&mut self, bytes: &[u8]) -> Result<()> {
        self.tls.writer().write_all(bytes)?;
        self.flush()
    }

    /// The next line, which must be a JSON object.
    pub(super) fn receive_line(&mut self) -> Result<Value> {
        let mut chunk = [0u8; 4096];
        loop {
            if let Some(end) = self.buffer.iter().position(|b| *b == b'\n') {
                if end > AUTH_LINE_LIMIT {
                    bail!("the peer's message is too long");
                }
                let line: Vec<u8> = self.buffer.drain(..=end).collect();
                let value: Value = serde_json::from_slice(&line[..end])
                    .context("the peer sent a line that is not JSON")?;
                if !value.is_object() {
                    bail!("the peer sent a line that is not a JSON object");
                }
                return Ok(value);
            }
            if self.buffer.len() > AUTH_LINE_LIMIT {
                bail!("the peer's message is too long");
            }
            match self.tls.reader().read(&mut chunk) {
                Ok(0) => bail!("the connection closed"),
                Ok(n) => self.buffer.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == ErrorKind::WouldBlock => self.receive()?,
                Err(e) => return Err(e).context("the connection failed"),
            }
        }
    }

    /// Give the rest of the exchange until `deadline`: a device waits while
    /// the host's owner confirms it.
    pub(super) fn extend(&mut self, deadline: Instant) {
        self.deadline = deadline;
    }

    /// The socket under the session, for tests that watch the raw stream.
    #[cfg(test)]
    pub(super) fn socket(&self) -> &TcpStream {
        &self.socket
    }

    /// The authenticated session as a full-duplex [`Connection`] with
    /// `limits`.
    pub(super) fn into_connection(self, peer_key: String, limits: Limits) -> Result<Connection> {
        Connection::start(
            Some(self.tls),
            super::connection::Stream::Tcp(self.socket),
            self.buffer,
            peer_key,
            limits,
        )
    }

    fn remaining(&self) -> Result<Duration> {
        self.deadline
            .checked_duration_since(Instant::now())
            .filter(|left| !left.is_zero())
            .ok_or_else(|| anyhow!("authentication timed out"))
    }

    fn flush(&mut self) -> Result<()> {
        while self.tls.wants_write() {
            self.socket.set_write_timeout(Some(self.remaining()?))?;
            self.tls
                .write_tls(&mut self.socket)
                .context("the connection failed")?;
        }
        Ok(())
    }

    fn receive(&mut self) -> Result<()> {
        self.socket.set_read_timeout(Some(self.remaining()?))?;
        let read = match self.tls.read_tls(&mut self.socket) {
            Ok(read) => read,
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                bail!("authentication timed out")
            }
            Err(e) => return Err(e).context("the connection failed"),
        };
        if read == 0 {
            bail!("the connection closed");
        }
        if let Err(error) = self.tls.process_new_packets() {
            // Send the alert that says why, then fail.
            let _ = self.flush();
            return Err(error).context("TLS failed");
        }
        Ok(())
    }
}
