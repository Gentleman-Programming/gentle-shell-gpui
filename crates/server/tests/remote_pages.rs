//! Links to pages of the other machines of the host's list, end to end: a
//! host whose gateway opens them through a server of each of those, reached
//! over a stand-in `ssh`. Every server runs here from a temporary folder of
//! its own, and the "dev servers" are stubs on loopback ports, so two
//! machines' same port is one stub: which machine a page goes through shows
//! once that one can't be reached.
#![cfg(unix)]

use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use pi_rpc::remote::relay;
use pi_rpc::remote::{Connection, Stream, plain};
use serde_json::{Value, json};

mod project;
use project::ProjectServer;

const SERVER: &str = env!("CARGO_BIN_EXE_gentle-shell-server");

/// A machine's id in the host's list.
const BOX: &str = "ssh://me@box";

/// The most bytes of a stream sent and not acknowledged.
const WINDOW: usize = 1024 * 1024;

/// A server's temporary home, with a stand-in agent; the server is stopped
/// and the folder removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        // Short: the socket path must fit in sun_path.
        let dir = std::env::temp_dir().join(format!("grp-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for folder in ["app", "home"] {
            std::fs::create_dir_all(dir.join(folder)).unwrap();
        }
        script(&dir.join("gentle-shell"), "exit 0");
        // No Tailscale unless a test stands one in.
        script(&dir.join("tailscale"), "exit 1");
        Self(dir)
    }

    fn command(&self, arg: &str) -> Command {
        let mut command = Command::new(SERVER);
        command
            .arg(arg)
            .env("GENTLE_SHELL_SERVER_DIR", self.0.join("state"))
            .env("GENTLE_SHELL_BIN", self.0.join("gentle-shell"))
            .env("HOME", self.0.join("home"))
            // The desktop app's folder: never the real one.
            .env("GENTLE_SHELL_GPUI_DATA_DIR", self.0.join("app"))
            .env("GENTLE_SHELL_TAILSCALE", self.0.join("tailscale"));
        for key in relay::LAUNCH_ENV {
            command.env_remove(key);
        }
        command
    }

    fn start(&self, args: &[String], env: &[(&str, PathBuf)]) {
        let envs = env.iter().map(|(key, value)| (*key, value));
        let started = self.command("start").args(args).envs(envs).output();
        let started = started.unwrap();
        assert!(started.status.success(), "{started:?}");
    }

    fn stop(&self) {
        let stopped = self.command("stop").output().unwrap();
        assert!(stopped.status.success(), "{stopped:?}");
    }

    /// A web server of each of `projects`, folders of its home with a saved
    /// session each.
    fn serve_projects<const N: usize>(&self, projects: [&str; N]) -> [ProjectServer; N] {
        let folder = |name: &str| self.0.join("home").join(name);
        let servers = projects.map(|name| ProjectServer::start(&folder(name), false));
        let sessions: Vec<Value> = projects
            .iter()
            .map(|name| json!({"id": name, "title": name, "cwd": folder(name), "hibernated": true}))
            .collect();
        let saved = self.0.join("state/sessions.json");
        std::fs::write(saved, Value::from(sessions).to_string()).unwrap();
        servers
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

/// Write `path`, a shell script that runs `lines`.
fn script(path: &Path, lines: &str) {
    std::fs::write(path, format!("#!/bin/sh\n{lines}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A loopback port nothing listens on, nor on the next three, from
/// 12500-14999: below every system's ephemeral range, and apart from the
/// other test files' (gateway.rs 10000-12499, tcp.rs 17500-19999, server.rs
/// 20000-29999).
fn free_port() -> u16 {
    static CALLS: AtomicU32 = AtomicU32::new(0);
    let call = CALLS.fetch_add(1, Ordering::SeqCst);
    let start = ((std::process::id() + call * 101) % 625) as u16;
    (0..625)
        .map(|step| 12_500 + (start + step * 7) % 625 * 4)
        .find(|port| (0..4).all(|at| TcpStream::connect(("127.0.0.1", port + at)).is_err()))
        .expect("a free port")
}

/// Wait up to twenty seconds for `done`.
fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < until, "{what} never happened");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// An entry of the machine list, as the app saves one reached over SSH.
fn over_ssh(name: &str) -> Value {
    json!({"name": name, "host": format!("me@{name}"), "port": 22,
        "fingerprint": format!("ssh://me@{name}")})
}

/// A host sharing links at its four addresses, `box` in its list with a
/// server of its own, and what its stand-in `ssh` says of the others:
/// `legacy`'s server is too old to open ports, `rude`'s refuses every one
/// with a long reason a terminal would obey, `quick`'s says its pages are what
/// `quick.json` holds, `slow`'s never says them, and no other answers.
struct Machines {
    host: Scratch,
    other: Scratch,
    phone: u16,
    gateway: u16,
    client: Connection,
}

impl Machines {
    fn start(name: &str) -> Self {
        let (host, other) = (
            Scratch::new(&format!("{name}h")),
            Scratch::new(&format!("{name}b")),
        );
        other.start(&[], &[]);
        let bin = host.0.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::os::unix::fs::symlink(SERVER, bin.join("gentle-shell-server")).unwrap();
        let hello = r#"{"type":"hello","version":1"#;
        script(
            &bin.join("ssh"),
            &format!(
                r#"for last; do :; done
case "$*" in
  *me@legacy*) read -r hello; echo '{hello}}}'; cat >/dev/null ;;
  *me@rude*) read -r hello; echo '{hello},"tcp":true}}'
    while read -r line; do case "$line" in *tcp_open*)
      id=${{line#*open-}}; id=open-${{id%%\"*}}
      long=$(printf '%2000s' | tr ' ' x)
      echo "{{\"type\":\"error\",\"id\":\"$id\",\"message\":\"\\u001b[2J<b>$long\"}}" ;;
    esac; done; exit ;;
  *me@quick*|*me@slow*) read -r hello; echo '{hello},"tcp":true,"pages":true}}'
    while read -r line; do case "$*$line" in *me@quick*web-pages-*)
      id=${{line#*web-pages-}}; id=web-pages-${{id%%\"*}}
      sed "s/ID/$id/" '{quick}' ;;
    esac; done; exit ;;
  *me@box*) test -e '{reached}' && export GENTLE_SHELL_SERVER_DIR='{other}/state' \
      GENTLE_SHELL_BIN='{other}/gentle-shell' GENTLE_SHELL_GPUI_DATA_DIR='{other}/app' \
      GENTLE_SHELL_TAILSCALE='{other}/tailscale' && exec sh -c "$last" ;;
esac
echo 'ssh: no route to host' >&2
exit 255"#,
                reached = host.0.join("reached").display(),
                quick = host.0.join("quick.json").display(),
                other = other.0.display(),
            ),
        );
        // The login shell the server reads its search PATH from.
        let path = format!("{}:/usr/bin:/bin", bin.display());
        let shell = bin.join("login-shell");
        script(
            &shell,
            &format!("printf '__GENTLE_PATH_START__%s__GENTLE_PATH_END__' '{path}'"),
        );
        let (phone, gateway) = (free_port(), free_port());
        let status = json!({
            "BackendState": "Running",
            "Self": {"UserID": 7, "Tags": null, "TailscaleIPs": ["127.0.0.1"],
                "DNSName": "host.tail1234.ts.net."},
            "User": {"7": {"ID": 7, "LoginName": "me@example.com"}}
        });
        std::fs::write(host.0.join("status.json"), status.to_string()).unwrap();
        script(
            &host.0.join("tailscale"),
            &format!(
                "case \"$1\" in status|serve) cat '{}'/\"$1\".json ;; esac",
                host.0.display()
            ),
        );
        let machines = Self {
            phone,
            gateway,
            client: {
                host.start(
                    &[
                        format!("--web={phone}"),
                        format!("--web-gateway={gateway}"),
                        "--web-local".into(),
                    ],
                    &[("PATH", path.into()), ("SHELL", shell)],
                );
                host.client()
            },
            host,
            other,
        };
        machines.reachable(true);
        machines.publish(4);
        machines.list(&["box"]);
        machines
    }

    /// Whether `box` is reached from now on.
    fn reachable(&self, on: bool) {
        let mark = self.host.0.join("reached");
        if on {
            std::fs::write(mark, "").unwrap();
        } else {
            std::fs::remove_file(mark).unwrap();
        }
    }

    /// Publish the first `count` of the gateway's addresses.
    fn publish(&self, count: u16) {
        let mut served = json!({"TCP": {}, "Web": {}});
        for at in 0..count {
            let https = 8444 + at;
            served["TCP"][https.to_string()] = json!({"HTTPS": true});
            served["Web"][format!("host.tail1234.ts.net:{https}")] = json!({"Handlers":
                {"/": {"Proxy": format!("http://127.0.0.1:{}", self.gateway + at)}}});
        }
        std::fs::write(self.host.0.join("serve.json"), served.to_string()).unwrap();
    }

    /// Make the host's list `names`, and one only paired, `SHA256:paired`.
    fn list(&self, names: &[&str]) {
        let mut entries: Vec<Value> = names.iter().map(|name| over_ssh(name)).collect();
        entries.push(json!({"name": "mac", "host": "10.0.0.2", "port": 47470,
            "fingerprint": "SHA256:paired"}));
        self.client.send(&relay::make_host(&entries)).unwrap();
        // Followed once it answers what it is asked next.
        self.ask(json!({"port": 0}));
        wait_for("the gateway listens", || {
            TcpStream::connect(("127.0.0.1", self.gateway + 3)).is_ok()
        });
    }

    /// What the owner's phone, whose prefix is `prefix`, gets for `path`.
    fn phone_gets(&self, prefix: &str, path: &str) -> Value {
        let request = format!(
            "GET /{prefix}/api/{path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
            self.phone
        );
        let answer = text(&closed(self.phone, request.as_bytes()));
        assert_eq!(status(answer.as_bytes()), 200, "{answer}");
        serde_json::from_str(answer.split_once("\r\n\r\n").unwrap().1).unwrap()
    }

    /// Phone access's secret prefix.
    fn prefix(&self) -> String {
        self.client.send(&json!({"type": "web"})).unwrap();
        loop {
            let message = plain::first_message(&self.client, Duration::from_secs(20)).unwrap();
            if let Some(web) = relay::WebStatus::parse(&message) {
                return web.prefix;
            }
        }
    }

    /// What a client on the host that asks for a link gets, whole.
    fn ask(&self, ask: Value) -> Value {
        static ASKED: AtomicU32 = AtomicU32::new(0);
        let id = format!("ask-{}", ASKED.fetch_add(1, Ordering::SeqCst));
        let mut ask = ask;
        ask["type"] = json!("page_link");
        ask["id"] = json!(id);
        self.client.send(&ask).unwrap();
        loop {
            let message = plain::first_message(&self.client, Duration::from_secs(60)).unwrap();
            if message["id"] == id.as_str() {
                return message;
            }
        }
    }

    /// The page `ask` opens, in a browser of its own.
    fn open(&self, ask: Value) -> Page {
        let of_box = ask["machine"] == BOX;
        let made = self.ask(ask);
        let url = made["url"].as_str().unwrap_or_else(|| panic!("{made}"));
        let page = self.follow(url);
        let named = page.cookies.contains("=ssh%3A%2F%2Fme%40box:");
        assert_eq!(named, of_box, "{}", page.cookies);
        page
    }

    fn follow(&self, url: &str) -> Page {
        let rest = url.strip_prefix("https://host.tail1234.ts.net:").unwrap();
        let (https, target) = rest.trim_end().split_once('/').unwrap();
        let listener = https.parse::<u16>().unwrap() - 8444 + self.gateway;
        let request = format!("GET /{target} HTTP/1.1\r\nHost: 127.0.0.1:{listener}\r\n\r\n");
        let opened = text(&closed(listener, request.as_bytes()));
        assert_eq!(status(opened.as_bytes()), 200, "{opened}");
        let cookies: Vec<&str> = opened
            .lines()
            .filter_map(|line| line.strip_prefix("Set-Cookie: "))
            .filter_map(|cookie| cookie.split(';').next())
            .collect();
        assert_eq!(cookies.len(), 2, "{opened}");
        Page {
            listener,
            cookies: cookies.join("; "),
        }
    }

    /// `link` with `args`, on the host.
    fn link(&self, args: &[&str]) -> Output {
        self.host.command("link").args(args).output().unwrap()
    }
}

/// A page opened in a browser: the gateway's port it is at, and its cookies.
struct Page {
    listener: u16,
    cookies: String,
}

impl Page {
    fn head(&self, first: &str, more: &str) -> String {
        format!(
            "{first} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nCookie: a=1; {}\r\n{more}\r\n",
            self.listener, self.cookies
        )
    }

    fn get(&self, target: &str, more: &str) -> Vec<u8> {
        let more = format!("{more}Connection: close\r\n");
        let head = self.head(&format!("GET {target}"), &more);
        closed(self.listener, head.as_bytes())
    }

    fn shows(&self) -> bool {
        text(&self.get("/", "")).ends_with("\r\n\r\nhi")
    }

    /// The status and the error it answers with.
    fn refuses(&self) -> (u16, String) {
        let answer = self.get("/", "");
        let body = text(&answer).split_once("\r\n\r\n").unwrap().1.to_string();
        let said = serde_json::from_str::<Value>(&body).map(|said| said["error"].clone());
        let said = said.ok().and_then(|said| Some(said.as_str()?.to_string()));
        (status(&answer), said.unwrap_or(body))
    }

    /// Its connection once asked `head`, its answer read up to `end`.
    fn stays(&self, head: &str, end: &str) -> TcpStream {
        let mut socket = connect(self.listener);
        socket.write_all(head.as_bytes()).unwrap();
        read_to(&mut socket, end);
        socket
    }

    fn websocket(&self) -> TcpStream {
        let upgrade = "Connection: Upgrade\r\nUpgrade: websocket\r\n";
        self.stays(&self.head("GET /hmr", upgrade), "hello")
    }
}

fn connect(port: u16) -> TcpStream {
    let socket = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let patience = Some(Duration::from_secs(60));
    socket.set_read_timeout(patience).unwrap();
    socket
}

/// `request` as sent to loopback `port`: the whole answer, its connection
/// closed after.
fn closed(port: u16, request: &[u8]) -> Vec<u8> {
    let mut socket = connect(port);
    socket.write_all(request).unwrap();
    let mut answer = Vec::new();
    let read = socket.read_to_end(&mut answer);
    assert!(read.is_ok(), "{read:?} after {}", text(&answer));
    answer
}

/// What `socket` gets up to `end`.
fn read_to(socket: &mut TcpStream, end: &str) -> String {
    let mut got = Vec::new();
    while !text(&got).ends_with(end) {
        let mut byte = [0u8; 1];
        let read = socket.read(&mut byte).unwrap();
        assert!(read > 0, "closed after {}", text(&got));
        got.push(byte[0]);
    }
    text(&got)
}

fn text(answer: &[u8]) -> String {
    String::from_utf8_lossy(answer).into_owned()
}

fn status(answer: &[u8]) -> u16 {
    let said = text(answer);
    let status = said.split(' ').nth(1).and_then(|code| code.parse().ok());
    status.unwrap_or_else(|| panic!("not an HTTP answer: {said:?}"))
}

/// `len` bytes that never repeat within a window.
fn pattern(len: usize) -> Vec<u8> {
    (0..len).map(|at| (at % 251) as u8).collect()
}

/// A stub dev server on a loopback port: a WebSocket gets `hello` and an
/// echo; `/events` one event, its connection kept; `/away` a redirect on
/// itself; `/slow` says whether the body was [`pattern`], begun to be read
/// only after a while; `/early` answers 413 once its head came, and closes;
/// `/big` gets [`pattern`]; anything else `hi`. What it was asked, and how
/// many of those connections ended.
struct Dev {
    port: u16,
    asked: mpsc::Receiver<String>,
    ended: Arc<AtomicUsize>,
}

const BIG: usize = 2 * WINDOW + 12_345;

impl Dev {
    fn start() -> Self {
        let listener = (0..100)
            .find_map(|_| TcpListener::bind(("127.0.0.1", free_port())).ok())
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let (sent, asked) = mpsc::channel();
        let ended = Arc::new(AtomicUsize::new(0));
        let over = ended.clone();
        std::thread::spawn(move || {
            for socket in listener.incoming().flatten() {
                let (sent, over) = (sent.clone(), over.clone());
                std::thread::spawn(move || {
                    if serve_dev(socket, port, &sent).is_some() {
                        over.fetch_add(1, Ordering::SeqCst);
                    }
                });
            }
        });
        Self { port, asked, ended }
    }

    fn next(&self) -> String {
        let asked = self.asked.recv_timeout(Duration::from_secs(20));
        asked.expect("the request reached the dev server")
    }

    fn untouched(&self) {
        assert_eq!(self.asked.try_recv().ok(), None);
    }
}

/// Serve `socket`; none when it asks nothing, or isn't these tests'.
fn serve_dev(mut socket: TcpStream, port: u16, sent: &mpsc::Sender<String>) -> Option<()> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        let mut byte = [0u8; 1];
        if !matches!(socket.read(&mut byte), Ok(1)) {
            return None;
        }
        head.push(byte[0]);
    }
    let head = text(&head);
    // Other programs of this machine look at every loopback port.
    if !head.contains("a=1") {
        return None;
    }
    let _ = sent.send(head.clone());
    let whole = |body: &[u8]| {
        let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
        [head.as_bytes(), body].concat()
    };
    let answer = match head.split(' ').nth(1).unwrap() {
        "/hmr" => {
            let switched = b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\n\
                Upgrade: websocket\r\n\r\nhello";
            let _ = socket.write_all(switched);
            let _ = std::io::copy(&mut socket.try_clone().unwrap(), &mut socket);
            return Some(());
        }
        "/events" => {
            let begun = b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: 1\n\n";
            let _ = socket.write_all(begun);
            let _ = socket.read(&mut [0u8; 1]);
            return Some(());
        }
        "/away" => format!(
            "HTTP/1.1 302 Found\r\nLocation: http://localhost:{port}/there?x=1\r\n\
                 Set-Cookie: own=1\r\nContent-Length: 0\r\n\r\n"
        )
        .into_bytes(),
        "/slow" => {
            std::thread::sleep(Duration::from_millis(300));
            let mut body = vec![0u8; BIG];
            socket.read_exact(&mut body).ok()?;
            whole(if body == pattern(BIG) {
                b"exact"
            } else {
                b"wrong"
            })
        }
        "/early" => b"HTTP/1.1 413 Payload Too Large\r\nContent-Length: 8\r\n\r\ntoo long".to_vec(),
        "/big" => whole(&pattern(BIG)),
        _ => whole(b"hi"),
    };
    let _ = socket.write_all(&answer);
    Some(())
}

