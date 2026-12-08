//! The Ed25519 key a host, or a device, is known by.

use anyhow::{Context as _, Result, anyhow};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::signature::{Ed25519KeyPair, KeyPair as _};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use rustls::sign::CertifiedKey;
use std::path::Path;
use std::sync::Arc;

/// The key file in the caller's directory: the PKCS#8 document of the pair.
const FILE: &str = "identity.key";

/// The DER of an Ed25519 SubjectPublicKeyInfo (RFC 8410) up to the key: the
/// 32 key bytes follow. Ed25519 has no parameters, so the form is fixed.
const SPKI_PREFIX: [u8; 12] = [
    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
];

/// An Ed25519 key pair, created on first use and stored as `identity.key` in
/// the directory the caller passes. A host and a device use the same type.
#[derive(Clone)]
pub struct Identity {
    pkcs8: Vec<u8>,
    public: [u8; 32],
}

impl Identity {
    /// Load the identity in `dir`, creating the key (and `dir`) on first use.
    /// On Unix the key file is the owner's only (0600).
    pub fn load_or_create(dir: &Path) -> Result<Self> {
        let path = dir.join(FILE);
        match std::fs::read(&path) {
            Ok(pkcs8) => Self::from_pkcs8(pkcs8)
                .with_context(|| format!("{} is not an identity key", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let document = Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new())
                    .map_err(|_| anyhow!("could not generate an identity key"))?;
                super::write_private(dir, FILE, document.as_ref())
                    .with_context(|| format!("could not write {}", path.display()))?;
                Self::from_pkcs8(document.as_ref().to_vec())
            }
            Err(e) => Err(e).with_context(|| format!("could not read {}", path.display())),
        }
    }

    fn from_pkcs8(pkcs8: Vec<u8>) -> Result<Self> {
        let pair = Ed25519KeyPair::from_pkcs8(&pkcs8).map_err(|e| anyhow!("{e}"))?;
        let public = pair.public_key().as_ref().try_into()?;
        Ok(Self { pkcs8, public })
    }

    /// The public key in text: base64url, no padding, of its 32 bytes.
    pub fn public_key(&self) -> String {
        key_text(&self.public)
    }

    /// `SHA256:` and the base64url SHA-256 of the 32-byte public key: what a
    /// device pins, and what a pairing link carries.
    pub fn fingerprint(&self) -> String {
        fingerprint(&self.public)
    }

    /// The key as TLS presents it: a raw public key and its signer.
    pub(super) fn certified_key(&self) -> Result<Arc<CertifiedKey>> {
        let signer = rustls::crypto::ring::sign::any_eddsa_type(&PrivatePkcs8KeyDer::from(
            self.pkcs8.as_slice(),
        ))?;
        let spki = [SPKI_PREFIX.as_slice(), &self.public].concat();
        Ok(Arc::new(CertifiedKey::new(
            vec![CertificateDer::from(spki)],
            signer,
        )))
    }
}

pub(super) fn fingerprint(public: &[u8; 32]) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, public);
    format!("SHA256:{}", URL_SAFE_NO_PAD.encode(digest))
}

/// The 32 key bytes of an Ed25519 SubjectPublicKeyInfo; `None` for any other
/// key or encoding.
pub(super) fn key_from_spki(spki: &[u8]) -> Option<[u8; 32]> {
    spki.strip_prefix(SPKI_PREFIX.as_slice())?.try_into().ok()
}

/// A public key in its text form: base64url, no padding, of its 32 bytes.
pub(super) fn key_text(key: &[u8; 32]) -> String {
    URL_SAFE_NO_PAD.encode(key)
}

/// A public key in [`key_text`]'s form, decoded.
pub(super) fn parse_key(text: &str) -> Option<[u8; 32]> {
    URL_SAFE_NO_PAD.decode(text).ok()?.try_into().ok()
}
