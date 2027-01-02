//! Phone enrollment end to end, over the two surfaces it lives on: the
//! Desktop's `enroll` messages on the relay protocol, and the phone web
//! client's `/api/enroll` on phone access's HTTP. A one-time code made on
//! the Desktop enrolls a phone; a revoked device loses its record and its
//! push subscriptions, and behind the owner's own proxy is asked for a new
//! code afterwards (behind tailscale serve none is asked).
#![cfg(unix)]

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use pi_rpc::remote::relay;
use pi_rpc::remote::{Connection, Stream, plain};
use serde_json::{Value, json};

const SERVER: &str = env!("CARGO_BIN_EXE_gentle-shell-server");

/// A stand-in for `gentle-shell --mode rpc`: enrollment never starts an
/// agent, so this one does nothing.
const STAND_IN: &str = "#!/bin/sh\nexit 0\n";

/// A temporary home for the server's state and the stand-in; the server is
/// stopped and the folder removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        // Short: the socket path must fit in sun_path.
        let dir = std::env::temp_dir().join(format!("gss-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let agent = dir.join("gentle-shell");
        std::fs::write(&agent, STAND_IN).unwrap();
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
        Self(dir)
    }

    fn command(&self, arg: &str) -> Command {
        let mut command = Command::new(SERVER);
        command
            .arg(arg)
            .env("GENTLE_SHELL_SERVER_DIR", self.0.join("state"))
            .env("GENTLE_SHELL_BIN", self.0.join("gentle-shell"))
            .env("GENTLE_SHELL_SERVER_TEST_IDLE_FLOOR_SECS", "1");
        // A run from inside an agent tab inherits the tab's launch variables,
        // which the stand-in would answer with.
        for key in relay::LAUNCH_ENV {
            command.env_remove(key);
        }
        command
    }

    /// A client through `stdio`, past `hello`.
    fn client(&self) -> Connection {
        let child = self
            .command("stdio")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let connection = Connection::plain(Stream::Child(child), "test".into()).unwrap();
        connection.send(&plain::hello()).unwrap();
        let hello = plain::first_message(&connection, Duration::from_secs(20)).expect("hello");
        plain::check_hello(&hello).unwrap();
        connection
    }

    fn state(&self) -> PathBuf {
        self.0.join("state")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = self.command("stop").output();
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The next message of `kind` (others skipped), within ten seconds.
fn next(connection: &Connection, kind: &str) -> Value {
    loop {
        let message = plain::first_message(connection, Duration::from_secs(10))
            .unwrap_or_else(|| panic!("no {kind} came"));
        if message["type"] == kind {
            return message;
        }
    }
}

/// A request to phone access on loopback `port` under `prefix`, as `tailscale
/// serve` forwards one: its status and JSON body. `host` names the page it
/// comes from, when not this machine's own.
fn http(
    (port, prefix): (u16, &str),
    method: &str,
    target: &str,
    host: Option<&str>,
    body: Option<&Value>,
) -> (u16, Value) {
    http_headers((port, prefix), method, target, host, &[], body)
}

/// As [`http`], with the extra headers the request carries — the identity
/// header the owner's proxy sets, behind it.
fn http_headers(
    (port, prefix): (u16, &str),
    method: &str,
    target: &str,
    host: Option<&str>,
    headers: &[(&str, &str)],
    body: Option<&Value>,
) -> (u16, Value) {
    use std::io::{Read as _, Write as _};
    let mut socket = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(40)))
        .unwrap();
    // As the client sends it.
    let kind = if body.is_some() {
        "Content-Type: application/json\r\n"
    } else {
        ""
    };
    let body = body.map(Value::to_string).unwrap_or_default();
    let own = format!("127.0.0.1:{port}");
    let host = host.unwrap_or(own.as_str());
    let mut head = format!("{method} /{prefix}{target} HTTP/1.1\r\nHost: {host}\r\n{kind}");
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str(&format!("Content-Length: {}\r\n\r\n", body.len()));
    socket.write_all(head.as_bytes()).unwrap();
    socket.write_all(body.as_bytes()).unwrap();
    let mut answer = String::new();
    socket.read_to_string(&mut answer).unwrap();
    let (head, body) = answer.split_once("\r\n\r\n").unwrap();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    if target.starts_with("/api/") {
        assert!(head.contains("Cache-Control: no-store"), "{head}");
    }
    assert!(!head.contains("Access-Control"), "{head}");
    (status, serde_json::from_str(body).unwrap_or(Value::Null))
}