/// A page of another machine opens through the host as one of the host's:
/// its request rewritten as if made there, its answer brought back, each
/// checked as any; its machine's id, whatever it holds, whole in its cookie.
#[test]
fn a_page_of_another_machine_opens_as_one_of_the_hosts() {
    let machines = Machines::start("open");
    let dev = Dev::start();
    let up = dev.port;
    let page = machines.open(json!({"machine": BOX, "port": up, "path": "/docs"}));
    assert!(
        page.cookies
            .contains(&format!("=ssh%3A%2F%2Fme%40box:{up}:")),
        "{}",
        page.cookies
    );
    // `/docs`, where its link goes, wasn't asked yet.
    dev.untouched();

    let own = format!("Origin: http://127.0.0.1:{}\r\n", page.listener);
    let answer = page.get("/src/a.ts?v=1", &format!("{own}X-Mine: kept\r\n"));
    assert_eq!(
        text(&answer),
        "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nCache-Control: no-store\r\n\
         Connection: close\r\n\r\nhi"
    );
    assert_eq!(
        dev.next(),
        format!(
            "GET /src/a.ts?v=1 HTTP/1.1\r\nHost: localhost:{up}\r\nCookie: a=1\r\n\
             Origin: http://localhost:{up}\r\nX-Mine: kept\r\nConnection: close\r\n\r\n"
        )
    );
    let answer = text(&page.get("/away", ""));
    assert!(answer.contains("\r\nLocation: /there?x=1\r\n"), "{answer}");
    assert!(answer.contains("\r\nSet-Cookie: own=1\r\n"), "{answer}");
    dev.next();

    // Refused as the host's own pages', nothing of it reaching the page.
    let elsewhere = page.get("/", "Origin: https://elsewhere.example\r\n");
    assert_eq!(status(&elsewhere), 403);
    assert_eq!(status(&page.get("/", "Service-Worker: script\r\n")), 403);
    let mut keyless = page.head("GET /", "Connection: close\r\n");
    keyless = keyless.replace("__gentle_key=", "other=");
    assert_eq!(
        status(&closed(page.listener, keyless.as_bytes())),
        404,
        "without the key"
    );
    let other = Page {
        listener: page.listener,
        cookies: page.cookies.replace("me%40box", "me%40cot"),
    };
    assert_eq!(other.refuses().0, 409, "a machine the gateway didn't sign");
    dev.untouched();
}

