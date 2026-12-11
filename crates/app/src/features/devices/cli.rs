//! `gentle-device`: how agents (and the user's terminal) use simulators and
//! emulators inside the app. The shim runs `gentle-shell-gpui --device …`;
//! this process hands the request to the running app (which starts the hub,
//! boots the device and shows its tab), then reads the hub directly to wait
//! for the device and print how to drive it with `agent-device`.

use std::time::{Duration, Instant};

use gentle_core::devices::{Device, Platform, State, agent_devices};

use super::{find_device, hub};
use crate::features::setup::devices as setup;
use crate::platform::instance;

const USAGE: &str = "\
gentle-device: simulators and emulators in Gentle Shell's device panel

  gentle-device list               every iOS simulator and Android emulator
  gentle-device open <name|id>     boot it (if needed) and show it in the app
  gentle-device close <name|id> [--shutdown]
                                   close its tab; --shutdown also turns it off

Drive an open device with the agent-device command `open` prints.";

/// What a request asks the app's device panel to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    /// Start the hub (for `list`), without showing anything.
    Ensure,
    Open(String),
    Close {
        query: String,
        shutdown: bool,
    },
}

/// The request in `gentle-device`'s arguments.
pub fn parse(args: &[String]) -> Result<Request, String> {
    let rest = |from: usize| {
        args[from..]
            .iter()
            .filter(|a| !a.starts_with("--"))
            .cloned()
            .collect::<Vec<_>>()
            .join(" ")
    };
    match args.first().map(String::as_str) {
        Some("list") => Ok(Request::Ensure),
        Some("open") if !rest(1).is_empty() => Ok(Request::Open(rest(1))),
        Some("close") if !rest(1).is_empty() => Ok(Request::Close {
            query: rest(1),
            shutdown: args.iter().any(|a| a == "--shutdown"),
        }),
        _ => Err(USAGE.to_string()),
    }
}

/// `gentle-shell-gpui --device <args>`: the exit code.
pub fn run(args: Vec<String>) -> i32 {
    let request = match parse(&args) {
        Ok(request) => request,
        Err(usage) => {
            eprintln!("{usage}");
            return 2;
        }
    };
    let sent = instance::send(&instance::OpenRequest {
        device: Some(args.clone()),
        ..Default::default()
    });
    if !sent {
        eprintln!("gentle-device: the Gentle Shell app isn't running. Open it, then try again.");
        return 1;
    }
    match request {
        Request::Ensure => list(args.iter().any(|a| a == "--json")),
        Request::Open(query) => open(&query),
        Request::Close { .. } => 0,
    }
}

/// The hub's port, once the app started it.
fn wait_for_hub() -> Result<u16, String> {
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        if let Some(port) = hub::running_port() {
            return Ok(port);
        }
        if Instant::now() > deadline {
            return Err(
                "The device hub didn't start. In the app: Configuration → Devices → Use devices."
                    .into(),
            );
        }
        std::thread::sleep(Duration::from_millis(300));
    }
}

fn list(json: bool) -> i32 {
    let listed = wait_for_hub().and_then(hub::list).map(for_agents);
    let (devices, errors) = match listed {
        Ok(listed) => listed,
        Err(error) => {
            eprintln!("gentle-device: {error}");
            return 1;
        }
    };
    if json {
        let rows: Vec<serde_json::Value> = devices
            .iter()
            .map(|d| {
                serde_json::json!({
                    "name": d.name,
                    "id": d.id,
                    "platform": platform_name(d.platform),
                    "os": d.os,
                    "running": d.state.is_running(),
                })
            })
            .collect();
        println!("{}", serde_json::Value::Array(rows));
    } else {
        for d in &devices {
            println!(
                "{:<28} {:<8} {:<14} {:<8} {}",
                d.name,
                platform_name(d.platform),
                d.os.as_deref().unwrap_or("-"),
                if d.state.is_running() {
                    "running"
                } else {
                    "off"
                },
                d.id
            );
        }
        if devices.is_empty() {
            println!(
                "No simulators or emulators. Install Xcode (iOS) or Android Studio and create one."
            );
        }
    }
    for error in errors {
        eprintln!("gentle-device: {error}");
    }
    0
}

fn open(query: &str) -> i32 {
    let port = match wait_for_hub() {
        Ok(port) => port,
        Err(error) => {
            eprintln!("gentle-device: {error}");
            return 1;
        }
    };
    let deadline = Instant::now() + Duration::from_secs(240);
    let mut said_booting = false;
    let device = loop {
        let listed = hub::list(port).map(|(d, _)| d).unwrap_or_default();
        let devices = agent_devices(listed.clone());
        match lookup(&listed, &devices, query) {
            Lookup::Found(device) if device.state == State::Ready => break device.clone(),
            Lookup::Found(device) if !said_booting => {
                eprintln!("Starting {} in the app's device panel…", device.name);
                said_booting = true;
            }
            Lookup::Found(_) | Lookup::Wait => {}
            Lookup::Missing => {
                eprintln!(
                    "gentle-device: no simulator or emulator named \"{query}\". Run `gentle-device list`."
                );
                return 1;
            }
        }
        if Instant::now() > deadline {
            eprintln!("gentle-device: \"{query}\" didn't finish starting in time.");
            return 1;
        }
        std::thread::sleep(Duration::from_secs(1));
    };
    print!("{}", quick_start(&device, setup::AGENT.entry().is_some()));
    0
}

