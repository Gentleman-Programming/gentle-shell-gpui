//! The preview gateway reaching another machine's port, end to end: the
//! host's gateway proxies the port its `__gentle_target` cookie names on a
//! machine of its list reached over a stand-in `ssh`, through a stream of
//! that machine's server of its own (`tcp_open`), with the same rewriting,
//! framing, picker and refusals as for this machine. The "dev server" is a
//! stub HTTP server on a loopback port; the other machine's server runs
//! from another state folder on this one.
#![cfg(unix)]

use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use pi_rpc::remote::relay;
use pi_rpc::remote::{Connection, Stream, plain};
use serde_json::{Value, json};

const SERVER: &str = env!("CARGO_BIN_EXE_gentle-shell-server");

/// A temporary home for a server's state and a stand-in agent; the server
/// is stopped and the folder removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        // Short: the socket path must fit in sun_path.
        let dir = std::env::temp_dir().join(format!("grg-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("app")).unwrap();
        let agent = dir.join("gentle-shell");
        std::fs::write(&agent, "#!/bin/sh\nexit 0\n").unwrap();
        executable(&agent);
        Self(dir)
    }

    fn command(&self, arg: &str) -> Command {
        let mut command = Command::new(SERVER);
        command
            .arg(arg)
            .env("GENTLE_SHELL_SERVER_DIR", self.0.join("state"))
            .env("GENTLE_SHELL_BIN", self.0.join("gentle-shell"))
            // The desktop app's folder: never the real one.
            .env("GENTLE_SHELL_GPUI_DATA_DIR", self.0.join("app"))
            // No Tailscale.
            .env("GENTLE_SHELL_TAILSCALE", self.0.join("no-tailscale"));
        for key in relay::LAUNCH_ENV {
            command.env_remove(key);
        }
        command
    }

    fn start(&self, args: &[String], env: &[(&str, &Path)]) {
        let started = self
            .command("start")
            .args(args)
            .envs(env.iter().map(|(key, value)| (*key, value)))
            .output()
            .unwrap();
        assert!(started.status.success(), "{started:?}");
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
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = self.command("stop").output();
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A loopback port nothing listens on, from 12500-14999: below every
/// system's ephemeral range (Linux 32768-60999, macOS 49152-65535), where
/// port 0 and outgoing connections take theirs, so none of those lands on
/// it meanwhile. The other test files pick theirs apart: gateway.rs
/// 10000-12499, previews.rs 15000-17499, tcp.rs 17500-19999, server.rs
/// 20000-29999. Still only free when looked at: what binds it itself
/// takes [`bind_free`].
fn free_port() -> u16 {
    static CALLS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let call = CALLS.fetch_add(1, Ordering::SeqCst);
    let start = ((std::process::id() + call * 101) % 2_500) as u16;
    (0..2_500)
        .map(|step| 12_500 + (start + step * 7) % 2_500)
        .find(|port| TcpStream::connect(("127.0.0.1", *port)).is_err())
        .expect("a free port")
}

/// A loopback listener on a [`free_port`], another one when something took
/// that port first.
fn bind_free() -> TcpListener {
    for _ in 0..100 {
        if let Ok(listener) = TcpListener::bind(("127.0.0.1", free_port())) {
            return listener;
        }
    }
    panic!("no free port could be bound");
}

/// Wait up to ten seconds for `done`.
fn wait_for(what: &str, done: impl Fn() -> bool) {
    let until = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < until, "{what} never happened");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A host with phone access (`--web-local`) and its gateway, whose list
/// has `box` (a server of today, from its own state folder) and `legacy`
/// (one too old to open ports), both reached over a stand-in `ssh` that
/// writes a line to `bin/ssh.log` each time it runs (to read when a test
/// fails), and keeps what each run to `box` was sent in a file of its own
/// in `runs`.
struct Machines {
    _host: Scratch,
    _other: Scratch,
    gateway: u16,
    /// The host's gateway's key, as `api/previews` hands it to the phone.
    gateway_key: String,
    client: Connection,
    runs: PathBuf,
}

impl Machines {
    /// The cookies that name `port` on `machine`, with the gateway's key, as
    /// the gateway sets them.
    fn cookie_for(&self, machine: &str, port: u16) -> String {
        self.cookies(&format!("{machine}:{port}"))
    }

    /// The cookies that name `named`, signed.
    fn cookies(&self, named: &str) -> String {
        format!(
            "Cookie: __gentle_key={}; __gentle_target={}\r\n",
            self.gateway_key,
            self.signed(named)
        )
    }

    /// `box`'s desktop app's record of its device hub: `text`, or none.
    fn hub_record(&self, text: Option<&str>) {
        let devices = self._other.0.join("app/devices");
        std::fs::create_dir_all(&devices).unwrap();
        let record = devices.join("hub.json");
        match text {
            Some(text) => std::fs::write(record, text).unwrap(),
            None => std::fs::remove_file(record).unwrap(),
        }
    }

    /// The `__gentle_target` value `named` (`<machine>:<port>`, the machine
    /// id percent-encoded), signed as the gateway signs it with its key:
    /// `<named>:<HMAC-SHA256 of named, keyed by the key's text, in lowercase
    /// hex>`.
    fn signed(&self, named: &str) -> String {
        use ring::hmac;
        let signature = hmac::sign(
            &hmac::Key::new(hmac::HMAC_SHA256, self.gateway_key.as_bytes()),
            named.as_bytes(),
        );
        let hex: String = signature
            .as_ref()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        format!("{named}:{hex}")
    }
}

fn machines(name: &str) -> Machines {
    machines_with(name, &[])
}

/// [`machines`], `box`'s server started with `other_args`.
fn machines_with(name: &str, other_args: &[String]) -> Machines {
    let other = Scratch::new(&format!("{name}b"));
    let host = Scratch::new(&format!("{name}h"));
    let bin = host.0.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::os::unix::fs::symlink(SERVER, bin.join("gentle-shell-server")).unwrap();
    let ssh = bin.join("ssh");
    let runs = bin.join("runs");
    std::fs::create_dir_all(&runs).unwrap();
    // A run to `box` copies what it is sent to a file of its own on its
    // way to the server (through a FIFO, so the server is still what the
    // host's `ssh` process is, and what it kills).
    std::fs::write(
        &ssh,
        format!(
            "#!/bin/sh\necho \"$*\" >> '{log}'\nfor last; do :; done\n\
             case \"$*\" in\n\
               *me@legacy*)\n\
                 read -r hello || exit 1\n\
                 printf '%s\\n' '{{\"type\":\"hello\",\"version\":1}}'\n\
                 while read -r unexpected; do echo \"relay: $unexpected\" >> '{log}'; done\n\
                 exit 0 ;;\n\
             esac\n\
             export GENTLE_SHELL_SERVER_DIR='{other}' GENTLE_SHELL_BIN='{agent}'\n\
             run=$(mktemp '{runs}/run.XXXXXX') || exit 1\n\
             mkfifo \"$run.in\" || exit 1\n\
             exec 3<&0\n\
             tee \"$run\" <&3 >\"$run.in\" &\n\
             exec sh -c \"$last\" <\"$run.in\" 3<&-\n",
            log = bin.join("ssh.log").display(),
            runs = runs.display(),
            other = other.0.join("state").display(),
            agent = other.0.join("gentle-shell").display(),
        ),
    )
    .unwrap();
    // The login shell the server reads its search PATH from.
    let shell = bin.join("login-shell");
    std::fs::write(
        &shell,
        format!(
            "#!/bin/sh\nprintf '__GENTLE_PATH_START__%s__GENTLE_PATH_END__' '{}:/usr/bin:/bin'\n",
            bin.display()
        ),
    )
    .unwrap();
    for script in [&ssh, &shell] {
        executable(script);
    }
    // The other machine's server, as its own account runs it.
    other.start(other_args, &[]);

    let gateway = free_port();
    let path = PathBuf::from(format!("{}:/usr/bin:/bin", bin.display()));
    host.start(
        &[
            format!("--web={}", free_port()),
            format!("--web-gateway={gateway}"),
            "--web-local".into(),
        ],
        &[("PATH", &path), ("SHELL", &shell)],
    );
    let client = host.client();
    let entry = |name: &str| {
        json!({"name": name, "host": format!("me@{name}"), "port": 22,
            "fingerprint": format!("ssh://me@{name}")})
    };
    client
        .send(&relay::make_host(&[entry("box"), entry("legacy")]))
        .unwrap();
    wait_for("the gateway listens", || {
        TcpStream::connect(("127.0.0.1", gateway)).is_ok()
    });
    let key = std::fs::read_to_string(host.0.join("state/gateway-key"))
        .expect("the gateway's key is saved")
        .trim()
        .to_string();
    assert_eq!(key.len(), 64, "{key}");
    Machines {
        _host: host,
        _other: other,
        gateway,
        gateway_key: key,
        client,
        runs,
    }
}

fn text(answer: &[u8]) -> String {
    String::from_utf8_lossy(answer).into_owned()
}

/// `request` as sent to loopback `port`: the whole answer, which must end
/// with the connection closed, not merely go quiet.
fn closed(port: u16, request: &[u8]) -> Vec<u8> {
    let mut socket = TcpStream::connect(("127.0.0.1", port)).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(40)))
        .unwrap();
    socket.write_all(request).unwrap();
    let mut answer = Vec::new();
    match socket.read_to_end(&mut answer) {
        Ok(_) => answer,
        Err(error) => panic!("not closed ({error}) after {}", text(&answer)),
    }
}