/// A WebSocket and an event stream go both ways as they come, and end at the
/// page once the browser leaves.
#[test]
fn a_websocket_and_an_event_stream_of_another_machine_last_until_the_browser_leaves() {
    let machines = Machines::start("live");
    let dev = Dev::start();
    let page = machines.open(json!({"machine": BOX, "port": dev.port}));
    let mut socket = page.websocket();
    for message in ["one", "two"] {
        socket.write_all(message.as_bytes()).unwrap();
        assert_eq!(read_to(&mut socket, message), message);
    }
    let events = page.stays(&page.head("GET /events", ""), "data: 1\n\n");
    assert_eq!(dev.ended.load(Ordering::SeqCst), 0);
    drop(socket);
    wait_for("the WebSocket closed at the page", || {
        dev.ended.load(Ordering::SeqCst) == 1
    });
    drop(events);
    wait_for("the event stream closed at the page", || {
        dev.ended.load(Ordering::SeqCst) == 2
    });
}

/// A body longer than a stream's window reaches a page slow to read it
/// whole, an answer as long comes back whole, and one given before the body
/// was read isn't lost to the rest of it.
#[test]
fn long_bodies_and_early_answers_of_another_machine_come_whole() {
    let machines = Machines::start("long");
    let dev = Dev::start();
    let page = machines.open(json!({"machine": BOX, "port": dev.port}));
    let post = |path: &str| {
        let length = format!("Content-Length: {BIG}\r\nConnection: close\r\n");
        let head = page.head(&format!("POST {path}"), &length);
        let mut socket = connect(page.listener);
        let mut sending = socket.try_clone().unwrap();
        // Read meanwhile: it may answer before it is all sent.
        let sent = std::thread::spawn(move || {
            let _ = sending.write_all(head.as_bytes());
            let _ = sending.write_all(&pattern(BIG));
        });
        let mut answer = Vec::new();
        let _ = socket.read_to_end(&mut answer);
        sent.join().unwrap();
        text(&answer)
    };
    let slow = post("/slow");
    assert!(slow.ends_with("\r\n\r\nexact"), "{slow}");
    let early = post("/early");
    assert!(
        early.starts_with("HTTP/1.1 413 ") && early.ends_with("\r\n\r\ntoo long"),
        "{early}"
    );
    let big = page.get("/big", "");
    assert!(big.ends_with(&pattern(BIG)), "{} bytes came", big.len());
}