/// One look at the hub's list for `open`.
enum Lookup<'a> {
    Found(&'a Device),
    /// The hub lists devices, but none agents may use goes by that name.
    Missing,
    /// The hub lists nothing yet (it may still be starting).
    Wait,
}

/// Find `query` among `devices` (what agents may use) given `listed`, all the
/// hub sees: a name missing from a list that isn't empty is an error at once,
/// even when every listed device is hidden from agents.
fn lookup<'a>(listed: &[Device], devices: &'a [Device], query: &str) -> Lookup<'a> {
    match find_device(devices, query) {
        Some(device) => Lookup::Found(device),
        None if !listed.is_empty() => Lookup::Missing,
        None => Lookup::Wait,
    }
}

/// The hub's list as agents see it: physical devices stay out of the agent
/// path.
fn for_agents((devices, errors): (Vec<Device>, Vec<String>)) -> (Vec<Device>, Vec<String>) {
    (agent_devices(devices), errors)
}

fn platform_name(platform: Platform) -> &'static str {
    match platform {
        Platform::Ios => "ios",
        Platform::Android => "android",
    }
}

/// What `open` prints: the device, and the agent-device calls pinned to it.
fn quick_start(device: &Device, agent_device: bool) -> String {
    let os = device.os.as_deref().unwrap_or(device.platform.label());
    let mut out = format!(
        "{} ({os}) is running in the app's device panel, where the user watches it.\n",
        device.name
    );
    if !agent_device {
        out.push_str(
            "agent-device isn't installed: in the app, Configuration → Devices → Agents can use devices.\n",
        );
        return out;
    }
    let ios = device.platform == Platform::Ios;
    let run = setup::agent_device_prefix(ios, &device.id);
    let app = if ios {
        "com.apple.mobilesafari"
    } else {
        "com.android.chrome"
    };
    out.push_str(&format!(
        "Drive it only with agent-device, pinned to it:\n\
         \x20 {run} open {app}            # launch an app (bundle or package id)\n\
         \x20 {run} snapshot -i           # what's on screen, with @refs\n\
         \x20 {run} press @e3 --settle    # tap an element\n\
         \x20 {run} fill @e5 \"text\" --settle\n\
         \x20 {run} screenshot /tmp/shot.png\n"
    ));
    out
}

#[cfg(test)]
mod tests {
    use super::{Lookup, Request, find_device, for_agents, lookup, parse};
    use gentle_core::devices::{Device, Platform, State};

    fn args(text: &str) -> Vec<String> {
        text.split_whitespace().map(str::to_string).collect()
    }

    #[test]
    fn requests_from_arguments() {
        assert_eq!(parse(&args("list --json")), Ok(Request::Ensure));
        assert_eq!(
            parse(&args("open iPhone 17")),
            Ok(Request::Open("iPhone 17".into()))
        );
        assert_eq!(
            parse(&args("close Pixel_7 --shutdown")),
            Ok(Request::Close {
                query: "Pixel_7".into(),
                shutdown: true
            })
        );
        assert!(parse(&args("open")).is_err());
        assert!(parse(&args("boot x")).is_err());
        assert!(parse(&[]).is_err());
    }

    /// `gentle-device list` and `open` never see a phone on a cable, even
    /// asked for by its serial or model; emulators and errors pass through.
    #[test]
    fn agents_get_no_physical_devices() {
        let device = |id: &str, name: &str, physical: bool| Device {
            platform: Platform::Android,
            id: id.into(),
            name: name.into(),
            state: State::Ready,
            os: None,
            physical,
        };
        let (devices, errors) = for_agents((
            vec![
                device("31855882", "OnePlus BE2029", true),
                device("emulator-5554", "Pixel_7", false),
            ],
            vec!["adb: offline".into()],
        ));
        let ids: Vec<&str> = devices.iter().map(|d| d.id.as_str()).collect();
        assert_eq!(ids, vec!["emulator-5554"]);
        assert_eq!(errors, vec!["adb: offline".to_string()]);
        assert!(find_device(&devices, "31855882").is_none());
        assert!(find_device(&devices, "OnePlus BE2029").is_none());
        assert!(find_device(&devices, "Pixel 7").is_some());
    }

    /// `open` of a hidden phone fails at once, even with no emulator listed;
    /// it only waits while the hub lists nothing at all.
    #[test]
    fn open_rejects_a_hidden_phone_at_once_and_waits_only_for_an_empty_hub() {
        let device = |id: &str, physical: bool| Device {
            platform: Platform::Android,
            id: id.into(),
            name: id.into(),
            state: State::Ready,
            os: None,
            physical,
        };
        let phone = device("31855882", true);
        let emulator = device("emulator-5554", false);
        let only_phone = vec![phone.clone()];
        let agents_none: Vec<Device> = Vec::new();
        assert!(matches!(
            lookup(&only_phone, &agents_none, "31855882"),
            Lookup::Missing
        ));
        assert!(matches!(lookup(&[], &[], "31855882"), Lookup::Wait));
        let both = vec![phone, emulator.clone()];
        let agents = vec![emulator];
        assert!(matches!(
            lookup(&both, &agents, "emulator-5554"),
            Lookup::Found(d) if d.id == "emulator-5554"
        ));
        assert!(matches!(
            lookup(&both, &agents, "31855882"),
            Lookup::Missing
        ));
    }
}