fn free_port() -> u16 {
    static CALLS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let call = CALLS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let start = ((std::process::id() + call * 101) % 10_000) as u16;
    (0..10_000)
        .map(|step| 20_000 + (start + step * 7) % 10_000)
        .find(|port| std::net::TcpStream::connect(("127.0.0.1", *port)).is_err())
        .expect("a free port")
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

/// A push subscription as a browser's `PushSubscription.toJSON()` gives it,
/// for the phone number `n`: never a real push service, so nothing is sent.
fn subscription(n: u8) -> Value {
    use base64::Engine as _;
    let mut p256dh = vec![4u8; 65];
    p256dh[1] = n;
    let mut auth = vec![7u8; 16];
    auth[1] = n;
    json!({
        "endpoint": format!("https://push.invalid/send/{n}"),
        "keys": {
            "p256dh": base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&p256dh),
            "auth": base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&auth),
        },
    })
}

/// A server with phone access on, as the host of no machines: a client on
/// it, the port it serves, and the secret path `prefix`. `web_args` are the
/// phone access options the server is started with.
fn serving_with(name: &str, web_args: &[&str]) -> (Scratch, Connection, u16, String) {
    let scratch = Scratch::new(name);
    let port = free_port();
    let mut started = scratch.command("start");
    started.arg(format!("--web={port}"));
    for arg in web_args {
        started.arg(arg);
    }
    let started = started.output().unwrap();
    assert!(started.status.success(), "{started:?}");
    let client = scratch.client();
    client.send(&relay::make_host(&[])).unwrap();
    let web = relay::WebStatus::parse(&next(&client, "hosting")).expect("hosting says web");
    assert_eq!((web.on, web.error), (true, None));
    (scratch, client, port, web.prefix)
}

/// [`serving_with`] with `--web-local`, the testing option that serves the
/// requests this machine sends itself.
fn serving(name: &str) -> (Scratch, Connection, u16, String) {
    serving_with(name, &["--web-local"])
}

