//! Remote access: whether this machine is a host other machines reach, the
//! address and port it listens on, and the address those machines dial (what
//! the pairing link carries, since a listen address like `0.0.0.0` is not
//! one anybody can reach). Nothing here assumes a network: any IP address
//! and any host name or address the person types are taken as they are.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use serde_json::{Value, json};

/// The address a host listens on by default: every interface.
pub const DEFAULT_LISTEN: IpAddr = IpAddr::V4(Ipv4Addr::UNSPECIFIED);
/// The port a host listens on by default.
pub const DEFAULT_PORT: u16 = 47470;

/// The `remoteHost` key of the app's `settings.json`:
/// `{ "enabled": false, "address": "0.0.0.0", "port": 47470, "reachAddress": "my-mac.local" }`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteHost {
    pub enabled: bool,
    /// The address this machine listens on.
    pub listen: IpAddr,
    pub port: u16,
    /// The address or host name other machines use to reach this one.
    pub reach: String,
}

impl RemoteHost {
    /// Off, with the defaults; `host_name` is this machine's host name, the
    /// default address others reach it by.
    pub fn off(host_name: &str) -> Self {
        Self {
            enabled: false,
            listen: DEFAULT_LISTEN,
            port: DEFAULT_PORT,
            reach: host_name.trim().to_string(),
        }
    }

    /// Read the saved `remoteHost` value. Absent means off with the
    /// defaults; a field missing takes its default. A value that is not an
    /// object, or any field that is there but invalid, means off with the
    /// defaults too: a damaged setting never makes the machine listen.
    pub fn from_json(value: Option<&Value>, host_name: &str) -> Self {
        let off = Self::off(host_name);
        let Some(value) = value else {
            return off;
        };
        let Some(object) = value.as_object() else {
            return off;
        };
        let read = || -> Option<Self> {
            Some(Self {
                enabled: match object.get("enabled") {
                    None => off.enabled,
                    Some(enabled) => enabled.as_bool()?,
                },
                listen: match object.get("address") {
                    None => off.listen,
                    Some(address) => parse_listen(address.as_str()?).ok()?,
                },
                port: match object.get("port") {
                    None => off.port,
                    Some(port) => u16::try_from(port.as_u64()?)
                        .ok()
                        .filter(|port| *port != 0)?,
                },
                reach: match object.get("reachAddress") {
                    None => off.reach.clone(),
                    Some(reach) => parse_reach(reach.as_str()?).ok()?,
                },
            })
        };
        read().unwrap_or(off)
    }

    pub fn to_json(&self) -> Value {
        json!({
            "enabled": self.enabled,
            "address": self.listen.to_string(),
            "port": self.port,
            "reachAddress": self.reach,
        })
    }

    /// This setting switched on or off, or why it can't be switched on: an
    /// empty address to be reached at would be saved, then read back as off.
    pub fn switched(self, enabled: bool) -> Result<Self, &'static str> {
        if enabled {
            parse_reach(&self.reach)?;
        }
        Ok(Self { enabled, ..self })
    }

    /// Where the host listens.
    pub fn socket_addr(&self) -> SocketAddr {
        SocketAddr::new(self.listen, self.port)
    }
}

/// The address to listen on, as typed: an IPv4 or IPv6 address.
pub fn parse_listen(text: &str) -> Result<IpAddr, &'static str> {
    let text = text.trim();
    if text.is_empty() {
        return Err("Enter the address to listen on, like 0.0.0.0.");
    }
    text.parse()
        .map_err(|_| "Enter an IP address to listen on, like 0.0.0.0 or 127.0.0.1.")
}

/// The port, as typed: a number from 1 to 65535.
pub fn parse_port(text: &str) -> Result<u16, &'static str> {
    text.trim()
        .parse::<u16>()
        .ok()
        .filter(|port| *port != 0)
        .ok_or("Enter a port from 1 to 65535.")
}