fn status(answer: &[u8]) -> u16 {
    text(answer)
        .split(' ')
        .nth(1)
        .and_then(|status| status.parse().ok())
        .unwrap_or_else(|| panic!("not an HTTP answer: {}", text(answer)))
}

fn body(answer: &[u8]) -> String {
    text(answer).split_once("\r\n\r\n").unwrap().1.to_string()
}

/// What the stub dev server answers a plain request with, close-delimited.
const UPSTREAM_ANSWER: &[u8] =
    b"HTTP/1.1 207 Multi-Status\r\nContent-Type: text/plain\r\nX-Up: yes\r\n\r\nbody from upstream\x00\xff";

/// [`UPSTREAM_ANSWER`] as the gateway passes it on: its connection closes.
const CLOSED_ANSWER: &[u8] =
    b"HTTP/1.1 207 Multi-Status\r\nContent-Type: text/plain\r\nX-Up: yes\r\n\
    Cache-Control: no-store\r\nConnection: close\r\n\r\nbody from upstream\x00\xff";

/// The page the stub serves at `/doc`, and as the gateway passes it on.
const PAGE: &str = "<!doctype html><html><head><title>Remote</title></head><body>hi</body></html>";
const PICKED_PAGE: &str = "<!doctype html><html><head>\
    <script src=\"/__gentle/picker.js\" defer></script><title>Remote</title></head>\
    <body>hi</body></html>";

/// `/big`'s body: more than one piece of a stream.
fn big() -> Vec<u8> {
    (0..100_000u32).map(|i| (i * 7 % 256) as u8).collect()
}

/// A stub dev server on a loopback port that keeps reading requests on a
/// connection, each one's head and body sent on its channel: a WebSocket
/// upgrade gets 101, `hello` and an echo of what follows; `/doc` gets
/// [`PAGE`] and `/big` [`big`], by length, the connection kept; anything
/// else [`UPSTREAM_ANSWER`], closed. `ended` counts the connections that
/// ended.
struct DevServer {
    port: u16,
    heads: mpsc::Receiver<String>,
    ended: Arc<AtomicUsize>,
}

fn read_request(socket: &mut TcpStream, buffer: &mut Vec<u8>) -> Option<String> {
    let mut chunk = [0u8; 4096];
    let mut more = |buffer: &mut Vec<u8>| match socket.read(&mut chunk) {
        Ok(0) | Err(_) => None,
        Ok(read) => {
            buffer.extend_from_slice(&chunk[..read]);
            Some(())
        }
    };
    let head_end = loop {
        if let Some(at) = buffer.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
        more(buffer)?;
    };
    let head = String::from_utf8_lossy(&buffer[..head_end]).into_owned();
    let length = head
        .lines()
        .find_map(|line| line.strip_prefix("Content-Length: "))
        .map_or(0, |length| length.trim().parse::<usize>().unwrap());
    while buffer.len() < head_end + length {
        more(buffer)?;
    }
    let request = String::from_utf8_lossy(&buffer[..head_end + length]).into_owned();
    buffer.drain(..head_end + length);
    Some(request)
}

impl DevServer {
    fn start() -> Self {
        let listener = bind_free();
        let port = listener.local_addr().unwrap().port();
        let (sent, heads) = mpsc::channel();
        let ended = Arc::new(AtomicUsize::new(0));
        let counted = ended.clone();
        std::thread::spawn(move || {
            // A failed accept (a client gone before it was taken) is no
            // reason to stop listening.
            for mut socket in listener.incoming().flatten() {
                let (sent, counted) = (sent.clone(), counted.clone());
                std::thread::spawn(move || {
                    if serve_dev(&mut socket, &sent) {
                        counted.fetch_add(1, Ordering::SeqCst);
                    }
                });
            }
        });
        Self { port, heads, ended }
    }

    fn next(&self) -> String {
        self.heads
            .recv_timeout(Duration::from_secs(20))
            .expect("the request reached the dev server")
    }

    fn untouched(&self) {
        assert_eq!(
            self.heads.recv_timeout(Duration::from_millis(500)).ok(),
            None
        );
    }
}

/// Whether `request` came through the gateway, which names the port as on
/// its own machine, from these tests, which send no `User-Agent`: not
/// another program of this machine probing loopback ports (one sends `GET /`
/// with a Go client's), which the tests don't count.
fn through_gateway(request: &str) -> bool {
    let request = request.to_ascii_lowercase();
    // Other servers on this machine probe every loopback listener for
    // previews (`GET / HTTP/1.0`, no user agent); the gateway forwards
    // only what the tests send, all HTTP/1.1.
    request.contains("\r\nhost: localhost:")
        && !request.contains("\r\nuser-agent:")
        && !request.starts_with("get / http/1.0\r\n")
}

/// Serve one connection of the dev server; whether it came through the
/// gateway.
fn serve_dev(socket: &mut TcpStream, sent: &mpsc::Sender<String>) -> bool {
    let mut buffer = Vec::new();
    while let Some(request) = read_request(socket, &mut buffer) {
        if !through_gateway(&request) {
            let _ = socket.write_all(UPSTREAM_ANSWER);
            return false;
        }
        let _ = sent.send(request.clone());
        let path = request.split(' ').nth(1).unwrap().to_string();
        if request.contains("\r\nUpgrade: websocket\r\n") {
            let _ = socket.write_all(
                b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\
                  Connection: Upgrade\r\n\r\nhello",
            );
            let _ = socket.write_all(&buffer);
            let _ = std::io::copy(&mut socket.try_clone().unwrap(), socket);
            return true;
        }
        let by_length = |kind: &str, body: &[u8]| {
            let mut answer = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\
                 Connection: keep-alive\r\n\r\n",
                body.len()
            )
            .into_bytes();
            answer.extend_from_slice(body);
            answer
        };
        let answer = match path.as_str() {
            "/doc" => by_length("text/html", PAGE.as_bytes()),
            "/big" => by_length("application/octet-stream", &big()),
            _ => {
                let _ = socket.write_all(UPSTREAM_ANSWER);
                return true;
            }
        };
        if socket.write_all(&answer).is_err() {
            return true;
        }
    }
    true
}

/// The cookie that names `port` on `box`, as the gateway sets it.
const BOX: &str = "ssh%3A%2F%2Fme%40box";

