//! `gentle-device`: how agents (and the user's terminal) use simulators and
//! emulators inside the app. The shim runs `gentle-shell-gpui --device …`;
//! this process hands the request to the running app (which starts the hub,
//! boots the device and shows its tab), then reads the hub directly to wait
//! for the device and print how to drive it with `agent-device`.

use std::time::{Duration, Instant};

use gentle_core::devices::{Device, Platform, State};

use super::{find_device, hub};
use crate::features::setup::devices as setup;
use crate::platform::instance;

const USAGE: &str = "\
gentle-device: simulators and emulators in Gentle Shell's device panel

  gentle-device list               every iOS simulator and Android emulator
  gentle-device open <name|id>     boot it (if needed) and show it in the app
  gentle-device close <name|id> [--shutdown]
                                   close its tab; --shutdown also turns it off
                                   On managed Android, close releases your session.
                                   Only its owner can request --shutdown.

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
        ios_only: bool,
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
        Some("close" | "close-ios") if !rest(1).is_empty() => Ok(Request::Close {
            query: rest(1),
            ios_only: args[0] == "close-ios",
            shutdown: args.iter().any(|a| a == "--shutdown"),
        }),
        _ => Err(USAGE.to_string()),
    }
}

/// `gentle-shell-gpui --device <args>`: the exit code.
pub fn run(mut args: Vec<String>) -> i32 {
    let request = match parse(&args) {
        Ok(request) => request,
        Err(usage) => {
            eprintln!("{usage}");
            return 2;
        }
    };
    let owner = std::env::var("PI_SESSION_ID").ok();
    if let Request::Close {
        query, shutdown, ..
    } = &request
        && let Some(owner) = owner.as_deref()
        && let Err(error) = release_before_close(query, owner, *shutdown, &mut args)
    {
        eprintln!("gentle-device: {error}");
        return 1;
    }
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
        Request::Open(query) => open(&query, owner.as_deref()),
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
    let listed = wait_for_hub().and_then(hub::list);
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

fn open(query: &str, owner: Option<&str>) -> i32 {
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
        let devices = hub::list(port).map(|(d, _)| d).unwrap_or_default();
        match find_device(&devices, query) {
            Some(device) if device.state == State::Ready => break device.clone(),
            Some(device) if !said_booting => {
                eprintln!("Starting {} in the app's device panel…", device.name);
                said_booting = true;
            }
            Some(_) => {}
            None if !devices.is_empty() => {
                eprintln!(
                    "gentle-device: no simulator or emulator named \"{query}\". Run `gentle-device list`."
                );
                return 1;
            }
            None => {}
        }
        if Instant::now() > deadline {
            eprintln!("gentle-device: \"{query}\" didn't finish starting in time.");
            return 1;
        }
        std::thread::sleep(Duration::from_secs(1));
    };
    print!(
        "{}",
        quick_start(&device, setup::AGENT.entry().is_some(), owner)
    );
    0
}

fn platform_name(platform: Platform) -> &'static str {
    match platform {
        Platform::Ios => "ios",
        Platform::Android => "android",
    }
}

/// What `open` prints: the device, and the agent-device calls pinned to it.
fn quick_start(device: &Device, agent_device: bool, owner: Option<&str>) -> String {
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
    let mut run = setup::agent_device_prefix(ios, &device.id);
    if !ios && let Some(owner) = owner {
        let session = match session_name(owner, device) {
            Ok(session) => session,
            Err(error) => return format!("{out}{error}\n"),
        };
        run.push_str(&format!(" --session {session}"));
        out.push_str(&format!(
            "First, acquire this emulator with open before any other command, even snapshot:\n\
             \x20 {run} open\n\
             Or use open <package> below to acquire and launch. Continue only on success.\n\
             DEVICE_IN_USE: stop. Do not snapshot, close or shut down the device.\n\
             Keep --session on every command. After successful acquisition, release when done:\n\
             \x20 gentle-device close {}\n",
            device.id
        ));
    }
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

// A named session bypasses agent-device's implicit repository/cwd routing.
// Both components end up in shell examples; accept only the expected shapes.
fn session_name(owner: &str, device: &Device) -> Result<String, String> {
    let uuid = owner.len() == 36
        && owner.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        });
    let serial = device
        .id
        .strip_prefix("emulator-")
        .is_some_and(|port| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()));
    if !uuid || !serial {
        return Err("Invalid PI_SESSION_ID or Android emulator serial.".into());
    }
    Ok(format!("gpui-{owner}-{}", device.id))
}

