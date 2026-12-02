//! One-shot SSH_ASKPASS bridge. The password stays out of argv, environment,
//! files, logs and the agent protocol. Only a random one-use capability is
//! inherited by the local SSH child. The listener binds loopback only.
use std::{
    io::{Read as _, Write as _},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    ops::{Deref, DerefMut},
    sync::{Arc, atomic::{AtomicBool, Ordering}},
    time::{Duration, Instant},
};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use smol::process::Command;

const ADDRESS: &str = "GENTLE_SSH_ASKPASS_ADDRESS";
const TOKEN: &str = "GENTLE_SSH_ASKPASS_TOKEN";
const MAX_PASSWORD: usize = 1024;
const TOKEN_LEN: usize = 43;

pub(super) struct Secret(Vec<u8>);

impl Secret {
    pub fn new(bytes: Vec<u8>) -> Result<Self, String> {
        let secret = Self(bytes);
        if secret.0.is_empty() || secret.0.len() > MAX_PASSWORD
            || secret.0.iter().any(|byte| matches!(*byte, 0 | b'\r' | b'\n'))
            || std::str::from_utf8(&secret.0).is_err()
        {
            return Err("Password must be nonempty, UTF-8, and contain no line breaks".into());
        }
        Ok(secret)
    }

    pub fn bytes(&self) -> &[u8] {
        &self.0
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        // Best effort: copies inside input widgets, OS vault and SSH are
        // managed by those components, not by this allocation.
        for byte in &mut self.0 {
            // SAFETY: each byte is a live, uniquely borrowed allocation.
            unsafe { std::ptr::write_volatile(byte, 0) };
        }
    }
}

pub(super) fn credential_key(host: &str) -> String {
    // One distinct, valid URL per exact destination; no username/password
    // interpretation by a platform's URL parser.
    use sha2::{Digest as _, Sha256};
    let digest = Sha256::digest(host.as_bytes());
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = String::with_capacity(64);
    for &byte in digest.iter() {
        encoded.push(char::from(HEX[usize::from(byte >> 4)]));
        encoded.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    format!("https://{}.{}.gentle-ssh.invalid", &encoded[..32], &encoded[32..])
}

#[cfg(unix)]
pub(super) fn random_token() -> Result<[u8; 32], String> {
    let mut bytes = [0; 32];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut bytes))
        .map_err(|_| "Could not obtain secure random bytes")?;
    Ok(bytes)
}

#[cfg(windows)]
pub(super) fn random_token() -> Result<[u8; 32], String> {
    #[link(name = "bcrypt")]
    unsafe extern "system" {
        fn BCryptGenRandom(algorithm: *mut std::ffi::c_void, buffer: *mut u8, len: u32, flags: u32) -> i32;
    }
    let mut bytes = [0; 32];
    // SAFETY: system-preferred RNG, null algorithm, writable 32-byte buffer.
    let status = unsafe { BCryptGenRandom(std::ptr::null_mut(), bytes.as_mut_ptr(), 32, 2) };
    if status < 0 {
        return Err("Could not obtain secure random bytes".into());
    }
    Ok(bytes)
}

struct Lease(Arc<AtomicBool>);