/// The owner opens a port of another machine of the host's list and gets
/// it as it would one of this machine: the request rewritten as if made
/// there, the answer byte for byte (but for its connection, which closes),
/// one request per connection, a page with the picker, a WebSocket spliced
/// both ways until the phone leaves, which closes the dev server's
/// connection too.
#[test]
fn the_gateway_previews_a_port_of_another_machine() {
    let machines = machines("rgw");
    let (gateway, dev) = (machines.gateway, DevServer::start());
    let up = dev.port;
    let host = format!("Host: 127.0.0.1:{gateway}\r\n");
    let key = &machines.gateway_key;
    let chosen = machines.signed(&format!("{BOX}:{up}"));
    let cookie = format!("Cookie: a=1; __gentle_target={chosen}; __gentle_key={key}; b=2\r\n");
    let smuggled = "GET /x HTTP/1.1\r\nHost: evil.example\r\n\r\n";

    let answer = closed(
        gateway,
        format!(
            "GET /__gentle/open?machine={BOX}&port={up}&key={key}&path=%2Fapp HTTP/1.1\r\n\
             {host}\r\n"
        )
        .as_bytes(),
    );
    let said = text(&answer);
    assert_eq!(status(&answer), 303, "{said}");
    assert!(said.contains("\r\nLocation: /app\r\n"), "{said}");
    assert!(
        said.contains(&format!(
            "\r\nSet-Cookie: __gentle_target={chosen}; Path=/; HttpOnly; SameSite=Lax\r\n"
        )),
        "{said}"
    );
    assert!(
        said.contains(&format!(
            "\r\nSet-Cookie: __gentle_key={key}; Path=/; HttpOnly; SameSite=Lax\r\n"
        )),
        "{said}"
    );

    // As if made on that machine, and the answer as it was.
    let answer = closed(
        gateway,
        format!(
            "GET /src/main.ts?v=1 HTTP/1.1\r\n{host}Origin: http://127.0.0.1:{gateway}\r\n\
             {cookie}X-Custom: kept\r\nConnection: keep-alive\r\n\r\n{smuggled}"
        )
        .as_bytes(),
    );
    assert_eq!(answer, CLOSED_ANSWER, "{}", text(&answer));
    assert_eq!(
        dev.next(),
        format!(
            "GET /src/main.ts?v=1 HTTP/1.1\r\nHost: localhost:{up}\r\n\
             Origin: http://localhost:{up}\r\nCookie: a=1; b=2\r\nX-Custom: kept\r\n\
             Connection: close\r\n\r\n"
        )
    );
    dev.untouched();
    // A body goes along, and nothing after it; a long answer comes whole.
    let answer = closed(
        gateway,
        format!(
            "POST /big HTTP/1.1\r\n{host}{cookie}Content-Length: 5\r\nConnection: close\r\n\r\nhello{smuggled}"
        )
            .as_bytes(),
    );
    let mut expected = b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\n\
        Content-Length: 100000\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n"
        .to_vec();
    expected.extend_from_slice(&big());
    assert!(
        answer == expected,
        "{}",
        text(&answer[..answer.len().min(300)])
    );
    assert!(
        dev.next()
            .ends_with("Content-Length: 5\r\nConnection: close\r\n\r\nhello")
    );
    dev.untouched();

    // A page the browser loads gets the picker.
    let answer = closed(
        gateway,
        format!(
            "GET /doc HTTP/1.1\r\n{host}{cookie}Sec-Fetch-Dest: document\r\nConnection: close\r\n\
             Accept-Encoding: gzip\r\n\r\n"
        )
        .as_bytes(),
    );
    assert_eq!(
        text(&answer),
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nCache-Control: no-store\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{PICKED_PAGE}",
            PICKED_PAGE.len()
        )
    );
    assert!(dev.next().contains("\r\nAccept-Encoding: identity\r\n"));

    // A WebSocket: 101, then bytes both ways; the phone leaving closes the
    // dev server's connection.
    let before = dev.ended.load(Ordering::SeqCst);
    let mut socket = TcpStream::connect(("127.0.0.1", gateway)).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(40)))
        .unwrap();
    write!(
        socket,
        "GET /hmr HTTP/1.1\r\n{host}{cookie}Upgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Key: abc\r\n\r\n"
    )
    .unwrap();
    let read_until = |socket: &mut TcpStream, end: &str| {
        let mut got = Vec::new();
        let mut chunk = [0u8; 1024];
        while !text(&got).ends_with(end) {
            let read = socket.read(&mut chunk).unwrap();
            assert!(read > 0, "closed after {}", text(&got));
            got.extend_from_slice(&chunk[..read]);
        }
        text(&got)
    };
    let upgraded = read_until(&mut socket, "hello");
    assert!(
        upgraded.starts_with("HTTP/1.1 101 Switching Protocols\r\n"),
        "{upgraded}"
    );
    assert_eq!(
        dev.next(),
        format!(
            "GET /hmr HTTP/1.1\r\nHost: localhost:{up}\r\nCookie: a=1; b=2\r\n\
             Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: abc\r\n\r\n"
        )
    );
    for message in ["one", "two"] {
        socket.write_all(message.as_bytes()).unwrap();
        assert_eq!(read_until(&mut socket, message), message);
    }
    drop(socket);
    wait_for("the dev server's connection closed", || {
        dev.ended.load(Ordering::SeqCst) > before
    });
}

/// Another machine's preview is refused as this machine's is: port 0, a
/// machine the host doesn't follow (404), one whose server is too old to
/// open ports (501), a port nothing answers on there (502), an id that
/// isn't one, another site's page; and none of them reaches a dev server.
#[test]
fn the_gateway_refuses_what_another_machine_cant_preview() {
    let machines = machines("rgr");
    let (gateway, dev) = (machines.gateway, DevServer::start());
    let up = dev.port;
    let host = format!("Host: 127.0.0.1:{gateway}\r\n");
    let key = &machines.gateway_key;
    let open = |query: &str| {
        closed(
            gateway,
            format!("GET /__gentle/open?{query}&key={key} HTTP/1.1\r\n{host}\r\n").as_bytes(),
        )
    };
    let get = |named: &str, more: &str| {
        closed(
            gateway,
            format!(
                "GET / HTTP/1.1\r\n{host}Cookie: __gentle_key={key}; __gentle_target={}\r\n\
                 {more}\r\n",
                machines.signed(named)
            )
            .as_bytes(),
        )
    };
    let error = |answer: &[u8]| serde_json::from_str::<Value>(&body(answer)).unwrap();

    // Port 0.
    let answer = open(&format!("machine={BOX}&port=0"));
    assert_eq!(status(&answer), 403, "{}", text(&answer));
    let answer = get(&format!("{BOX}:0"), "");
    assert_eq!(status(&answer), 403, "{}", text(&answer));
    // A machine the host doesn't follow.
    let nobody = "ssh%3A%2F%2Fme%40nobody";
    for answer in [
        open(&format!("machine={nobody}&port={up}")),
        get(&format!("{nobody}:{up}"), ""),
    ] {
        assert_eq!(status(&answer), 404, "{}", text(&answer));
        assert_eq!(
            error(&answer),
            json!({"error": "there is no machine \"ssh://me@nobody\""})
        );
    }
    // An id that isn't one: a line break, or a cookie not as the gateway
    // writes it.
    let answer = open(&format!("machine=box%0D%0ASet-Cookie:x&port={up}"));
    assert_eq!(status(&answer), 400, "{}", text(&answer));
    let answer = get(&format!("ssh://me@box:{up}"), "");
    assert_eq!(status(&answer), 409, "{}", text(&answer));
    // Another site's page.
    let answer = get(
        &format!("{BOX}:{up}"),
        "Origin: https://other.tail1234.ts.net\r\n",
    );
    assert_eq!(status(&answer), 403, "{}", text(&answer));
    // A port nothing answers on there: that machine's server says so, of
    // that machine.
    let nothing = free_port();
    let answer = get(&format!("{BOX}:{nothing}"), "");
    assert_eq!(status(&answer), 502, "{}", text(&answer));
    assert_eq!(
        error(&answer),
        json!({"error": format!("nothing answers on port {nothing} of that machine")})
    );
    // A server too old to open ports.
    let legacy = "ssh%3A%2F%2Fme%40legacy";
    let answer = get(&format!("{legacy}:{up}"), "");
    assert_eq!(status(&answer), 501, "{}", text(&answer));
    assert_eq!(
        error(&answer),
        json!({"error": "its gentle-shell-server is too old for previews"})
    );
    dev.untouched();
}