/// The same port of two machines is two pages: each has an address, its
/// cookies and its place in the list of those open; to replace one, its port
/// alone isn't enough, and says how to name it.
#[test]
fn the_same_port_of_two_machines_is_two_pages() {
    let machines = Machines::start("two");
    let (dev, third) = (Dev::start(), Dev::start());
    let (up, new) = (dev.port, third.port);
    machines.publish(2);
    let here = machines.open(json!({"port": up}));
    let there = machines.open(json!({"machine": BOX, "port": up}));
    assert_eq!(
        (here.listener, there.listener),
        (machines.gateway, machines.gateway + 1)
    );
    assert!(here.shows() && there.shows());
    // Named or not, this machine's keeps its address; so does the other's.
    for (ask, page) in [
        (json!({"machine": "this", "port": up}), &here),
        (json!({"machine": BOX, "port": up}), &there),
    ] {
        assert_eq!(machines.open(ask).listener, page.listener);
    }

    let address = |at: u16| format!("https://host.tail1234.ts.net:{}", 8444 + at);
    let open = json!([
        {"port": up, "url": address(0)},
        {"port": up, "machine": BOX, "url": address(1)},
    ]);
    let full = machines.ask(json!({"port": new}));
    assert_eq!(full["pages"], open, "{full}");
    let why = format!(
        "every address links open at has a page:\n  port {up} at {}\n  port {up} of {BOX} at {}\n\
         Say which one gives its address up: --replace=this:{up}, for one",
        address(0),
        address(1)
    );
    assert_eq!(full["message"], why, "{full}");

    let guess = machines.ask(json!({"port": new, "replace": up}));
    let why = format!(
        "port {up} is open of more than one machine: say which gives its address up, \
         --replace=this:{up} or --replace={BOX}:{up}"
    );
    assert_eq!(guess["message"], why, "{guess}");
    assert!(here.shows() && there.shows());
    let nobody = machines.ask(json!({"port": new, "replace": {"machine": "ssh://me@cot",
        "port": up}}));
    let why = format!(
        "no address links open at has a page on port {up} of ssh://me@cot to replace: leave \
         --replace out"
    );
    assert_eq!(nobody["message"], why, "{nobody}");

    let named = json!({"machine": BOX, "port": up});
    let taken = machines.open(json!({"port": new, "replace": named}));
    assert_eq!(taken.listener, there.listener);
    assert!(taken.shows() && here.shows());
    assert_eq!(there.refuses().0, 409);
    // Only one is on that port now: it is enough.
    let back = machines.open(json!({"machine": BOX, "port": up, "replace": new}));
    assert!(back.shows());
    assert_eq!(back.listener, there.listener);
}