impl Drop for Lease {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

/// Holds the askpass lease until its SSH command is finished or cancelled.
pub(super) struct PreparedCommand {
    command: Command,
    _lease: Option<Lease>,
}

impl From<Command> for PreparedCommand {
    fn from(command: Command) -> Self {
        Self { command, _lease: None }
    }
}

impl Deref for PreparedCommand {
    type Target = Command;
    fn deref(&self) -> &Command { &self.command }
}

impl DerefMut for PreparedCommand {
    fn deref_mut(&mut self) -> &mut Command { &mut self.command }
}

fn serve(listener: TcpListener, token: String, password: Arc<Secret>, stop: Arc<AtomicBool>) {
    let deadline = Instant::now() + Duration::from_secs(25);
    while Instant::now() < deadline && !stop.load(Ordering::Acquire) {
        match listener.accept() {
            Ok((mut stream, _)) => {
                let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
                let mut received = [0; TOKEN_LEN];
                if stream.read_exact(&mut received).is_err() { continue; }
                let mismatch = received.iter().zip(token.as_bytes())
                    .fold(0u8, |acc, (a, b)| acc | (a ^ b));
                if mismatch != 0 || stop.load(Ordering::Acquire) { continue; }
                let _ = stream.write_all(password.bytes());
                return; // never answer a second password prompt
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => return,
        }
    }
}

pub(super) fn prepare(mut command: Command, password: Arc<Secret>) -> Result<PreparedCommand, String> {
    let executable = std::env::current_exe().map_err(|_| "Could not locate SSH askpass helper")?;
    let token = URL_SAFE_NO_PAD.encode(random_token()?);
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .map_err(|_| "Could not start local SSH password helper")?;
    listener.set_nonblocking(true).map_err(|_| "Could not configure SSH password helper")?;
    let address = listener.local_addr().map_err(|_| "Could not locate SSH password helper")?;
    let stop = Arc::new(AtomicBool::new(false));
    let worker_stop = stop.clone();
    let worker_token = token.clone();
    std::thread::Builder::new().name("ssh-askpass".into()).spawn(move || {
        serve(listener, worker_token, password, worker_stop);
    }).map_err(|_| "Could not start SSH password helper")?;
    command.env("SSH_ASKPASS", executable)
        .env("SSH_ASKPASS_REQUIRE", "force")
        .env("LC_ALL", "C")
        .env(ADDRESS, address.to_string())
        .env(TOKEN, token);
    Ok(PreparedCommand { command, _lease: Some(Lease(stop)) })
}

fn password_prompt(prompt: &str, hint: Option<&str>) -> bool {
    hint.is_none_or(str::is_empty)
        && prompt.trim_end().to_ascii_lowercase().ends_with("password:")
}

/// Invoked before GUI/CLI startup by OpenSSH only. A host-key confirmation,
/// passphrase, or keyboard-interactive question never receives the password.
pub(crate) fn maybe_run() -> Option<i32> {
    let address = std::env::var_os(ADDRESS)?;
    let result = (|| -> Result<(), ()> {
        let address: SocketAddr = address.to_str().ok_or(())?.parse().map_err(|_| ())?;
        let token = std::env::var(TOKEN).map_err(|_| ())?;
        let mut args = std::env::args().skip(1);
        let prompt = args.next().ok_or(())?;
        let hint = std::env::var("SSH_ASKPASS_PROMPT").ok();
        if address.ip() != std::net::IpAddr::V4(Ipv4Addr::LOCALHOST)
            || token.len() != TOKEN_LEN || args.next().is_some()
            || !password_prompt(&prompt, hint.as_deref())
        {
            return Err(());
        }
        let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(2)).map_err(|_| ())?;
        stream.set_read_timeout(Some(Duration::from_secs(2))).map_err(|_| ())?;
        stream.set_write_timeout(Some(Duration::from_secs(2))).map_err(|_| ())?;
        stream.write_all(token.as_bytes()).map_err(|_| ())?;
        let mut bytes = Vec::new();
        stream.take(MAX_PASSWORD as u64 + 1).read_to_end(&mut bytes).map_err(|_| ())?;
        let secret = Secret::new(bytes).map_err(|_| ())?;
        let mut stdout = std::io::stdout().lock();
        stdout.write_all(secret.bytes()).map_err(|_| ())?;
        stdout.write_all(b"\n").map_err(|_| ())?;
        stdout.flush().map_err(|_| ())?;
        Ok(())
    })();
    Some(if result.is_ok() { 0 } else { 1 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credential_key_uses_stable_lowercase_sha256() {
        assert_eq!(
            credential_key("abc"),
            "https://ba7816bf8f01cfea414140de5dae2223.b00361a396177a9cb410ff61f20015ad.gentle-ssh.invalid"
        );
        assert_ne!(credential_key("user@host"), credential_key("other@host"));
    }

    #[test]
    fn accepts_password_prompt_only() {
        assert!(password_prompt("user@host's password: ", None));
        assert!(!password_prompt("Are you sure you want to continue connecting (yes/no)?", None));
        assert!(!password_prompt("Enter passphrase for key:", None));
        assert!(!password_prompt("Password:", Some("confirm")));
        assert!(Secret::new(b"a b  ".to_vec()).is_ok());
        assert!(Secret::new(b"a\nb".to_vec()).is_err());
    }

    #[test]
    fn one_shot_broker_rejects_wrong_capability_and_returns_exact_password() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let token = URL_SAFE_NO_PAD.encode(random_token().unwrap());
        let stop = Arc::new(AtomicBool::new(false));
        let password = Arc::new(Secret::new(b"fake test password ".to_vec()).unwrap());
        let worker_token = token.clone();
        let worker = std::thread::spawn(move || serve(listener, worker_token, password, stop));
        let mut invalid = TcpStream::connect(address).unwrap();
        invalid.write_all(&[b'X'; TOKEN_LEN]).unwrap();
        let mut output = Vec::new();
        invalid.read_to_end(&mut output).unwrap();
        assert!(output.is_empty());
        let mut valid = TcpStream::connect(address).unwrap();
        valid.write_all(token.as_bytes()).unwrap();
        valid.read_to_end(&mut output).unwrap();
        assert_eq!(output, b"fake test password ");
        worker.join().unwrap();
        assert!(TcpStream::connect(address).is_err());
    }
}