fn release_before_close(
    query: &str,
    owner: &str,
    shutdown: bool,
    panel_args: &mut Vec<String>,
) -> Result<(), String> {
    let listed = hub::running_port().and_then(|port| hub::list(port).ok());
    let Some(device) = listed
        .as_ref()
        .and_then(|(devices, _)| find_device(devices, query))
    else {
        return unresolved_close(
            query,
            listed.is_some(),
            panel_args,
            simulator_inventory(),
            &super::sdk::avds(),
        );
    };
    prepare_close(device, owner, shutdown, panel_args, |args| {
        let (node, entry) = setup::agent_command()
            .ok_or("Cannot release Android session: Node or agent-device is missing.")?;
        let output = pi_rpc::command(&node)
            .arg(&entry)
            .args(args)
            .arg("--json")
            .output()
            .map_err(|e| format!("Cannot run agent-device: {e}"))?;
        let reply: serde_json::Value = serde_json::from_slice(&output.stdout)
            .map_err(|_| format!("Invalid agent-device response ({}).", output.status))?;
        if !output.status.success() && reply["error"]["code"] != "SESSION_NOT_FOUND" {
            return Err(format!("agent-device failed ({}).", output.status));
        }
        Ok(reply)
    })
}

// The panel may still know a simulator when the hub is down. Confirm it
// independently before sending the iOS-only IPC; never guess from a name.
fn simulator_inventory() -> Option<serde_json::Value> {
    let output = pi_rpc::command(&super::sdk::simctl_path()?)
        .args(["list", "devices", "--json"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    serde_json::from_slice(&output.stdout).ok()
}

fn unresolved_close(
    query: &str,
    hub_available: bool,
    panel_args: &mut Vec<String>,
    inventory: Option<serde_json::Value>,
    avds: &[String],
) -> Result<(), String> {
    // Match the panel's name normalization, but never pick the first of
    // multiple runtimes or confuse a simulator name with an Android AVD.
    let normalize = |s: &str| s.replace([' ', '_', '-'], "").to_lowercase();
    let wanted = normalize(query);
    let rows = inventory
        .as_ref()
        .and_then(|v| v["devices"].as_object())
        .into_iter()
        .flat_map(|runtimes| runtimes.values())
        .filter_map(|v| v.as_array())
        .flatten()
        .filter_map(|row| {
            Some((
                row["udid"].as_str()?.trim(),
                row["name"].as_str().unwrap_or_default(),
            ))
        })
        .filter(|(id, _)| !id.is_empty());
    let exact = rows.clone().find(|(id, _)| id.eq_ignore_ascii_case(query));
    let resolved = exact.or_else(|| {
        if wanted.is_empty()
            || query
                .to_ascii_lowercase()
                .strip_prefix("emulator-")
                .is_some_and(|port| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()))
            || avds.iter().any(|avd| normalize(avd) == wanted)
        {
            return None;
        }
        let mut matches = rows.filter(|(_, name)| normalize(name) == wanted);
        let first = matches.next()?;
        matches.next().is_none().then_some(first)
    });
    if let Some((id, _)) = resolved {
        let shutdown = panel_args.iter().any(|arg| arg == "--shutdown");
        *panel_args = vec!["close-ios".into(), id.into()];
        if shutdown {
            panel_args.push("--shutdown".into());
        }
        return Ok(());
    }
    let reason = if hub_available {
        "Device not found"
    } else {
        "Device hub unavailable"
    };
    Err(format!(
        "{reason}. Cannot confirm release. Run `gentle-device list` and retry close, or use the simulator UDID for iOS."
    ))
}

fn prepare_close(
    device: &Device,
    owner: &str,
    shutdown: bool,
    panel_args: &mut Vec<String>,
    run: impl FnOnce(&[&str]) -> Result<serde_json::Value, String>,
) -> Result<(), String> {
    if device.platform == Platform::Ios {
        return Ok(());
    }
    if !device.state.is_running() {
        return no_session(shutdown);
    }
    let session = session_name(owner, device)?;
    // No selectors: never fall back to a device or a cwd session. Shutdown
    // belongs to the named close, not a second request after the claim ends.
    let mut args = vec!["close", "--session", &session];
    if shutdown {
        args.push("--shutdown");
    }
    let reply = run(&args)?;
    let data = &reply["data"];
    if (reply["success"] == false && reply["error"]["code"] == "SESSION_NOT_FOUND")
        || (reply["success"] == true
            && data["closed"] == "session"
            && data["source"] == "no-daemon")
    {
        return no_session(shutdown);
    }
    if reply["success"] != true || data["session"] != session {
        return Err("Could not confirm release of this Android session.".into());
    }
    if shutdown {
        if data["shutdown"]["success"] != true {
            return Err("Could not confirm Android shutdown.".into());
        }
        panel_args.retain(|arg| arg != "--shutdown");
    }
    Ok(())
}

fn no_session(shutdown: bool) -> Result<(), String> {
    if shutdown {
        Err("No owned Android session. Refusing --shutdown.".into())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const OWNER: &str = "355b1234-01b2-4021-ab12-847465342101";

    fn pixel() -> Device {
        Device {
            platform: Platform::Android,
            id: "emulator-5554".into(),
            name: "Pixel_7".into(),
            state: State::Ready,
            os: None,
        }
    }

    #[test]
    fn managed_commands_and_close_share_one_device_specific_session() {
        let device = pixel();
        let session = format!("gpui-{OWNER}-emulator-5554");
        let guide = quick_start(&device, true, Some(OWNER));
        let prefix =
            format!("agent-device --platform android --serial emulator-5554 --session {session} ");
        assert_eq!(guide.matches(&prefix).count(), 6);
        let first = guide.find(&format!("{prefix}open\n")).unwrap();
        assert!(first < guide.find(&format!("{prefix}snapshot")).unwrap());
        assert!(guide.contains("before any other command, even snapshot"));
        assert!(guide.contains("DEVICE_IN_USE: stop. Do not snapshot, close or shut down"));
        for shutdown in [false, true] {
            let mut closed = false;
            let mut panel = args("close Pixel_7");
            if shutdown {
                panel.push("--shutdown".into());
            }
            prepare_close(&device, OWNER, shutdown, &mut panel, |args| {
                let mut expected = vec!["close", "--session", &session];
                if shutdown {
                    expected.push("--shutdown");
                }
                assert_eq!(args, expected);
                closed = true;
                Ok(json!({"success":true,"data":{
                    "session":session,"shutdown":{"success":true,"exitCode":0}
                }}))
            })
            .unwrap();
            assert!(closed);
            assert_eq!(panel, args("close Pixel_7"));
        }
    }

    fn release(
        device: &Device,
        owner: &str,
        shutdown: bool,
        run: impl FnOnce(&[&str]) -> Result<serde_json::Value, String>,
    ) -> Result<(), String> {
        prepare_close(device, owner, shutdown, &mut Vec::new(), run)
    }

    #[test]
    fn release_errors_block_shutdown() {
        for response in [
            Err("missing tool".into()),
            Ok(json!({"error":{"code":"DEVICE_IN_USE"}})),
            Ok(json!({"success":true,"data":{"session":"foreign"}})),
            Ok(json!({"success":true,"data":{"source":"no-daemon","session":"other"}})),
            Ok(json!({"success":true,"data":{"session":format!("gpui-{OWNER}-emulator-5554")}})),
            Ok(json!({"success":true,"data":{
                "session":format!("gpui-{OWNER}-emulator-5554"),"shutdown":{"success":false}
            }})),
            Ok(json!({})),
        ] {
            assert!(release(&pixel(), OWNER, true, |_| response.clone()).is_err());
        }
    }

    #[test]
    fn absent_session_allows_panel_close_but_never_shutdown() {
        for response in [
            json!({"success":false,"error":{"code":"SESSION_NOT_FOUND"}}),
            json!({"success":true,"data":{"closed":"session","source":"no-daemon"}}),
        ] {
            let run = |args: &[&str]| {
                assert_eq!(args[0], "close");
                Ok(response.clone())
            };
            release(&pixel(), OWNER, false, run).unwrap();
            assert_eq!(
                release(&pixel(), OWNER, true, run).unwrap_err(),
                "No owned Android session. Refusing --shutdown."
            );
        }
    }

    #[test]
    fn offline_avd_cannot_authorize_shutdown() {
        let device = Device {
            state: State::Shutdown,
            id: "Pixel_7".into(),
            ..pixel()
        };
        assert!(release(&device, OWNER, true, |_| panic!("no serial")).is_err());
    }

    #[test]
    fn unmanaged_and_ios_commands_stay_unnamed() {
        let android = quick_start(&pixel(), true, None);
        assert!(android.contains("agent-device --platform android --serial emulator-5554 open"));
        let ios = Device {
            platform: Platform::Ios,
            id: "udid".into(),
            ..pixel()
        };
        assert_eq!(
            quick_start(&ios, true, Some(OWNER)),
            quick_start(&ios, true, None)
        );
        assert!(
            quick_start(&ios, true, None).contains("agent-device --platform ios --udid udid open")
        );
        let mut panel = args("close udid --shutdown");
        prepare_close(&ios, OWNER, true, &mut panel, |_| panic!("iOS")).unwrap();
        assert_eq!(panel, args("close udid --shutdown"));
        assert!(!quick_start(&pixel(), false, Some(OWNER)).contains("--session"));
    }

    #[test]
    fn foreign_session_arguments_are_not_accepted_as_an_owner() {
        let foreign = "other --session foreign";
        assert!(!quick_start(&pixel(), true, Some(foreign)).contains("--session"));
        assert!(release(&pixel(), foreign, true, |_| panic!("must not run")).is_err());
    }

    fn args(text: &str) -> Vec<String> {
        text.split_whitespace().map(str::to_string).collect()
    }

    #[test]
    fn unavailable_inventory_only_forwards_simulator_requests() {
        for shutdown in [false, true] {
            let mut panel = args("close U1");
            if shutdown {
                panel.push("--shutdown".into());
            }
            for available in [true, false] {
                for query in ["emulator-5554", "Pixel_7"] {
                    let mut android = vec!["close".into(), query.into()];
                    if shutdown {
                        android.push("--shutdown".into());
                    }
                    let original = android.clone();
                    let error = unresolved_close(
                        query,
                        available,
                        &mut android,
                        Some(json!({"devices":{"runtime":[{"name":"Pixel_7","udid":"U1"}]}})),
                        &["Pixel_7".into()],
                    )
                    .unwrap_err();
                    assert!(error.contains("Cannot confirm release"));
                    assert_eq!(android, original);
                }
            }
            unresolved_close(
                "U1",
                false,
                &mut panel,
                Some(json!({"devices":{"runtime":[{"name":"Pixel_7","udid":"U1"}]}})),
                &["Pixel_7".into()],
            )
            .unwrap();
            assert_eq!(
                parse(&panel),
                Ok(Request::Close {
                    query: "U1".into(),
                    shutdown,
                    ios_only: true,
                })
            );
        }
    }

    #[test]
    fn only_a_unique_simulator_name_can_be_recovered_by_udid() {
        for shutdown in [false, true] {
            let mut panel = args("close Emulator Lab");
            if shutdown {
                panel.push("--shutdown".into());
            }
            let one = json!({"devices":{"runtime":[{"name":"Emulator Lab","udid":"U1"}]}});
            let two = json!({"devices":{"runtime":[{"name":"Emulator Lab","udid":"U1"},{"name":"Emulator Lab","udid":"U2"}]}});
            assert!(unresolved_close("Emulator Lab", false, &mut panel, Some(two), &[]).is_err());
            unresolved_close("Emulator Lab", false, &mut panel, Some(one), &[]).unwrap();
            assert_eq!(
                parse(&panel),
                Ok(Request::Close {
                    query: "U1".into(),
                    shutdown,
                    ios_only: true
                })
            );
        }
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
                shutdown: true,
                ios_only: false,
            })
        );
        assert!(parse(&args("open")).is_err());
        assert!(parse(&args("boot x")).is_err());
        assert!(parse(&[]).is_err());
    }
}