/// How many connections of their own the host's gateway reached `box`
/// over for streams: the `ssh` runs to it that were sent a `tcp_open`.
/// Runs that follow the machine itself (what the host keeps connected,
/// tried again whenever it likes) never are, so this counts exactly what
/// the requests under test started: once a request was answered, the
/// `tcp_open` it needed is in its run's file (copied on its way).
fn stream_runs(machines: &Machines) -> usize {
    std::fs::read_dir(&machines.runs)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        // Not the FIFOs, which would wait for a writer.
        .filter(|path| path.extension().is_none_or(|extension| extension != "in"))
        .filter(|path| {
            std::fs::read_to_string(path)
                .unwrap_or_default()
                .contains("\"tcp_open\"")
        })
        .count()
}

/// A loopback listener serving each connection with `serve` on a thread of
/// its own: its port, and how many of its connections that came through the
/// gateway (`serve` says) ended.
fn custom(serve: fn(TcpStream) -> bool) -> (u16, Arc<AtomicUsize>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let ended = Arc::new(AtomicUsize::new(0));
    let counted = ended.clone();
    std::thread::spawn(move || {
        for socket in listener.incoming().flatten() {
            let counted = counted.clone();
            std::thread::spawn(move || {
                if serve(socket) {
                    counted.fetch_add(1, Ordering::SeqCst);
                }
            });
        }
    });
    (port, ended)
}

/// Read a request's head, then answer forever, until the write fails;
/// whether it came through the gateway.
fn endless(mut socket: TcpStream) -> bool {
    match read_request(&mut socket, &mut Vec::new()) {
        Some(request) if through_gateway(&request) => {}
        _ => return false,
    }
    let _ = socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\n\r\n");
    let chunk = vec![b'x'; 16 * 1024];
    while socket.write_all(&chunk).is_ok() {}
    true
}

/// Read bytes from `socket` until they end with `end`.
fn read_until(socket: &mut TcpStream, end: &str) -> String {
    let mut got = Vec::new();
    let mut chunk = [0u8; 1024];
    while !text(&got).ends_with(end) {
        let read = socket.read(&mut chunk).unwrap();
        assert!(read > 0, "closed after {}", text(&got));
        got.extend_from_slice(&chunk[..read]);
    }
    text(&got)
}

/// `/big` as the gateway passes it on.
fn big_answer() -> Vec<u8> {
    let mut expected = b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\n\
        Content-Length: 100000\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n"
        .to_vec();
    expected.extend_from_slice(&big());
    expected
}

/// A stand-in device hub of `box`: its page, 101 and an echo for a
/// WebSocket, what runs (`list`, as `/api/devices` says it now; `None`, it
/// says nothing), and 200 for the rest. What it was asked, but for that
/// list; and how many connections it took and how many of them ended.
struct DeviceHub {
    port: u16,
    list: Arc<Mutex<Option<String>>>,
    asked: mpsc::Receiver<String>,
    taken: Arc<AtomicUsize>,
    ended: Arc<AtomicUsize>,
}

const HUB_PAGE: &str = "<!doctype html><html><head></head><body>hub</body></html>";

impl DeviceHub {
    fn start() -> Self {
        let listener = bind_free();
        let port = listener.local_addr().unwrap().port();
        let (sent, asked) = mpsc::channel();
        let list = Arc::new(Mutex::new(None));
        let (taken, ended) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let (listed, took, over) = (list.clone(), taken.clone(), ended.clone());
        std::thread::spawn(move || {
            for mut socket in listener.incoming().flatten() {
                took.fetch_add(1, Ordering::SeqCst);
                let (sent, listed, over) = (sent.clone(), listed.clone(), over.clone());
                std::thread::spawn(move || {
                    serve_hub(&mut socket, &sent, &listed);
                    over.fetch_add(1, Ordering::SeqCst);
                });
            }
        });
        Self {
            port,
            list,
            asked,
            taken,
            ended,
        }
    }

    /// Only `ids` run on it from now on.
    fn runs(&self, ids: &[&str]) {
        let booted: Vec<Value> = ids
            .iter()
            .map(|id| json!({"id": id, "name": id, "booted": true}))
            .collect();
        *self.list.lock().unwrap() =
            Some(json!({"simulators": booted, "emulators": []}).to_string());
    }

    fn next(&self) -> String {
        self.asked
            .recv_timeout(Duration::from_secs(20))
            .expect("the request reached the hub")
    }

    /// Nothing was asked of it, and no connection to it is left open.
    fn left_alone(&self) {
        wait_for("every connection to the hub closed", || {
            self.ended.load(Ordering::SeqCst) == self.taken.load(Ordering::SeqCst)
        });
        assert_eq!(self.asked.try_recv().ok(), None);
    }
}