/// Every reason a page of another machine doesn't open is told apart, by its
/// name and in words, and takes no address nor replaces a page. A port that
/// is one of the host's own services isn't for that one of another machine.
#[test]
fn why_a_page_of_another_machine_does_not_open_is_said_and_changes_nothing() {
    let machines = Machines::start("why");
    machines.list(&["box", "legacy", "rude", "gone"]);
    machines.publish(1);
    let dev = Dev::start();
    let nobody = free_port();
    let page = machines.open(json!({"machine": BOX, "port": dev.port}));
    let long = format!("\\u{{1b}}[2J<b>{}", "x".repeat(2000));
    let long: String = long.chars().take(300).collect();
    let refused = [
        (
            "ssh://me@cot",
            dev.port,
            "machine",
            "there is no machine ssh://me@cot in this one's list".to_string(),
        ),
        (
            "SHA256:paired",
            dev.port,
            "paired",
            "SHA256:paired was only added with a pairing link, which this machine can't reach it \
             by: add it by SSH or Tailscale"
                .into(),
        ),
        (
            "ssh://me@gone",
            dev.port,
            "out-of-reach",
            "ssh://me@gone can't be reached: ".into(),
        ),
        (
            "ssh://me@legacy",
            dev.port,
            "too-old",
            "the gentle-shell-server of ssh://me@legacy is too old to open its pages: update it"
                .into(),
        ),
        (
            // Box's own tailnet port, whether it listens there or not.
            BOX,
            47471,
            "own-port",
            "ssh://me@box refused it: port 47471 can't be opened: it is this server's own, for \
             the tailnet"
                .into(),
        ),
        (
            BOX,
            nobody,
            "no-answer",
            format!("nothing answers on port {nobody} of ssh://me@box"),
        ),
        (
            BOX,
            0,
            "no-port",
            "port 0 can't be opened as a page: no page is on it".into(),
        ),
        (
            "ssh://me@rude",
            dev.port,
            "out-of-reach",
            format!("ssh://me@rude refused it: {long}"),
        ),
    ];
    for (machine, port, reason, why) in refused {
        for replace in [Value::Null, json!(dev.port)] {
            let ask = json!({"machine": machine, "port": port, "replace": replace});
            let said = machines.ask(ask);
            assert_eq!(said["type"], "error", "{said}");
            assert_eq!(said["reason"], reason, "{said}");
            let message = said["message"].as_str().unwrap();
            assert!(message.starts_with(&why), "{message}");
            assert!(!message.contains('\u{1b}'), "{message:?}");
            assert!(message.chars().count() < 400, "{message}");
        }
    }
    assert!(page.shows());

    // Where the host has its own phone access, box has a page.
    let phones = machines.open(json!({"machine": BOX, "port": machines.phone}));
    assert_eq!(phones.refuses().0, 404, "phone access's own answer");
    let own = machines.ask(json!({"port": machines.phone}));
    let why = format!(
        "port {} can't be opened as a page: it is phone access's",
        machines.phone
    );
    let refused = json!({"type": "error", "id": own["id"], "message": why});
    assert_eq!(own, refused);
}

