//! The server's pairing host, which a device without SSH (a phone) reaches
//! it by: TLS with pinned keys and one-time pairing codes
//! (`pi_rpc::remote::Host`), as the app's window used to host. A device that
//! presents a code waits until the owner, on this machine, confirms it after
//! checking it shows the same short code ([`Pairing::decide`]). Its identity
//! and paired devices live in `<server state>/host`; whether it listens,
//! and where, in `<server state>/host.json`, so it listens again when the
//! server starts. Only a client on this machine changes it (the app's
//! Configuration → Remote access).

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use pi_rpc::remote::relay::{HostSetting, Hosting};
use pi_rpc::remote::{Connection, Device, Host, Listener};
use serde_json::Value;

/// What a new listener delivers: the devices that authenticate, and a
/// signal each time a device asks to pair or that request ends.
pub type Incoming = (
    async_channel::Receiver<Connection>,
    async_channel::Receiver<()>,
);

/// The port it listens on unless told otherwise (the app's default too).
const DEFAULT_PORT: u16 = 47470;

pub struct Pairing {
    /// `<server state>/host`: identity and devices.
    dir: PathBuf,
    /// `<server state>/host.json`: the setting.
    file: PathBuf,
    host: Option<Arc<Host>>,
    setting: HostSetting,
    listener: Option<Listener>,
    /// Why it isn't listening although it should.
    error: Option<String>,
    /// What the server answers a device's `hello` with ([`crate::host::hello`]).
    hello: Value,
}

impl Pairing {
    /// The saved setting in `state` (off when there is none); not
    /// listening yet ([`Self::apply`]). Devices are answered `hello`.
    pub fn load(state: &Path, hello: Value) -> Self {
        let file = state.join("host.json");
        let setting = std::fs::read_to_string(&file)
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .and_then(|value| HostSetting::parse(&value).ok())
            .unwrap_or(HostSetting {
                enabled: false,
                address: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
                port: DEFAULT_PORT,
            });
        Self {
            dir: state.join("host"),
            file,
            host: None,
            setting,
            listener: None,
            error: None,
            hello,
        }
    }

    /// The port it listens on, whether it does now or not.
    pub fn port(&self) -> u16 {
        self.setting.port
    }

    pub fn status(&self) -> Hosting {
        Hosting {
            setting: self.setting,
            listening: self.listener.as_ref().map(Listener::local_addr),
            error: self.error.clone(),
            request: self.host.as_ref().and_then(|host| host.request()),
            tailnet: None,
        }
    }

    fn host(&mut self) -> Result<Arc<Host>, String> {
        if let Some(host) = &self.host {
            return Ok(host.clone());
        }
        let host = Host::open(&self.dir).map_err(|err| format!("{err:#}"))?;
        // A paired device hears what the server does as its other clients do.
        host.answer_hello_with(self.hello.clone());
        self.host = Some(host.clone());
        Ok(host)
    }

    /// Stop listening, keeping the saved setting for the next run: the port
    /// is free when this returns, and a device asking to pair is refused.
    pub fn close(&mut self) {
        self.retire_code();
        self.listener = None;
    }

    /// Listen as `setting` says (saving it), or as the saved one does when
    /// `None`. A code minted before can no longer pair: it may carry an old
    /// address or port. The same setting while listening keeps the
    /// listener and the devices connected. What a new listener delivers
    /// comes on the receivers; a device it had asking to pair is refused.
    pub fn apply(&mut self, setting: Option<HostSetting>) -> Option<Incoming> {
        self.retire_code();
        if let Some(setting) = setting {
            if setting == self.setting && self.listener.is_some() {
                return None;
            }
            self.setting = setting;
            if let Err(error) = save(&self.file, &setting) {
                eprintln!("could not save the pairing host's setting: {error}");
            }
        }
        self.listener = None;
        self.error = None;
        if !self.setting.enabled {
            return None;
        }
        let address = SocketAddr::new(self.setting.address, self.setting.port);
        match self
            .host()
            .and_then(|host| host.listen(address).map_err(|err| format!("{err:#}")))
        {
            Ok(listener) => {
                eprintln!("pairing host listening on {}", listener.local_addr());
                let incoming = (listener.connections(), listener.requests());
                self.listener = Some(listener);
                Some(incoming)
            }
            Err(error) => {
                eprintln!("the pairing host could not listen: {error}");
                self.error = Some(error);
                None
            }
        }
    }

    /// A one-time pairing link for devices that dial `reach`, while it
    /// listens.
    pub fn pair(&mut self, reach: &str) -> Result<String, String> {
        let port = self
            .listener
            .as_ref()
            .map(|listener| listener.local_addr().port())
            .ok_or("the pairing host isn't listening")?;
        let host = self.host()?;
        host.pairing_link(reach, port, SystemTime::now())
            .map(|link| link.to_string())
            .map_err(|err| format!("{err:#}"))
    }

    pub fn devices(&mut self) -> Result<Vec<Device>, String> {
        if self.host.is_none() && !self.dir.exists() {
            return Ok(Vec::new());
        }
        self.host()?.devices().map_err(|err| format!("{err:#}"))
    }

    /// Confirm (`confirmed`) or deny the device with `key` asking to pair.
    pub fn decide(&mut self, key: &str, confirmed: bool) -> Result<(), String> {
        let asked = self
            .host
            .as_ref()
            .is_some_and(|host| host.decide(key, confirmed));
        if asked {
            Ok(())
        } else {
            Err("no device is asking to pair with that key".into())
        }
    }

    /// Forget the device with `key`: its connections close.
    pub fn revoke(&mut self, key: &str) -> Result<(), String> {
        self.host()?
            .revoke(key)
            .map(drop)
            .map_err(|err| format!("{err:#}"))
    }

    /// The host has no way to cancel a code, so one nobody holds replaces
    /// it: 128 random bits never shown.
    fn retire_code(&mut self) {
        if let Some(host) = &self.host
            && let Err(error) = host.pairing_link("localhost", 1, SystemTime::now())
        {
            eprintln!("the last pairing code could not be retired: {error:#}");
        }
    }
}

fn save(file: &Path, setting: &HostSetting) -> std::io::Result<()> {
    let temporary = file.with_extension("json.tmp");
    std::fs::write(&temporary, setting.to_json().to_string())?;
    std::fs::rename(&temporary, file)
}