fn serve_hub(socket: &mut TcpStream, sent: &mpsc::Sender<String>, list: &Mutex<Option<String>>) {
    let Some(request) = read_request(socket, &mut Vec::new()) else {
        return;
    };
    if request.starts_with("GET /api/devices?booted=1 ") {
        let Some(list) = list.lock().unwrap().clone() else {
            // Says nothing until it is let go.
            let _ = socket.read(&mut [0u8; 1]);
            return;
        };
        let _ = write!(socket, "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{list}");
        return;
    }
    if request.starts_with("GET /readyz ") {
        let _ = socket.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{}");
        return;
    }
    if !through_gateway(&request) {
        return;
    }
    let _ = sent.send(request.clone());
    if request.contains("\r\nUpgrade: websocket\r\n") {
        let _ = socket.write_all(
            b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\
              Connection: Upgrade\r\n\r\nhello",
        );
        let _ = std::io::copy(&mut socket.try_clone().unwrap(), socket);
        return;
    }
    let (kind, body) = if request.starts_with("GET / ") {
        ("text/html", HUB_PAGE)
    } else {
        ("application/json", "{}")
    };
    let _ = write!(
        socket,
        "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
}

/// Another machine's device hub is only watched and touched through the
/// host's gateway, as this machine's is: that machine says which port is
/// its hub as each stream opens, so nothing of a refused request reaches
/// it, and its place is free again; a hub on no device and a device on what
/// isn't the hub are refused alike, and when that machine can't tell,
/// nothing opens.
#[test]
fn another_machines_device_hub_is_only_watched_and_touched() {
    const DEVICE: &str = "72136A55-52B0-4F09-816E-5F8C6B19C9BA";
    const OTHER: &str = "F0641277-D996-439D-9639-5E68C8634C01";
    let machines = machines("rhb");
    let (gateway, dev, hub) = (machines.gateway, DevServer::start(), DeviceHub::start());
    hub.runs(&[DEVICE]);
    machines.hub_record(Some(&json!({"port": hub.port, "pid": 1}).to_string()));
    let host = format!("Host: 127.0.0.1:{gateway}\r\n");
    let ask = |named: &str, head: &str, more: &str| {
        let request = format!(
            "{head} HTTP/1.1\r\n{host}{}{more}\r\n",
            machines.cookies(named)
        );
        closed(gateway, request.as_bytes())
    };
    let refused = |answer: &[u8], code: u16, why: &str| {
        assert_eq!(status(answer), code, "{}", text(answer));
        assert_eq!(
            serde_json::from_str::<Value>(&body(answer)).unwrap(),
            json!({"error": why})
        );
    };
    let bare = format!("{BOX}:{}", hub.port);
    let pinned = format!("{bare}~{DEVICE}");

    // Its page, pinned; its state; its touches.
    let answer = ask(&pinned, "GET /", "Connection: close\r\n");
    assert_eq!(
        body(&answer),
        HUB_PAGE.replacen(
            "<head>",
            &format!(
                "<head><script>window.__EXPO_DEVICE_HUB_SINGLE_DEVICE__=\"{DEVICE}\";</script>"
            ),
            1
        ),
        "{}",
        text(&answer)
    );
    assert!(hub.next().starts_with("GET / HTTP/1.1\r\n"));
    let state = format!("GET /vendor/serve-sim/api?device={DEVICE}");
    let answer = ask(&pinned, &state, "Connection: close\r\n");
    assert_eq!((status(&answer), body(&answer).as_str()), (200, "{}"));
    assert!(hub.next().starts_with(&state));
    let mut socket = TcpStream::connect(("127.0.0.1", gateway)).unwrap();
    write!(
        socket,
        "GET /vendor/serve-sim/helper/ws?device={DEVICE} HTTP/1.1\r\n{host}{}\
         Upgrade: websocket\r\nConnection: Upgrade\r\n\r\n",
        machines.cookies(&pinned)
    )
    .unwrap();
    read_until(&mut socket, "hello");
    socket.write_all(b"touch").unwrap();
    read_until(&mut socket, "touch");
    drop(socket);
    hub.next();
    // Shown, running: asked as the gateway writes it.
    let start = "POST /vendor/serve-sim/grid/api/start";
    let sent = format!("{{\"udid\":\"{OTHER}\"}}");
    let answer = ask(
        &pinned,
        start,
        &format!("Content-Length: {}\r\n\r\n{sent}", sent.len()),
    );
    assert_eq!(status(&answer), 200, "{}", text(&answer));
    let asked = hub.next();
    assert!(
        asked.ends_with(&format!("\r\n\r\n{{\"udid\":\"{DEVICE}\"}}")),
        "{asked}"
    );
    hub.left_alone();

    // What manages a device, another device, and the hub on none.
    let only = format!("the device hub only shows, and passes touches to, {DEVICE} here");
    for head in [
        "POST /api/devices/boot".to_string(),
        "POST /api/devices/shutdown".into(),
        format!("GET /vendor/serve-sim/api?device={OTHER}"),
    ] {
        refused(&ask(&pinned, &head, "Content-Length: 0\r\n"), 403, &only);
    }
    // More than every place streams to that machine have, one after
    // another: each gives its own back.
    let unpinned = "the device hub opens only on a running device";
    for _ in 0..140 {
        let answer = ask(&bare, "POST /api/devices/boot", "Content-Length: 0\r\n");
        refused(&answer, 403, unpinned);
    }
    hub.left_alone();
    // A device on a dev server there.
    refused(
        &ask(&format!("{BOX}:{}~{DEVICE}", dev.port), "GET /", ""),
        403,
        &format!("the device hub isn't on port {} any more", dev.port),
    );
    dev.untouched();

    // That machine can't read its record: any port may be the hub's.
    machines.hub_record(Some("{"));
    for (named, port) in [
        (bare.clone(), hub.port),
        (pinned.clone(), hub.port),
        (format!("{BOX}:{}", dev.port), dev.port),
    ] {
        refused(
            &ask(&named, "GET /", ""),
            502,
            &format!("that machine can't tell whether port {port} is its device hub"),
        );
    }
    hub.left_alone();
    dev.untouched();
    // No hub at all: a port is a server's.
    machines.hub_record(None);
    let answer = ask(&format!("{BOX}:{}", dev.port), "GET /x", "");
    assert_eq!(answer, CLOSED_ANSWER, "{}", text(&answer));
}

/// Another machine's simulator is only shown while it runs, asked of its
/// hub as its video would start: one that stopped since that machine last
/// listed it isn't started, nor one of a hub that doesn't say.
#[test]
fn another_machines_stopped_device_is_not_started() {
    const DEVICE: &str = "72136A55-52B0-4F09-816E-5F8C6B19C9BA";
    let machines = machines("rhs");
    let (gateway, hub) = (machines.gateway, DeviceHub::start());
    hub.runs(&[DEVICE]);
    machines.hub_record(Some(&json!({"port": hub.port, "pid": 1}).to_string()));
    let other = machines._other.client();
    let listed = || {
        other.send(&relay::previews("p")).unwrap();
        let incoming = other.incoming();
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            match incoming.try_recv() {
                Ok(message) if message["type"] == "previews_result" => {
                    break message["entry"]["devices"]["booted"][0]["id"].clone();
                }
                Ok(_) => {}
                Err(_) => {
                    assert!(Instant::now() < until, "no previews came");
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
        }
    };
    wait_for("that machine lists the device", || listed() == DEVICE);
    let start = || {
        closed(
            gateway,
            format!(
                "POST /vendor/serve-sim/grid/api/start HTTP/1.1\r\nHost: 127.0.0.1:{gateway}\r\n\
                 {}Content-Length: 0\r\n\r\n",
                machines.cookies(&format!("{BOX}:{}~{DEVICE}", hub.port))
            )
            .as_bytes(),
        )
    };
    hub.runs(&[]);
    let answer = start();
    assert_eq!(status(&answer), 403, "{}", text(&answer));
    assert_eq!(
        body(&answer),
        format!("{{\"error\":\"the device hub doesn't start {DEVICE} here\"}}")
    );
    hub.left_alone();
    // It says nothing: not known, so not started, and let go of.
    *hub.list.lock().unwrap() = None;
    let asked = Instant::now();
    let answer = start();
    assert_eq!(status(&answer), 502, "{}", text(&answer));
    assert_eq!(
        body(&answer),
        "{\"error\":\"the device hub took too long to list its devices\"}"
    );
    assert!(asked.elapsed() < Duration::from_secs(20));
    hub.left_alone();
    // Running again.
    hub.runs(&[DEVICE]);
    let answer = start();
    assert_eq!(status(&answer), 200, "{}", text(&answer));
    assert!(
        hub.next()
            .starts_with("POST /vendor/serve-sim/grid/api/start ")
    );
}

/// Answer one event, then nothing more, until the connection ends.
fn quiet(mut socket: TcpStream) -> bool {
    match read_request(&mut socket, &mut Vec::new()) {
        Some(request) if through_gateway(&request) => {}
        _ => return false,
    }
    let _ =
        socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: 1\n\n");
    let _ = socket.read(&mut [0u8; 1]);
    true
}

/// A phone that leaves an answer that went quiet closes the dev server's
/// connection on the other machine at once, with nothing more to pass on
/// that would tell; one that stays keeps it, however quiet.
#[test]
fn leaving_a_quiet_answer_closes_it_on_the_other_machine() {
    let machines = machines("rqt");
    let gateway = machines.gateway;
    let (port, ended) = custom(quiet);
    let mut socket = TcpStream::connect(("127.0.0.1", gateway)).unwrap();
    write!(
        socket,
        "GET /events HTTP/1.1\r\nHost: 127.0.0.1:{gateway}\r\n{}\r\n",
        machines.cookie_for(BOX, port)
    )
    .unwrap();
    read_until(&mut socket, "data: 1\n\n");
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(
        ended.load(Ordering::SeqCst),
        0,
        "cut while its client reads"
    );
    drop(socket);
    wait_for("the quiet dev connection closed", || {
        ended.load(Ordering::SeqCst) == 1
    });
}

/// Redirects of a server of another machine to itself, by its loopback
/// names there, stay on the gateway; one to another address is left alone.
#[test]
fn another_machines_redirects_to_itself_stay_on_the_gateway() {
    let machines = machines("rlo");
    let gateway = machines.gateway;
    let (port, _) = custom(|mut socket| {
        let Some(request) = read_request(&mut socket, &mut Vec::new()) else {
            return false;
        };
        let to = request.split(' ').nth(1).unwrap_or_default();
        let own = socket.local_addr().unwrap().port();
        let to = to
            .trim_start_matches("/to/")
            .replace("PORT", &own.to_string());
        let _ = write!(
            socket,
            "HTTP/1.1 302 Found\r\nLocation: http://{to}\r\nContent-Length: 0\r\n\r\n"
        );
        true
    });
    for (to, location) in [
        ("localhost:PORT/next?a=1", "/next?a=1"),
        ("127.0.0.1:PORT/next", "/next"),
        ("[::1]:PORT/next", "/next"),
        ("localhost:1/next", "http://localhost:1/next"),
        ("box:PORT/next", "http://box:PORT/next"),
    ] {
        let answer = closed(
            gateway,
            format!(
                "GET /to/{to} HTTP/1.1\r\nHost: 127.0.0.1:{gateway}\r\n{}\r\n",
                machines.cookie_for(BOX, port)
            )
            .as_bytes(),
        );
        let location = location.replace("PORT", &port.to_string());
        assert!(
            text(&answer).contains(&format!("\r\nLocation: {location}\r\n")),
            "{to}: {}",
            text(&answer)
        );
    }
}

/// Whatever the gateway refuses never reaches another machine: no `ssh`
/// runs for it, and no dev server hears of it; one request it takes does.
#[test]
fn refusals_never_reach_another_machine() {
    let machines = machines("rnr");
    let (gateway, dev) = (machines.gateway, DevServer::start());
    let up = dev.port;
    let host = format!("Host: 127.0.0.1:{gateway}\r\n");
    let c = machines.cookie_for(BOX, up);
    let key = &machines.gateway_key;
    let last = if key.ends_with('0') { '1' } else { '0' };
    let wrong = format!("{}{last}", &key[..63]);
    let legacy = "ssh%3A%2F%2Fme%40legacy";
    let chosen = machines.signed(&format!("{BOX}:{up}"));
    let cases: Vec<(String, u16)> = vec![
        (
            format!("GET / HTTP/1.1\r\nHost: evil.example\r\n{c}\r\n"),
            403,
        ),
        (
            format!(
                "GET /__gentle/open?machine={BOX}&port={up}&key={key} HTTP/1.1\r\nHost: evil.example\r\n\r\n"
            ),
            403,
        ),
        (format!("GET / HTTP/1.1\r\n{c}\r\n"), 403),
        (
            format!("GET / HTTP/1.1\r\n{host}Origin: http://evil\r\n{c}\r\n"),
            403,
        ),
        (
            format!(
                "GET /hmr HTTP/1.1\r\n{host}Origin: http://evil\r\n{c}Upgrade: websocket\r\n\
                 Connection: Upgrade\r\n\r\n"
            ),
            403,
        ),
        (
            format!("GET / HTTP/1.1\r\n{host}Cookie: __gentle_key={key}\r\n\r\n"),
            409,
        ),
        (
            format!(
                "GET / HTTP/1.1\r\n{host}Cookie: __gentle_key={key}; __gentle_target={}\r\n\r\n",
                machines.signed(&format!("ssh://me@box:{up}"))
            ),
            409,
        ),
        (
            format!(
                "GET / HTTP/1.1\r\n{host}Cookie: __gentle_key={key}; __gentle_target={}\r\n\r\n",
                machines.signed(&format!("{BOX}%0D%0A:{up}"))
            ),
            409,
        ),
        (
            format!(
                "GET / HTTP/1.1\r\n{host}Cookie: __gentle_key={key}; __gentle_target={}\r\n\r\n",
                machines.signed(&format!("{BOX}%3B:{up}"))
            ),
            404,
        ),
        (
            format!(
                "GET / HTTP/1.1\r\n{host}Cookie: __gentle_key={key}; __gentle_target={}\r\n\r\n",
                machines.signed(&format!("{BOX}%2:{up}"))
            ),
            409,
        ),
        (
            format!(
                "GET / HTTP/1.1\r\n{host}{}\r\n",
                machines.cookie_for(BOX, 0)
            ),
            403,
        ),
        (
            format!(
                "GET / HTTP/1.1\r\n{host}Cookie: __gentle_key={key}; __gentle_target={}\r\n\r\n",
                machines.signed(&format!("{BOX}:70000"))
            ),
            409,
        ),
        (
            format!(
                "GET / HTTP/1.1\r\n{host}{}\r\n",
                machines.cookie_for("ssh%3A%2F%2Fme%40nobody", up)
            ),
            404,
        ),
        (format!("GET http://x/ HTTP/1.1\r\n{host}{c}\r\n"), 400),
        (format!("CONNECT x:1 HTTP/1.1\r\n{host}{c}\r\n"), 400),
        (
            format!(
                "GET /hmr HTTP/1.1\r\n{host}{c}Upgrade: websocket\r\nConnection: Upgrade\r\n\
                 Content-Length: 3\r\n\r\nabc"
            ),
            400,
        ),
        (
            format!(
                "POST / HTTP/1.1\r\n{host}{c}Content-Length: 3\r\n\
                 Transfer-Encoding: chunked\r\n\r\nabc"
            ),
            400,
        ),
        (
            format!("GET /__gentle/open?machine=a%20b&port={up}&key={key} HTTP/1.1\r\n{host}\r\n"),
            400,
        ),
        (
            format!(
                "GET /__gentle/open?machine={}&port={up}&key={key} HTTP/1.1\r\n{host}\r\n",
                "m".repeat(513)
            ),
            400,
        ),
        (
            format!(
                "GET /__gentle/open?machine={}&port={up}&key={key} HTTP/1.1\r\n{host}\r\n",
                "m".repeat(512)
            ),
            404,
        ),
        (
            format!(
                "GET /__gentle/open?machine={BOX}&port={up}&key={key}&path=//evil HTTP/1.1\r\n{host}\r\n"
            ),
            400,
        ),
        (
            format!("GET /__gentle/open?machine={BOX}&port=0&key={key} HTTP/1.1\r\n{host}\r\n"),
            403,
        ),
        (
            format!(
                "GET /__gentle/open?machine={legacy}&port={up}&key={key} HTTP/1.1\r\n{host}\r\n"
            ),
            501,
        ),
        (
            format!(
                "GET / HTTP/1.1\r\n{host}{}\r\n",
                machines.cookie_for(legacy, up)
            ),
            501,
        ),
        // A preview chosen, but without the gateway's key, or another: 404,
        // and nothing reaches that machine; opening one without it neither.
        (
            format!("GET / HTTP/1.1\r\n{host}Cookie: __gentle_target={chosen}\r\n\r\n"),
            404,
        ),
        (
            format!(
                "GET / HTTP/1.1\r\n{host}Cookie: __gentle_key={wrong}; \
                 __gentle_target={chosen}\r\n\r\n"
            ),
            404,
        ),
        (
            format!(
                "GET /hmr HTTP/1.1\r\n{host}Cookie: __gentle_target={chosen}\r\n\
                 Upgrade: websocket\r\nConnection: Upgrade\r\n\r\n"
            ),
            404,
        ),
        (
            format!(
                "POST / HTTP/1.1\r\n{host}Cookie: __gentle_target={chosen}\r\n\
                 Content-Length: 3\r\n\r\nabc"
            ),
            404,
        ),
        // The gateway's key, but a preview it didn't sign: none chosen.
        (
            format!(
                "GET / HTTP/1.1\r\n{host}Cookie: __gentle_key={key}; \
                 __gentle_target={BOX}:{up}\r\n\r\n"
            ),
            409,
        ),
        (
            format!("GET /__gentle/open?machine={BOX}&port={up} HTTP/1.1\r\n{host}\r\n"),
            404,
        ),
        (
            format!(
                "GET /__gentle/open?machine={BOX}&port={up}&key={wrong} HTTP/1.1\r\n{host}\r\n"
            ),
            404,
        ),
        (
            format!("GET /__gentle/open?machine={BOX}&port={up}&key={key} HTTP/1.1\r\n{host}\r\n"),
            303,
        ),
    ];
    for (request, expected) in &cases {
        let answer = closed(gateway, request.as_bytes());
        assert_eq!(status(&answer), *expected, "{request}: {}", text(&answer));
    }
    assert_eq!(
        stream_runs(&machines),
        0,
        "a refused request reached a machine"
    );
    dev.untouched();
    // One request taken: one ssh.
    let answer = closed(
        gateway,
        format!("GET / HTTP/1.1\r\n{host}{c}\r\n").as_bytes(),
    );
    assert_eq!(answer, CLOSED_ANSWER, "{}", text(&answer));
    assert_eq!(stream_runs(&machines), 1);
}

/// Over another machine's stream as over this machine's port, the dev
/// server gets one request per connection, whatever follows it, and an
/// upgrade's early bytes only once it answered 101.
#[test]
fn another_machine_gets_one_request_and_early_bytes_only_after_101() {
    let machines = machines("ror");
    let (gateway, dev) = (machines.gateway, DevServer::start());
    let host = format!("Host: 127.0.0.1:{gateway}\r\n");
    let c = machines.cookie_for(BOX, dev.port);
    let smuggled = "GET /x HTTP/1.1\r\nHost: evil.example\r\n\r\n";
    // An upgrade answered without 101: what followed never goes.
    let answer = closed(
        gateway,
        format!(
            "GET /plain HTTP/1.1\r\n{host}{c}Upgrade: foo\r\nConnection: Upgrade\r\n\r\n{smuggled}"
        )
        .as_bytes(),
    );
    assert_eq!(answer, CLOSED_ANSWER, "{}", text(&answer));
    assert!(dev.next().starts_with("GET /plain HTTP/1.1\r\n"));
    dev.untouched();
    // An answer by length, its connection kept, then a pipelined request.
    let answer = closed(
        gateway,
        format!("GET /big HTTP/1.1\r\n{host}{c}Connection: close\r\n\r\n{smuggled}").as_bytes(),
    );
    assert!(answer == big_answer(), "{}", text(&answer[..300]));
    assert!(dev.next().starts_with("GET /big HTTP/1.1\r\n"));
    dev.untouched();
    // A chunked body, then a smuggled request.
    let answer = closed(
        gateway,
        format!(
            "POST /plain HTTP/1.1\r\n{host}{c}Transfer-Encoding: chunked\r\n\r\n\
             5\r\nhello\r\n0\r\n\r\n{smuggled}"
        )
        .as_bytes(),
    );
    assert_eq!(answer, CLOSED_ANSWER, "{}", text(&answer));
    assert!(
        dev.next()
            .ends_with("Transfer-Encoding: chunked\r\nConnection: close\r\n\r\n")
    );
    dev.untouched();
    // A WebSocket's early bytes come after the 101, not with the request.
    let mut socket = TcpStream::connect(("127.0.0.1", gateway)).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    write!(
        socket,
        "GET /hmr HTTP/1.1\r\n{host}{c}Upgrade: websocket\r\nConnection: Upgrade\r\n\r\nEARLY"
    )
    .unwrap();
    read_until(&mut socket, "helloEARLY");
    let head = dev.next();
    assert!(
        head.ends_with("Upgrade: websocket\r\nConnection: Upgrade\r\n\r\n"),
        "{head}"
    );
}

/// Another machine's own phone access and gateway ports are no preview
/// there either: 403, saying so of that machine, and nothing listening on
/// them hears of it.
#[test]
fn another_machines_own_ports_are_forbidden() {
    let (phone, own_gateway) = (free_port(), free_port());
    let machines = machines_with(
        "rop",
        &[
            format!("--web={phone}"),
            format!("--web-gateway={own_gateway}"),
        ],
    );
    let gateway = machines.gateway;
    let host = format!("Host: 127.0.0.1:{gateway}\r\n");
    // Something listens on both, so only the refusal keeps them out.
    let listeners: Vec<TcpListener> = [phone, own_gateway]
        .iter()
        .map(|port| TcpListener::bind(("127.0.0.1", *port)).unwrap())
        .collect();
    for port in [phone, own_gateway] {
        let answer = closed(
            gateway,
            format!(
                "GET / HTTP/1.1\r\n{host}{}\r\n",
                machines.cookie_for(BOX, port)
            )
            .as_bytes(),
        );
        assert_eq!(status(&answer), 403, "{}", text(&answer));
        assert_eq!(
            serde_json::from_str::<Value>(&body(&answer)).unwrap(),
            json!({"error":
                "that port is that machine's server's own (phone access or the preview gateway)"})
        );
    }
    for listener in &listeners {
        listener.set_nonblocking(true).unwrap();
        assert!(listener.accept().is_err(), "a stream reached an own port");
    }
}

/// Switching phone access off stops the gateway, which cuts what it
/// proxies of another machine: a WebSocket, and an endless answer the
/// client isn't reading; their dev servers' connections close.
#[test]
fn stopping_the_gateway_cuts_another_machines_streams() {
    let machines = machines("rst");
    let (gateway, dev) = (machines.gateway, DevServer::start());
    let host = format!("Host: 127.0.0.1:{gateway}\r\n");
    let websocket = |port: u16| {
        let mut socket = TcpStream::connect(("127.0.0.1", gateway)).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        write!(
            socket,
            "GET /hmr HTTP/1.1\r\n{host}{}Upgrade: websocket\r\nConnection: Upgrade\r\n\r\n",
            machines.cookie_for(BOX, port)
        )
        .unwrap();
        read_until(&mut socket, "hello");
        socket
    };
    let before = dev.ended.load(Ordering::SeqCst);
    let mut socket = websocket(dev.port);
    machines.client.send(&relay::web(Some(false))).unwrap();
    let mut rest = Vec::new();
    let _ = socket.read_to_end(&mut rest);
    wait_for("the WebSocket's dev connection closed", || {
        dev.ended.load(Ordering::SeqCst) > before
    });
    wait_for("the gateway stopped", || {
        TcpStream::connect(("127.0.0.1", gateway)).is_err()
    });

    machines.client.send(&relay::web(Some(true))).unwrap();
    wait_for("the gateway is back", || {
        TcpStream::connect(("127.0.0.1", gateway)).is_ok()
    });
    let (endless_port, endless_ended) = custom(endless);
    let mut socket = TcpStream::connect(("127.0.0.1", gateway)).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    write!(
        socket,
        "GET /e HTTP/1.1\r\n{host}{}\r\n",
        machines.cookie_for(BOX, endless_port)
    )
    .unwrap();
    assert!(socket.read(&mut [0u8; 1024]).unwrap() > 0);
    // Not read any further.
    machines.client.send(&relay::web(Some(false))).unwrap();
    wait_for("the endless dev connection closed", || {
        endless_ended.load(Ordering::SeqCst) == 1
    });
}

/// Previews of another machine share its connections: 50 requests one
/// after another run `ssh` once, every answer exact.
#[test]
fn requests_one_after_another_share_one_connection() {
    let machines = machines("rps");
    let (gateway, dev) = (machines.gateway, DevServer::start());
    let host = format!("Host: 127.0.0.1:{gateway}\r\n");
    let c = machines.cookie_for(BOX, dev.port);
    for i in 0..50 {
        if i % 2 == 0 {
            let answer = closed(
                gateway,
                format!("GET / HTTP/1.1\r\n{host}{c}\r\n").as_bytes(),
            );
            assert_eq!(answer, CLOSED_ANSWER, "{i}: {}", text(&answer));
        } else {
            let answer = closed(
                gateway,
                format!(
                    "GET /doc HTTP/1.1\r\n{host}{c}Sec-Fetch-Dest: document\r\nConnection: close\r\n\r\n"
                )
                    .as_bytes(),
            );
            assert_eq!(
                text(&answer),
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nCache-Control: no-store\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n{PICKED_PAGE}",
                    PICKED_PAGE.len()
                ),
                "{i}"
            );
        }
    }
    assert_eq!(stream_runs(&machines), 1, "50 requests, one after another");
}

/// 20 requests at once to another machine with no connection open yet run
/// `ssh` at most four times, every answer exact.
#[test]
fn requests_at_once_share_a_few_connections() {
    let machines = machines("rpc");
    let (gateway, dev) = (machines.gateway, DevServer::start());
    let host = format!("Host: 127.0.0.1:{gateway}\r\n");
    let c = machines.cookie_for(BOX, dev.port);
    let workers: Vec<_> = (0..20)
        .map(|_| {
            let request = format!("GET /big HTTP/1.1\r\n{host}{c}Connection: close\r\n\r\n");
            std::thread::spawn(move || closed(gateway, request.as_bytes()))
        })
        .collect();
    for worker in workers {
        let answer = worker.join().unwrap();
        assert!(
            answer == big_answer(),
            "{}",
            text(&answer[..answer.len().min(300)])
        );
    }
    let runs = stream_runs(&machines);
    assert!((1..=4).contains(&runs), "{runs} ssh runs for 20 at once");
}

/// A client that stops reading an endless answer of another machine holds
/// no other request on the same connection back: those come whole and in
/// time, while the stream it stopped reading only waits for it, never cut,
/// and goes on once read; it ends when the client leaves.
#[test]
fn a_client_that_does_not_read_never_holds_another_back() {
    let machines = machines("rsl");
    let (gateway, dev) = (machines.gateway, DevServer::start());
    let host = format!("Host: 127.0.0.1:{gateway}\r\n");
    let (endless_port, endless_ended) = custom(endless);
    let mut stuck = TcpStream::connect(("127.0.0.1", gateway)).unwrap();
    stuck
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    write!(
        stuck,
        "GET /e HTTP/1.1\r\n{host}{}\r\n",
        machines.cookie_for(BOX, endless_port)
    )
    .unwrap();
    assert!(stuck.read(&mut [0u8; 1024]).unwrap() > 0);
    // Not read any further.
    let c = machines.cookie_for(BOX, dev.port);
    for _ in 0..5 {
        let started = Instant::now();
        let answer = closed(
            gateway,
            format!("GET /big HTTP/1.1\r\n{host}{c}Connection: close\r\n\r\n").as_bytes(),
        );
        assert!(
            answer == big_answer(),
            "{}",
            text(&answer[..answer.len().min(300)])
        );
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
    }
    assert_eq!(endless_ended.load(Ordering::SeqCst), 0, "cut while waiting");
    let mut more = vec![0u8; 8 * 1024 * 1024];
    stuck.read_exact(&mut more).unwrap();
    // Past what may be left of the head.
    assert!(
        more[1024..].iter().all(|byte| *byte == b'x'),
        "not the answer"
    );
    assert_eq!(stream_runs(&machines), 1, "one shared connection");
    drop(stuck);
    wait_for("the endless dev connection closed", || {
        endless_ended.load(Ordering::SeqCst) == 1
    });
}

/// How long [`huge`]'s body is: far more than any window or buffer.
const HUGE: usize = 20 * 1024 * 1024;

/// [`HUGE`] bytes of a pattern that doesn't repeat within a stream piece.
fn huge_body() -> Vec<u8> {
    (0..HUGE).map(|i| (i % 251) as u8).collect()
}

/// Read a request's head and answer [`huge_body`] by length; whether it
/// came through the gateway.
fn huge(mut socket: TcpStream) -> bool {
    match read_request(&mut socket, &mut Vec::new()) {
        Some(request) if through_gateway(&request) => {}
        _ => return false,
    }
    let _ = write!(
        socket,
        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {HUGE}\r\n\r\n"
    );
    let _ = socket.write_all(&huge_body());
    true
}

/// A 20 MiB answer of another machine read slowly by its client (200 KiB a
/// second for three seconds) arrives whole and byte for byte, never cut,
/// while a request on the same connection meanwhile comes whole and in
/// time.
#[test]
fn a_large_answer_read_slowly_arrives_whole_without_holding_another_back() {
    let machines = machines("rlg");
    let (gateway, dev) = (machines.gateway, DevServer::start());
    let host = format!("Host: 127.0.0.1:{gateway}\r\n");
    let (huge_port, _) = custom(huge);
    let mut slow = TcpStream::connect(("127.0.0.1", gateway)).unwrap();
    slow.set_read_timeout(Some(Duration::from_secs(40)))
        .unwrap();
    write!(
        slow,
        "GET /huge HTTP/1.1\r\n{host}{}Connection: close\r\n\r\n",
        machines.cookie_for(BOX, huge_port)
    )
    .unwrap();
    let mut answer = Vec::new();
    let mut tick = vec![0u8; 20 * 1024];
    let other = {
        let request = format!(
            "GET /big HTTP/1.1\r\n{host}{}Connection: close\r\n\r\n",
            machines.cookie_for(BOX, dev.port)
        );
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            let started = Instant::now();
            let answer = closed(gateway, request.as_bytes());
            (answer, started.elapsed())
        })
    };
    for _ in 0..30 {
        let read = slow.read(&mut tick).unwrap();
        assert!(read > 0, "closed after {} bytes", answer.len());
        answer.extend_from_slice(&tick[..read]);
        std::thread::sleep(Duration::from_millis(100));
    }
    let (big, took) = other.join().unwrap();
    assert!(big == big_answer(), "{}", text(&big[..big.len().min(300)]));
    assert!(took < Duration::from_secs(5), "{took:?}");
    if let Err(error) = slow.read_to_end(&mut answer) {
        panic!("not closed ({error}) after {} bytes", answer.len());
    }
    let at = answer
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("an answer head")
        + 4;
    let head = text(&answer[..at]);
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
    assert!(
        head.contains(&format!("\r\nContent-Length: {HUGE}\r\n")),
        "{head}"
    );
    assert_eq!(answer.len() - at, HUGE, "{head}");
    assert!(
        answer[at..] == huge_body()[..],
        "not the dev server's bytes"
    );
    assert_eq!(stream_runs(&machines), 1, "one shared connection");
}