/// The address other machines reach this one by, as typed: anything but
/// empty (the pairing link checks its form).
pub fn parse_reach(text: &str) -> Result<String, &'static str> {
    let text = text.trim();
    if text.is_empty() {
        return Err("Enter the address other machines use to reach this one.");
    }
    Ok(text.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absent_means_off_with_the_defaults() {
        let off = RemoteHost::from_json(None, "studio.local");
        assert_eq!(
            off,
            RemoteHost {
                enabled: false,
                listen: "0.0.0.0".parse().unwrap(),
                port: 47470,
                reach: "studio.local".into(),
            }
        );
        assert_eq!(off.socket_addr(), "0.0.0.0:47470".parse().unwrap());
    }

    #[test]
    fn a_saved_setting_round_trips() {
        let on = RemoteHost {
            enabled: true,
            listen: "100.64.0.7".parse().unwrap(),
            port: 9000,
            reach: "my-mac.tail1234.ts.net".into(),
        };
        assert_eq!(
            on.to_json(),
            json!({
                "enabled": true,
                "address": "100.64.0.7",
                "port": 9000,
                "reachAddress": "my-mac.tail1234.ts.net",
            })
        );
        assert_eq!(RemoteHost::from_json(Some(&on.to_json()), "other-name"), on);
        let v6 = RemoteHost {
            listen: "::".parse().unwrap(),
            ..on
        };
        assert_eq!(RemoteHost::from_json(Some(&v6.to_json()), "x"), v6);
    }

    #[test]
    fn a_missing_field_takes_its_default() {
        let partial = json!({ "enabled": true, "port": 5000 });
        assert_eq!(
            RemoteHost::from_json(Some(&partial), "box"),
            RemoteHost {
                enabled: true,
                listen: DEFAULT_LISTEN,
                port: 5000,
                reach: "box".into(),
            }
        );
    }

    #[test]
    fn an_invalid_value_means_off_with_the_defaults() {
        let off = RemoteHost::off("box");
        for bad in [
            json!(true),
            json!("on"),
            json!([1, 2]),
            json!({ "enabled": "yes" }),
            json!({ "enabled": true, "port": 0 }),
            json!({ "enabled": true, "port": 70000 }),
            json!({ "enabled": true, "port": "47470" }),
            json!({ "enabled": true, "port": -1 }),
            json!({ "enabled": true, "address": "" }),
            json!({ "enabled": true, "address": "my-mac.local" }),
            json!({ "enabled": true, "address": 7 }),
            json!({ "enabled": true, "reachAddress": "  " }),
            json!({ "enabled": true, "reachAddress": null }),
        ] {
            assert_eq!(RemoteHost::from_json(Some(&bad), "box"), off, "{bad}");
        }
    }

    #[test]
    fn an_invalid_port_is_rejected_not_replaced() {
        assert_eq!(parse_port("47470"), Ok(47470));
        assert_eq!(parse_port(" 1 "), Ok(1));
        assert_eq!(parse_port("65535"), Ok(65535));
        for bad in ["", "0", "65536", "-1", "80a", "4.7"] {
            assert_eq!(
                parse_port(bad),
                Err("Enter a port from 1 to 65535."),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn switching_on_needs_an_address_to_be_reached_at() {
        let nameless = RemoteHost::off("  ");
        assert_eq!(
            nameless.clone().switched(true),
            Err("Enter the address other machines use to reach this one.")
        );
        assert_eq!(
            RemoteHost::off("box").switched(true),
            Ok(RemoteHost {
                enabled: true,
                ..RemoteHost::off("box")
            })
        );
        // Off is always taken.
        let on = RemoteHost {
            enabled: true,
            ..nameless
        };
        assert_eq!(on.switched(false), Ok(RemoteHost::off("")));
    }

    #[test]
    fn an_empty_address_is_rejected_not_replaced() {
        assert_eq!(
            parse_listen(" 127.0.0.1 "),
            Ok("127.0.0.1".parse().unwrap())
        );
        assert_eq!(parse_listen("::1"), Ok("::1".parse().unwrap()));
        assert_eq!(
            parse_listen("   "),
            Err("Enter the address to listen on, like 0.0.0.0.")
        );
        assert_eq!(
            parse_listen("my-mac.local"),
            Err("Enter an IP address to listen on, like 0.0.0.0 or 127.0.0.1.")
        );
        assert_eq!(parse_reach(" studio.lan "), Ok("studio.lan".into()));
        assert_eq!(
            parse_reach(""),
            Err("Enter the address other machines use to reach this one.")
        );
    }
}