/// The whole enrollment flow behind tailscale serve: a code made on the
/// Desktop still enrolls the phone that enters it (enrollment is additive,
/// and no code is asked of a phone there), the device is kept enrolled,
/// and a revoked device is no longer enrolled afterwards.
#[test]
fn a_phone_enrolls_with_a_one_time_code_and_a_revoked_device_is_no_longer_enrolled() {
    let (scratch, client, port, prefix) = serving("enroll");
    let here = (port, prefix.as_str());
    let ask = |device: &str| {
        http(
            here,
            "GET",
            &format!("/api/enroll?deviceId={device}"),
            None,
            None,
        )
    };
    let enter = |body: Value| http(here, "POST", "/api/enroll", None, Some(&body));

    // Behind tailscale serve a device that never enrolled is not told a
    // code is required: the owner's Tailscale identity is what lets it in.
    assert_eq!(
        ask("d1"),
        (200, json!({"enrolled": false, "codeRequired": false}))
    );

    // The Desktop makes a code: six digits, valid ten minutes.
    client
        .send(&json!({"type": "enroll", "make": true}))
        .unwrap();
    let made = next(&client, "enroll");
    let code = made["pending"]["code"].as_str().unwrap().to_string();
    assert_eq!(code.len(), 6);
    assert!(code.bytes().all(|byte| byte.is_ascii_digit()));
    let now = now_ms();
    let expires = made["pending"]["expiresAt"].as_u64().unwrap();
    assert!(
        expires > now + 9 * 60 * 1000 && expires < now + 11 * 60 * 1000,
        "{made}"
    );
    assert_eq!(made["devices"], json!([]));

    // A wrong code enrolls nothing and says so.
    let wrong = if code == "000000" { "111111" } else { "000000" };
    let refused = enter(json!({"deviceId": "d1", "code": wrong}));
    assert_eq!(refused.0, 403);
    assert_eq!(
        refused.1["error"],
        "that code isn't right; make a new one on your computer"
    );
    assert_eq!(
        ask("d1"),
        (200, json!({"enrolled": false, "codeRequired": false}))
    );

    // The right one enrolls it, with the name it gives.
    assert_eq!(
        enter(json!({"deviceId": "d1", "code": code, "name": "Pixel"})),
        (200, json!({"ok": true}))
    );
    assert_eq!(
        ask("d1"),
        (200, json!({"enrolled": true, "codeRequired": false}))
    );
    // The record is in the state file, owner only.
    let file = scratch.state().join("web-enrolled.json");
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    let enrolled_at = saved[0]["enrolledAt"].as_u64().unwrap();
    assert!(enrolled_at >= now && enrolled_at <= now_ms(), "{saved}");
    assert_eq!(
        saved,
        json!([{"deviceId": "d1", "name": "Pixel", "enrolledAt": enrolled_at}])
    );
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    // Once used, the code enrolls nothing again: none is pending.
    let again = enter(json!({"deviceId": "d2", "code": code}));
    assert_eq!(again.0, 403);
    assert_eq!(
        again.1["error"],
        "no code is pending; make a new one on your computer"
    );
    assert_eq!(
        ask("d2"),
        (200, json!({"enrolled": false, "codeRequired": false}))
    );

    // Making another replaces the pending one…
    client
        .send(&json!({"type": "enroll", "make": true}))
        .unwrap();
    let made = next(&client, "enroll");
    let second = made["pending"]["code"].as_str().unwrap().to_string();
    assert_eq!(made["devices"].as_array().unwrap().len(), 1);
    // …so the one used before is refused as any other wrong code…
    let replaced = enter(json!({"deviceId": "d2", "code": code}));
    assert_eq!(replaced.0, 403);
    assert_eq!(
        replaced.1["error"],
        "that code isn't right; make a new one on your computer"
    );
    // …and a second device enrolls with the new one.
    assert_eq!(
        enter(json!({"deviceId": "d2", "code": second})),
        (200, json!({"ok": true}))
    );

    // The Desktop lists the enrolled devices; the used code is no longer
    // pending.
    client.send(&json!({"type": "enroll"})).unwrap();
    let listed = next(&client, "enroll");
    assert_eq!(listed["pending"], Value::Null);
    let ids: Vec<_> = listed["devices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|device| device["deviceId"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["d1", "d2"]);
    assert_eq!(listed["devices"][0]["name"], "Pixel");
    assert_eq!(listed["devices"][1]["name"], Value::Null);

    // Revoking d1 drops its record…
    client
        .send(&json!({"type": "enroll", "revoke": "d1"}))
        .unwrap();
    let revoked = next(&client, "enroll");
    let ids: Vec<_> = revoked["devices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|device| device["deviceId"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["d2"]);
    // …and d1 is no longer enrolled; behind tailscale serve it is not
    // asked for a code.
    assert_eq!(
        ask("d1"),
        (200, json!({"enrolled": false, "codeRequired": false}))
    );
    // The record is gone from the state file too.
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(saved.as_array().unwrap().len(), 1);
    assert_eq!(saved[0]["deviceId"], "d2");
    assert_eq!(saved[0]["name"], Value::Null);

    // Revoking an id nothing is enrolled with says so.
    client
        .send(&json!({"type": "enroll", "revoke": "d1"}))
        .unwrap();
    let error = next(&client, "error");
    assert_eq!(error["message"], "no device is enrolled with that id");
}

/// Revoking a device drops its push subscriptions, and only those: the
/// revocation takes them with the device's record, as an owner change takes
/// them all.
#[test]
fn revoking_a_device_drops_its_push_subscriptions_and_leaves_the_others() {
    let (scratch, client, port, prefix) = serving("enrollpush");
    let here = (port, prefix.as_str());
    let subscribed = |n: u8| {
        http(
            here,
            "GET",
            &format!("/api/push?endpoint=https://push.invalid/send/{n}"),
            None,
            None,
        )
    };

    // One phone subscribes for its device; another's subscription names no
    // device, as a phone that never enrolled subscribes.
    assert_eq!(
        http(
            here,
            "POST",
            "/api/push",
            None,
            Some(&json!({"subscribe": subscription(1), "deviceId": "d1"}))
        ),
        (200, json!({"ok": true}))
    );
    assert_eq!(
        http(
            here,
            "POST",
            "/api/push",
            None,
            Some(&json!({"subscribe": subscription(2)}))
        ),
        (200, json!({"ok": true}))
    );
    assert_eq!(subscribed(1).1["subscribed"], json!(true));
    assert_eq!(subscribed(2).1["subscribed"], json!(true));

    // The phone enrolls with a code, then the Desktop revokes its device.
    client
        .send(&json!({"type": "enroll", "make": true}))
        .unwrap();
    let code = next(&client, "enroll")["pending"]["code"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        http(
            here,
            "POST",
            "/api/enroll",
            None,
            Some(&json!({"deviceId": "d1", "code": code}))
        ),
        (200, json!({"ok": true}))
    );
    client
        .send(&json!({"type": "enroll", "revoke": "d1"}))
        .unwrap();
    next(&client, "enroll");

    // Its subscription is gone, the other phone's stays.
    assert_eq!(subscribed(1).1["subscribed"], json!(false));
    assert_eq!(subscribed(2).1["subscribed"], json!(true));
    let kept: Value = serde_json::from_str(
        &std::fs::read_to_string(scratch.state().join("web-push.json")).unwrap(),
    )
    .unwrap();
    let endpoints: Vec<_> = kept
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["endpoint"].as_str().unwrap())
        .collect();
    assert_eq!(endpoints, ["https://push.invalid/send/2"]);

    // And the device is no longer enrolled.
    assert_eq!(
        http(here, "GET", "/api/enroll?deviceId=d1", None, None),
        (200, json!({"enrolled": false, "codeRequired": false}))
    );
}

/// Enrollment stays behind admission: a request phone access refuses — not
/// this machine's own name — is not told of enrollment, and the code it
/// never saw the owner's device still uses.
#[test]
fn an_unadmitted_request_is_not_told_of_enrollment_and_enrolls_nothing() {
    let (scratch, client, port, prefix) = serving("enrolladmit");
    let here = (port, prefix.as_str());
    client
        .send(&json!({"type": "enroll", "make": true}))
        .unwrap();
    let code = next(&client, "enroll")["pending"]["code"]
        .as_str()
        .unwrap()
        .to_string();

    // A page that renames itself elsewhere is refused, as every route is.
    let refused = http(
        here,
        "GET",
        "/api/enroll?deviceId=d1",
        Some("evil.example"),
        None,
    );
    assert_eq!(refused.0, 403);
    assert_eq!(
        refused.1["error"],
        "phone access answers only as this machine or its own tailnet name"
    );
    // The refusal wrote nothing: no record was made for it.
    assert!(!scratch.state().join("web-enrolled.json").exists());

    // The code is untouched: the owner's own device enrolls with it.
    assert_eq!(
        http(
            here,
            "POST",
            "/api/enroll",
            None,
            Some(&json!({"deviceId": "d1", "code": code}))
        ),
        (200, json!({"ok": true}))
    );
    assert_eq!(
        http(here, "GET", "/api/enroll?deviceId=d1", None, None),
        (200, json!({"enrolled": true, "codeRequired": false}))
    );
}

/// A code is asked of the phones of the owner's own proxy only: behind
/// `tailscale serve` the owner's Tailscale identity is what lets a phone
/// in, and the Desktop has no code block there, so a phone is not asked
/// for a code, enrolled or not. Behind the proxy one that isn't enrolled
/// is told a code is required
/// ([`the_whole_enrollment_flow_behind_the_owner_own_proxy`]).
#[test]
fn a_code_is_asked_only_behind_the_owner_own_proxy() {
    let (_scratch, client, port, prefix) = serving("enrollmode");
    let here = (port, prefix.as_str());

    // Behind tailscale serve (--web-local serves this machine's own
    // requests, as tailscale serve's reach the host): one that never
    // enrolled is not told a code is required.
    assert_eq!(
        http(here, "GET", "/api/enroll?deviceId=m1", None, None),
        (200, json!({"enrolled": false, "codeRequired": false}))
    );

    // A code the Desktop made still enrolls one: enrollment stays additive.
    client
        .send(&json!({"type": "enroll", "make": true}))
        .unwrap();
    let code = next(&client, "enroll")["pending"]["code"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        http(
            here,
            "POST",
            "/api/enroll",
            None,
            Some(&json!({"deviceId": "m1", "code": code}))
        ),
        (200, json!({"ok": true}))
    );
    assert_eq!(
        http(here, "GET", "/api/enroll?deviceId=m1", None, None),
        (200, json!({"enrolled": true, "codeRequired": false}))
    );
}

/// The whole enrollment behind the owner's own proxy, end to end over the
/// wire and the HTTP: the code made on the Desktop enrolls the phone that
/// enters it with the proxy's identity, the enrolled device is let in as
/// any admitted request is, a wrong code enrolls nothing, and revoking the
/// device takes its push subscriptions with it — the device is refused
/// afterwards, asking for a new code it can enroll with again. The code is
/// additive to the proxy's identity: without that header nothing is told of
/// enrollment and nothing enrolls, enrolled or not.
#[test]
fn the_whole_enrollment_flow_behind_the_owner_own_proxy() {
    let (scratch, client, port, prefix) = serving_with(
        "enrollproxy",
        &[
            "--web-identity-header=X-Auth-Email",
            "--web-owner=me@example.com",
        ],
    );
    let here = (port, prefix.as_str());
    // The identity header the owner's proxy sets, as its options name it.
    let owner = [("X-Auth-Email", "me@example.com")];
    let ask = |device: &str| {
        http_headers(
            here,
            "GET",
            &format!("/api/enroll?deviceId={device}"),
            None,
            &owner,
            None,
        )
    };
    let enter = |body: Value| http_headers(here, "POST", "/api/enroll", None, &owner, Some(&body));

    // Before any code, the phone is told a code is required — and a request
    // without the proxy's identity is refused before enrollment is asked of
    // it at all.
    assert_eq!(
        ask("p1"),
        (200, json!({"enrolled": false, "codeRequired": true}))
    );
    let unadmitted = http_headers(here, "GET", "/api/enroll?deviceId=p1", None, &[], None);
    assert_eq!(unadmitted.0, 403);
    assert_eq!(
        unadmitted.1["error"],
        "phone access answers through your proxy, to its owner"
    );

    // The Desktop makes a code: six digits, as the phone's own check says.
    client
        .send(&json!({"type": "enroll", "make": true}))
        .unwrap();
    let made = next(&client, "enroll");
    let code = made["pending"]["code"].as_str().unwrap().to_string();
    assert_eq!(code.len(), 6);
    assert!(code.bytes().all(|byte| byte.is_ascii_digit()));

    // A wrong code enrolls nothing and says so, while the code is still
    // pending…
    let wrong = if code == "000000" { "111111" } else { "000000" };
    let refused = enter(json!({"deviceId": "p2", "code": wrong}));
    assert_eq!(refused.0, 403);
    assert_eq!(
        refused.1["error"],
        "that code isn't right; make a new one on your computer"
    );
    assert_eq!(
        http_headers(here, "GET", "/api/enroll?deviceId=p2", None, &owner, None),
        (200, json!({"enrolled": false, "codeRequired": true}))
    );

    // The phone enrolls with the right one, behind the proxy, with the name
    // it gives.
    assert_eq!(
        enter(json!({"deviceId": "p1", "code": code, "name": "Pixel"})),
        (200, json!({"ok": true}))
    );
    // …and once used, the code enrolls nothing again: it is gone.
    let used = enter(json!({"deviceId": "p2", "code": code}));
    assert_eq!(used.0, 403);
    assert_eq!(
        used.1["error"],
        "no code is pending; make a new one on your computer"
    );
    assert_eq!(
        http_headers(here, "GET", "/api/enroll?deviceId=p2", None, &owner, None),
        (200, json!({"enrolled": false, "codeRequired": true}))
    );

    // The enrolled device passes admission as any admitted request does, and
    // is told it is enrolled; one without the proxy's identity is still
    // refused: the code is additive to the owner, not instead of it.
    assert_eq!(
        ask("p1"),
        (200, json!({"enrolled": true, "codeRequired": false}))
    );
    let unadmitted = http_headers(here, "GET", "/api/enroll?deviceId=p1", None, &[], None);
    assert_eq!(unadmitted.0, 403);
    assert_eq!(
        unadmitted.1["error"],
        "phone access answers through your proxy, to its owner"
    );

    // The phone subscribes for pushes for its device; a phone that never
    // enrolled subscribes for none in particular.
    assert_eq!(
        http_headers(
            here,
            "POST",
            "/api/push",
            None,
            &owner,
            Some(&json!({"subscribe": subscription(1), "deviceId": "p1"}))
        ),
        (200, json!({"ok": true}))
    );
    assert_eq!(
        http_headers(
            here,
            "POST",
            "/api/push",
            None,
            &owner,
            Some(&json!({"subscribe": subscription(2)}))
        ),
        (200, json!({"ok": true}))
    );
    let subscribed = |n: u8| {
        http_headers(
            here,
            "GET",
            &format!("/api/push?endpoint=https://push.invalid/send/{n}"),
            None,
            &owner,
            None,
        )
    };
    assert_eq!(subscribed(1).1["subscribed"], json!(true));
    assert_eq!(subscribed(2).1["subscribed"], json!(true));

    // The Desktop revokes the enrolled device: its record goes, and its push
    // subscriptions with it, and only those.
    client
        .send(&json!({"type": "enroll", "revoke": "p1"}))
        .unwrap();
    let revoked = next(&client, "enroll");
    assert_eq!(revoked["devices"], json!([]));
    // The device is refused afterwards, asking for a new code.
    assert_eq!(
        ask("p1"),
        (200, json!({"enrolled": false, "codeRequired": true}))
    );
    assert_eq!(subscribed(1).1["subscribed"], json!(false));
    assert_eq!(subscribed(2).1["subscribed"], json!(true));
    let kept: Value = serde_json::from_str(
        &std::fs::read_to_string(scratch.state().join("web-push.json")).unwrap(),
    )
    .unwrap();
    let endpoints: Vec<_> = kept
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["endpoint"].as_str().unwrap())
        .collect();
    assert_eq!(endpoints, ["https://push.invalid/send/2"]);
    // Its enrollment record is gone from the state file too.
    let enrolled: Value = serde_json::from_str(
        &std::fs::read_to_string(scratch.state().join("web-enrolled.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(enrolled, json!([]));

    // The refused device enrolls with a new code, as the refusal says.
    client
        .send(&json!({"type": "enroll", "make": true}))
        .unwrap();
    let made = next(&client, "enroll");
    let fresh = made["pending"]["code"].as_str().unwrap().to_string();
    assert_eq!(
        enter(json!({"deviceId": "p1", "code": fresh})),
        (200, json!({"ok": true}))
    );
    assert_eq!(
        ask("p1"),
        (200, json!({"enrolled": true, "codeRequired": false}))
    );
}