fn upload_body(len: usize) -> Vec<u8> {
    (0..len).map(|i| b'a' + (i % 26) as u8).collect()
}

/// A dev server that answers 413 as soon as it has the head, then closes.
fn early413(mut socket: TcpStream) -> bool {
    let mut head = Vec::new();
    let mut chunk = [0u8; 1024];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        match socket.read(&mut chunk) {
            Ok(0) | Err(_) => return false,
            Ok(n) => head.extend_from_slice(&chunk[..n]),
        }
    }
    if !through_gateway(&String::from_utf8_lossy(&head)) {
        return false;
    }
    let _ = socket.write_all(b"HTTP/1.1 413 Payload Too Large\r\nContent-Length: 4\r\n\r\nbig!");
    true
}

/// A port of another machine answering 413 before reading a 3 MiB body,
/// then closing: the client still gets the answer, every time.
#[test]
fn another_machines_early_answer_reaches_the_client() {
    let machines = machines("rea");
    let gateway = machines.gateway;
    let (port, _) = custom(early413);
    let (host, c) = (
        format!("Host: 127.0.0.1:{gateway}\r\n"),
        machines.cookie_for(BOX, port),
    );
    for _ in 0..5 {
        let len = 3 * 1024 * 1024;
        let mut socket = TcpStream::connect(("127.0.0.1", gateway)).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(40)))
            .unwrap();
        let mut writing = socket.try_clone().unwrap();
        let head = format!(
            "POST /up HTTP/1.1\r\n{host}{c}Content-Length: {len}\r\nConnection: close\r\n\r\n"
        );
        let writer = std::thread::spawn(move || {
            let _ = writing.write_all(head.as_bytes());
            let _ = writing.write_all(&upload_body(len));
        });
        let mut answer = Vec::new();
        socket.read_to_end(&mut answer).unwrap();
        writer.join().unwrap();
        assert_eq!(
            text(&answer),
            "HTTP/1.1 413 Payload Too Large\r\nContent-Length: 4\r\nCache-Control: no-store\r\nConnection: close\r\n\r\nbig!"
        );
    }
}