/// A machine whose server stops cuts its pages, one half passed on too, which
/// then say it can't be reached while the host's own go on; back, they open
/// again.
#[test]
fn a_machine_that_stops_ends_its_pages_and_no_others() {
    let machines = Machines::start("stop");
    let dev = Dev::start();
    let here = machines.open(json!({"port": dev.port}));
    let there = machines.open(json!({"machine": BOX, "port": dev.port}));
    let mut mine = here.websocket();
    let mut events = there.stays(&there.head("GET /events", ""), "data: 1\n\n");
    let mut socket = there.websocket();
    machines.reachable(false);
    machines.other.stop();
    for cut in [&mut events, &mut socket] {
        assert_eq!(cut.read(&mut [0u8; 1]).unwrap(), 0);
    }
    let (status, why) = there.refuses();
    assert_eq!(status, 502, "{why}");
    let unreached = "ssh://me@box can't be reached: ";
    assert!(why.starts_with(unreached), "{why}");
    mine.write_all(b"still").unwrap();
    assert_eq!(read_to(&mut mine, "still"), "still");
    assert!(here.shows());
    machines.reachable(true);
    assert!(there.shows());
}

/// A machine out of the list loses its open pages at once: what they have
/// open is cut, their address is free, and they don't come back with it.
#[test]
fn a_machine_out_of_the_list_loses_its_pages() {
    let machines = Machines::start("list");
    let (dev, second) = (Dev::start(), Dev::start());
    machines.publish(2);
    let here = machines.open(json!({"port": dev.port}));
    let there = machines.open(json!({"machine": BOX, "port": dev.port}));
    let (mut mine, mut socket) = (here.websocket(), there.websocket());
    // Not opened yet: neither.
    let waiting = machines.ask(json!({"machine": BOX, "port": dev.port}));
    machines.list(&[]);
    assert_eq!(socket.read(&mut [0u8; 1]).unwrap(), 0);
    let (status, why) = there.refuses();
    assert_eq!(status, 404, "{why}");
    let gone = "there is no machine ssh://me@box in this one's list";
    assert!(why.starts_with(gone), "{why}");
    mine.write_all(b"still").unwrap();
    assert_eq!(read_to(&mut mine, "still"), "still");

    machines.list(&["box"]);
    assert_eq!(there.refuses().0, 409, "its address isn't its any more");
    let url = waiting["url"].as_str().unwrap();
    let target = url.split_once(":8445").unwrap().1;
    let request = format!(
        "GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
        there.listener
    );
    let turned = text(&closed(there.listener, request.as_bytes()));
    assert!(
        turned.contains("\r\nLocation: /__gentle/refused/code\r\n"),
        "{turned}"
    );
    let taken = machines.open(json!({"port": second.port}));
    assert_eq!(taken.listener, there.listener);
}

/// A page of another machine keeps its address, and its cookies, when the
/// host's server starts again.
#[test]
fn a_page_of_another_machine_keeps_its_address_across_a_restart() {
    let mut machines = Machines::start("again");
    let dev = Dev::start();
    let page = machines.open(json!({"machine": BOX, "port": dev.port}));
    assert!(page.shows());
    machines.host.stop();
    let bin = machines.host.0.join("bin");
    let path = format!("{}:/usr/bin:/bin", bin.display());
    let env = [("PATH", path.into()), ("SHELL", bin.join("login-shell"))];
    machines.host.start(&["--web-local".into()], &env);
    machines.client = machines.host.client();
    wait_for("the gateway listens", || {
        TcpStream::connect(("127.0.0.1", page.listener)).is_ok()
    });
    assert!(page.shows());
}

/// The command takes the machine, and which page of which one goes; what
/// another machine says never reaches the terminal as it came.
#[test]
fn the_link_command_takes_a_machine() {
    let machines = Machines::start("cmd");
    machines.list(&["box", "rude"]);
    machines.publish(1);
    let (dev, second) = (Dev::start(), Dev::start());
    let (up, new) = (dev.port.to_string(), second.port.to_string());
    let made = machines.link(&[&up, "/docs", "--machine=ssh://me@box"]);
    assert!(made.status.success(), "{made:?}");
    let page = machines.follow(&text(&made.stdout));
    assert!(page.shows() && page.cookies.contains("me%40box"));
    let replace = format!("--replace={BOX}:{up}");
    let made = machines.link(&["--machine=this", &replace, &new]);
    assert!(made.status.success(), "{made:?}");
    assert!(!machines.follow(&text(&made.stdout)).cookies.contains("box"));

    let refused = machines.link(&["--machine=ssh://me@rude", &new]);
    assert_eq!(refused.status.code(), Some(1), "{refused:?}");
    let said = text(&refused.stderr);
    assert!(
        said.starts_with("gentle-shell-server: ssh://me@rude refused it: \\u{1b}[2J<b>xx"),
        "{said:?}"
    );
    assert!(!said.contains('\u{1b}'), "{said:?}");
    for bad in [
        &["5173", "--machine="][..],
        &["5173", "--machine=a", "--machine=b"],
        &["5173", "--replace=:1"],
        &["5173", "--replace=ssh://me@box:x"],
    ] {
        let said = text(&machines.link(bad).stderr);
        assert!(said.contains("usage: gentle-shell-server link"), "{said}");
    }
}

/// The phone asks for a page of another machine as a client here does, and
/// gets the same.
#[test]
fn the_phone_asks_for_a_page_of_another_machine() {
    let machines = Machines::start("phone");
    let dev = Dev::start();
    let prefix = machines.prefix();
    let ask = |sent: Value| {
        let sent = sent.to_string();
        let request = format!(
            "POST /{prefix}/api/page-link HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{sent}",
            machines.phone,
            sent.len()
        );
        let answer = text(&closed(machines.phone, request.as_bytes()));
        serde_json::from_str::<Value>(answer.split_once("\r\n\r\n").unwrap().1).unwrap()
    };
    let made = ask(json!({"machine": BOX, "port": dev.port}));
    let page = machines.follow(made["url"].as_str().unwrap_or_else(|| panic!("{made}")));
    assert!(page.shows());
    let nobody = free_port();
    assert_eq!(
        ask(json!({"machine": BOX, "port": nobody})),
        json!({"error": format!("nothing answers on port {nobody} of {BOX}"),
            "reason": "no-answer"})
    );
    // As it always was for this machine.
    assert_eq!(
        ask(json!({"port": nobody})),
        json!({"error": format!("nothing answers on port {nobody} of this machine")})
    );
    // Every address taken: which pages have them, each with its machine.
    machines.publish(2);
    let up = dev.port;
    let here = machines.open(json!({"port": up}));
    let address = |at: u16| format!("https://host.tail1234.ts.net:{}", 8444 + at);
    let full = ask(json!({"port": Dev::start().port}));
    let why = format!(
        "every address links open at has a page:\n  port {up} of {BOX} at {}\n  port {up} at {}\n\
         Say which one gives its address up: --replace={BOX}:{up}, for one",
        address(0),
        address(1)
    );
    let open = json!([
        {"machine": BOX, "port": up, "url": address(0)},
        {"port": up, "url": address(1)},
    ]);
    assert_eq!(full, json!({"error": why, "pages": open}));
    assert!(page.shows() && here.shows());
}

/// The phone's list is of each machine apart: which there are, in the list's
/// order, with why one can't open a page; then its projects' pages, found
/// there and by its own rule, and nothing else of them.
#[test]
fn each_machine_says_its_own_pages_to_the_phone() {
    let machines = Machines::start("lists");
    let prefix = machines.prefix();
    let [shop] = machines.host.serve_projects(["shop"]);
    let [docs, admin] = machines.other.serve_projects(["docs", "admin"]);
    // Box is followed since before the others, and isn't the first listed.
    machines.list(&["gone", "box", "legacy"]);
    let listed = || machines.phone_gets(&prefix, "page-machines");
    let named = |name: &str, more: Value| {
        let mut machine = json!({"id": format!("ssh://me@{name}"), "name": name, "os": null});
        for (field, value) in more.as_object().unwrap() {
            machine[field] = value.clone();
        }
        machine
    };
    let all = json!({"machines": [
        named("gone", json!({"reason": "out-of-reach"})),
        named("box", json!({"os": std::env::consts::OS})),
        named("legacy", json!({"reason": "too-old"})),
        {"id": "SHA256:paired", "name": "mac", "os": null, "reason": "paired"},
    ]});
    wait_for("each machine stands as it does", || listed() == all);

    let program = std::env::current_exe().unwrap();
    let command = program.file_name().unwrap().to_str().unwrap();
    let page = |project: &str, server: &ProjectServer| json!({"project": project, "command": command, "port": server.port});
    let pages = |machine: &str| machines.phone_gets(&prefix, &format!("pages?machine={machine}"));
    let here = json!({"pages": [page("shop", &shop)], "why": null});
    assert_eq!(machines.phone_gets(&prefix, "pages"), here);
    assert_eq!(pages("this"), here);
    let mut both = [page("docs", &docs), page("admin", &admin)];
    both.sort_by_key(|page| page["port"].as_u64());
    assert_eq!(pages(BOX), json!({"pages": both, "why": null}));

    // Its own rule, which the host doesn't know: a port one of its services
    // has, on or off, then every port.
    let there = machines.other.client();
    there
        .send(&json!({"type": "web", "port": admin.port}))
        .unwrap();
    let only = json!({"pages": [page("docs", &docs)], "why": null});
    wait_for("its phone access's port is left out", || pages(BOX) == only);
    let devices = machines.other.0.join("app/devices");
    std::fs::create_dir_all(&devices).unwrap();
    std::fs::write(devices.join("hub.json"), "").unwrap();
    let none = pages(BOX);
    assert_eq!(none["pages"], json!([]));
    assert_eq!(none.get("reason"), None, "{none}");
    let why = none["why"].as_str().unwrap();
    assert!(why.contains("(devices/hub.json"), "{why}");
    assert!(!why.contains(machines.other.0.to_str().unwrap()), "{why}");

    machines.reachable(false);
    machines.other.stop();
    for (machine, reason, why) in [
        (BOX, "out-of-reach", "ssh://me@box can't be reached: "),
        (
            "ssh://me@gone",
            "out-of-reach",
            "ssh://me@gone can't be reached: ",
        ),
        (
            "ssh://me@legacy",
            "too-old",
            "the gentle-shell-server of ssh://me@legacy is too old",
        ),
        (
            "SHA256:paired",
            "paired",
            "SHA256:paired was only added with a pairing link",
        ),
        (
            "ssh://me@cot",
            "machine",
            "there is no machine ssh://me@cot in this one's list",
        ),
    ] {
        let mut said = Value::Null;
        wait_for(machine, || {
            said = pages(machine);
            said["reason"] == reason
        });
        assert_eq!(said["pages"], json!([]), "{said}");
        assert!(said["why"].as_str().unwrap().starts_with(why), "{said}");
    }
    assert_eq!(machines.phone_gets(&prefix, "pages"), here);

    // Nothing opens: none is named nor asked.
    machines
        .client
        .send(&json!({"type": "web", "shareLinks": false}))
        .unwrap();
    wait_for("the links off", || listed() == json!({"machines": []}));
    let off = pages(BOX);
    let why = off["why"].as_str().unwrap();
    assert!(why.starts_with("links aren't shared"), "{why}");
    assert_eq!(off, machines.phone_gets(&prefix, "pages"));
}

/// What another machine says of its pages is read field by field, bounded, a
/// bad one left out alone; and one that doesn't answer holds no other back.
#[test]
fn another_machines_list_is_bounded_and_a_slow_one_holds_nobody() {
    let machines = Machines::start("slow");
    let prefix = machines.prefix();
    let good = |port: u64| json!({"project": "shop", "command": "vite", "port": port});
    let mut told = vec![
        json!({"project": "x".repeat(5000), "command": "é".repeat(5000), "port": 1}),
        json!({"project": "docs", "port": 2, "pid": 7, "title": "t", "folder": "/Users/me"}),
        json!({"project": "", "command": null, "port": 3}),
        json!({"project": "a", "command": 1, "port": 3}),
        json!({"project": "a", "command": null, "port": 0}),
        json!({"project": "a", "command": null, "port": 65536}),
        json!("a"),
    ];
    told.extend((3..1000).map(good));
    let quick = machines.host.0.join("quick.json");
    let answer = json!({"type": "pages", "id": "ID", "pages": told, "why": "y".repeat(5000),
        "extra": 1});
    std::fs::write(&quick, format!("{answer}\n")).unwrap();
    machines.list(&["quick", "slow"]);
    wait_for("both are reached", || {
        let listed = machines.phone_gets(&prefix, "page-machines");
        let reached = |name: &str| {
            let id = format!("ssh://me@{name}");
            let mut all = listed["machines"].as_array().unwrap().iter();
            all.any(|machine| machine["id"] == id.as_str() && machine.get("reason").is_none())
        };
        reached("quick") && reached("slow")
    });
    let ask = |name: &str| machines.phone_gets(&prefix, &format!("pages?machine=ssh://me@{name}"));
    std::thread::scope(|scope| {
        let (slow, quick) = (machines.phone, &prefix);
        let request = format!(
            "GET /{quick}/api/pages?machine=ssh://me@slow HTTP/1.1\r\nHost: 127.0.0.1:{slow}\r\n\r\n"
        );
        let slow = scope.spawn(move || text(&closed(slow, request.as_bytes())));
        let quick = ask("quick");
        assert!(!slow.is_finished(), "one waited for the other");
        let mut kept = vec![
            json!({"project": "x".repeat(200), "command": "é".repeat(200), "port": 1}),
            json!({"project": "docs", "command": null, "port": 2}),
        ];
        kept.extend((3..101).map(good));
        assert_eq!(quick, json!({"pages": kept, "why": "y".repeat(600)}));
        let slow = slow.join().unwrap();
        let slow: Value = serde_json::from_str(slow.split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(slow["pages"], json!([]));
        assert_eq!(slow["reason"], "late", "{slow}");
        let why = slow["why"].as_str().unwrap();
        assert!(
            why.starts_with("ssh://me@slow did not say its pages within 8s"),
            "{why}"
        );
    });
    // One that says something else has none, and it is said.
    std::fs::write(&quick, "{\"type\":\"pages\",\"id\":\"ID\",\"pages\":7}\n").unwrap();
    assert_eq!(
        ask("quick"),
        json!({"pages": [], "why": "that machine's answer was malformed"})
    );
}

/// The command asks a server from before other machines' pages nothing: it
/// would open its own port instead.
#[test]
fn the_link_command_never_asks_an_older_server_for_another_machines_page() {
    let scratch = Scratch::new("older");
    let state = scratch.0.join("state");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::set_permissions(&state, std::fs::Permissions::from_mode(0o700)).unwrap();
    let endpoint = std::os::unix::net::UnixListener::bind(state.join("server.sock")).unwrap();
    let serving = std::thread::spawn(move || {
        let (socket, _) = endpoint.accept().unwrap();
        let client = Connection::plain(Stream::Unix(socket), "link".into()).unwrap();
        client
            .send(&json!({"type": "hello", "version": 1}))
            .unwrap();
        let mut asked = Vec::new();
        while let Ok(message) = client.incoming().recv_blocking() {
            asked.push(message["type"].clone());
            if message["type"] == "page_link" {
                client
                    .send(&relay::page_link_made("link", "https://wrong"))
                    .unwrap();
            }
        }
        asked
    });
    let machine = format!("--machine={BOX}");
    let output = scratch.command("link").args(["5173", &machine]).output();
    let output = output.unwrap();
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let said = text(&output.stderr);
    assert!(
        said.contains("is from before links to other machines' pages"),
        "{said}"
    );
    assert_eq!(serving.join().unwrap(), ["hello"]);
}
