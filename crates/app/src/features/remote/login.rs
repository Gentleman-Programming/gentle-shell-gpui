//! Sign in on another machine: the Sign in screen of a tab that follows one
//! of its sessions drives that machine's own sign-in helper
//! (`login_open`, `login_input`, `login_close` in
//! `pi_rpc::remote::relay`), over a connection of its own as a terminal
//! has, so credentials land in that machine's `auth.json`, never this
//! computer's. Closing it, or dropping it, stops the helper there.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context as _, Result, bail, ensure};
use pi_rpc::remote::relay::{self as wire, LoginReply};
use pi_rpc::remote::{Connection, plain};
use pi_rpc::{LoginMessage, LoginRequest};
use serde_json::Value;

use super::machines::{on_own_thread, reach};
use super::terminals::Target;

#[cfg(test)]
#[derive(Default)]
pub(crate) struct TestLoginConnections(pub std::collections::VecDeque<(Connection, Value)>);

#[cfg(test)]
impl gpui_kit::Global for TestLoginConnections {}

/// The id of the one helper a connection opens.
const ID: &str = "login";

/// How long the machine has to say its helper runs.
const REPLY: Duration = Duration::from_secs(10);

/// A sign-in helper running on another machine.
pub(crate) struct RemoteLogin {
    connection: Connection,
    /// Set once the machine said its helper closed, or the connection
    /// ended ([`follow`]): nothing reads a request after that.
    closed: Arc<AtomicBool>,
}

impl RemoteLogin {
    /// Give the helper `request`; why not once it closed, so the screen says
    /// so instead of waiting on a helper that is gone.
    pub(crate) fn request(&self, request: &LoginRequest) -> Result<()> {
        ensure!(!self.closed.load(Ordering::SeqCst), "sign-in helper closed");
        self.connection.send(&wire::login_input(ID, request))
    }
}

impl Drop for RemoteLogin {
    /// Stop the helper there; closing the connection, after, would too.
    fn drop(&mut self) {
        let _ = self.connection.send(&wire::login_close(ID));
        self.connection.finish();
    }
}

/// The launch a sign-in on `fingerprint`'s machine carries: this
/// computer's local selection only for this machine's own server, whose
/// local sessions were served with it (only a client on this machine may
/// choose how an agent starts there). Another machine's sessions open
/// plainly and its server resolves its own launcher, so its sign-in
/// carries nothing and resolves likewise — never this app's folders,
/// which may name a different install on that machine than the one its
/// sessions run.
pub(crate) fn sign_in_launch(fingerprint: &str, options: &pi_rpc::LaunchOptions) -> wire::Launch {
    if fingerprint != gentle_core::remote_machines::THIS_MACHINE {
        return wire::Launch::default();
    }
    wire::Launch {
        system_prompt: options
            .system_prompt
            .as_deref()
            .map(|path| path.to_string_lossy().into_owned()),
        extensions: options
            .extensions
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect(),
        path: options
            .extra_path
            .iter()
            .map(|dir| dir.to_string_lossy().into_owned())
            .collect(),
        ..wire::Launch::default()
    }
}

/// Start `target`'s sign-in helper, under `launch` ([`sign_in_launch`]'s
/// selection for that machine): it and what it writes, as this computer's
/// helper gives it ([`LoginMessage::Exited`] once it ends); why not,
/// `unoffered` when the machine's server doesn't sign in there,
/// `silent` when it doesn't answer in time.
pub(crate) async fn open_login(
    target: Target,
    launch: &wire::Launch,
    unoffered: String,
    silent: String,
    cx: &mut gpui_kit::AsyncApp,
) -> Result<(RemoteLogin, async_channel::Receiver<LoginMessage>)> {
    let connection = connect(target, &unoffered, cx).await?;
    let deadline = cx.background_executor().timer(REPLY);
    let opened = open_on(&connection, Some(launch), deadline, &silent).await;
    let login = RemoteLogin {
        connection,
        closed: Arc::default(),
    };
    opened?;
    let (tx, rx) = async_channel::unbounded();
    cx.background_executor()
        .spawn(follow(
            login.connection.incoming(),
            tx,
            login.closed.clone(),
        ))
        .detach();
    Ok((login, rx))
}

/// What the helper writes, from `incoming` to `tx`, until the machine says
/// it closed or the connection ends: then `closed` is set, before
/// [`LoginMessage::Exited`].
async fn follow(
    incoming: async_channel::Receiver<Value>,
    tx: async_channel::Sender<LoginMessage>,
    closed: Arc<AtomicBool>,
) {
    while let Ok(message) = incoming.recv().await {
        let message = match wire::parse_login_reply(&message, ID) {
            Some(LoginReply::Message(message)) => message,
            Some(LoginReply::Refused(why)) => LoginMessage::Error(why),
            Some(LoginReply::Closed) => break,
            Some(LoginReply::Opened) | None => continue,
        };
        if tx.send(message).await.is_err() {
            break;
        }
    }
    closed.store(true, Ordering::SeqCst);
    let _ = tx.send(LoginMessage::Exited).await;
}

/// A connection of its own to `target`, whose server must say, again, that
/// it signs in there before it is asked to.
async fn connect(
    (target, identity): Target,
    unoffered: &str,
    _cx: &mut gpui_kit::AsyncApp,
) -> Result<Connection> {
    #[cfg(test)]
    let queued = _cx.update(|cx| {
        cx.try_global::<TestLoginConnections>()
            .is_some()
            .then(|| cx.global_mut::<TestLoginConnections>().0.pop_front())
            .flatten()
    });
    #[cfg(test)]
    if let Some((connection, hello)) = queued {
        return eligible(connection, &hello, unoffered);
    }
    let (connection, hello) = on_own_thread(move || reach(&target, identity.as_ref())).await?;
    eligible(connection, &hello, unoffered)
}

fn eligible(connection: Connection, hello: &Value, unoffered: &str) -> Result<Connection> {
    plain::check_hello(hello)?;
    ensure!(plain::runs_login(hello), "{unoffered}");
    Ok(connection)
}

/// Ask `connection`'s server to start its helper, carrying `launch`
/// when it selects anything (an empty launch asks plainly, as a server
/// from before carried none), and wait for it to say it runs, or why
/// not; `silent` once `deadline` passes first.
async fn open_on(
    connection: &Connection,
    launch: Option<&wire::Launch>,
    deadline: impl std::future::Future<Output = ()>,
    silent: &str,
) -> Result<()> {
    let open = match launch {
        Some(launch) if *launch != wire::Launch::default() => wire::login_open_with(ID, launch),
        _ => wire::login_open(ID),
    };
    connection.send(&open)?;
    let incoming = connection.incoming();
    let answered = async {
        while let Ok(message) = incoming.recv().await {
            match wire::parse_login_reply(&message, ID) {
                Some(LoginReply::Opened) => return Ok(()),
                Some(LoginReply::Refused(why)) => bail!("{why}"),
                _ => {}
            }
        }
        None.context("the connection ended before the machine answered")
    };
    smol::future::or(answered, async {
        deadline.await;
        bail!("{silent}")
    })
    .await
}

#[cfg(test)]
mod tests {
    use std::net::{TcpListener, TcpStream};

    use pi_rpc::remote::Stream;
    use serde_json::json;

    use super::*;

    fn pair() -> (Connection, Connection) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let desktop = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (relay, _) = listener.accept().unwrap();
        (
            Connection::plain(Stream::Tcp(desktop), "relay".into()).unwrap(),
            Connection::plain(Stream::Tcp(relay), "desktop".into()).unwrap(),
        )
    }

    fn run<T>(future: impl std::future::Future<Output = T>) -> T {
        smol::block_on(smol::future::or(future, async {
            smol::Timer::after(Duration::from_secs(5)).await;
            panic!("the sign-in exchange did not complete")
        }))
    }

    /// A server that doesn't say it signs in there is asked nothing.
    #[test]
    fn a_server_that_does_not_sign_in_there_is_asked_nothing() {
        for hello in [
            plain::hello(),
            json!({"type":"hello", "version":1, "login":"yes"}),
        ] {
            let (desktop, relay) = pair();
            let refused = eligible(desktop, &hello, "not there");
            assert_eq!(refused.err().unwrap().to_string(), "not there");
            assert!(run(relay.incoming().recv()).is_err());
        }
    }

    /// The open waits for the machine's answer: its helper runs, or why
    /// not, or nothing in time.
    #[test]
    fn opening_waits_for_the_machines_answer() {
        let (desktop, relay) = pair();
        let (opened, ()) = run(smol::future::zip(
            open_on(&desktop, None, std::future::pending(), "silent"),
            async {
                let open = relay.incoming().recv().await.unwrap();
                assert_eq!(open, wire::login_open(ID));
                relay.send(&wire::login_opened("other")).unwrap();
                relay.send(&wire::login_opened(ID)).unwrap();
            },
        ));
        opened.unwrap();

        let (desktop, relay) = pair();
        let (refused, ()) = run(smol::future::zip(
            open_on(&desktop, None, std::future::pending(), "silent"),
            async {
                relay.incoming().recv().await.unwrap();
                relay
                    .send(&json!({"type":"error", "id":ID, "message":"too many"}))
                    .unwrap();
            },
        ));
        assert_eq!(refused.unwrap_err().to_string(), "too many");

        let (desktop, _relay) = pair();
        let late = run(open_on(
            &desktop,
            None,
            async {
                smol::Timer::after(Duration::from_millis(50)).await;
            },
            "silent",
        ));
        assert_eq!(late.unwrap_err().to_string(), "silent");
    }

    /// The open carries the launch it was given (the same selection its
    /// sessions resolved with), so the machine's sign-in follows that
    /// launcher and its homes; an empty launch asks plainly, as before.
    #[test]
    fn opening_carries_the_launch_it_was_given() {
        let launch = wire::Launch {
            path: vec!["/opt/b/bin".into()],
            ..wire::Launch::default()
        };
        let (desktop, relay) = pair();
        let (opened, ()) = run(smol::future::zip(
            open_on(&desktop, Some(&launch), std::future::pending(), "silent"),
            async {
                let open = relay.incoming().recv().await.unwrap();
                assert_eq!(open, wire::login_open_with(ID, &launch));
                relay.send(&wire::login_opened(ID)).unwrap();
            },
        ));
        opened.unwrap();

        let (desktop, relay) = pair();
        let (opened, ()) = run(smol::future::zip(
            open_on(
                &desktop,
                Some(&wire::Launch::default()),
                std::future::pending(),
                "silent",
            ),
            async {
                let open = relay.incoming().recv().await.unwrap();
                assert_eq!(open, wire::login_open(ID));
                relay.send(&wire::login_opened(ID)).unwrap();
            },
        ));
        opened.unwrap();
    }

    /// This computer's launch options must never steer sign-in on another
    /// machine: its sessions open plainly and its server resolves its own
    /// launcher, so sign-in there carries no local launch (plain
    /// `login_open`), even when the local folders also exist on that
    /// machine. Only this machine's own sign-in carries the local
    /// selection its local sessions were served with.
    #[test]
    fn sign_in_carries_local_options_only_for_this_machine() {
        let dir = std::env::temp_dir();
        let options = pi_rpc::LaunchOptions {
            extra_path: vec![dir.clone()],
            system_prompt: None,
            extensions: Vec::new(),
        };
        assert_eq!(
            sign_in_launch("a-paired-host", &options),
            wire::Launch::default(),
            "a foreign machine's sign-in resolves there, as its sessions do"
        );
        assert_eq!(
            sign_in_launch(gentle_core::remote_machines::THIS_MACHINE, &options).path,
            [dir.to_string_lossy().into_owned()]
        );
    }

    /// Every local option — folders, system prompt and extensions —
    /// rides only this machine's own sign-in; every other machine's
    /// sign-in carries nothing at all, whatever shape its fingerprint
    /// takes, and resolves there as its plain sessions do.
    #[test]
    fn sign_in_launch_carries_all_local_options_only_for_this_machine() {
        let dir = std::env::temp_dir().join("sign-in-launch-bin");
        let prompt = std::env::temp_dir().join("sign-in-launch-prompt.md");
        let extension = std::env::temp_dir().join("sign-in-launch-extension.mjs");
        let options = pi_rpc::LaunchOptions {
            extra_path: vec![dir.clone()],
            system_prompt: Some(prompt.clone()),
            extensions: vec![extension.clone()],
        };
        for foreign in ["a-paired-host", "ssh://build-box", "tailnet://other"] {
            assert_eq!(
                sign_in_launch(foreign, &options),
                wire::Launch::default(),
                "{foreign}: no local option may steer another machine's sign-in"
            );
        }
        assert_eq!(
            sign_in_launch(gentle_core::remote_machines::THIS_MACHINE, &options),
            wire::Launch {
                path: vec![dir.to_string_lossy().into_owned()],
                system_prompt: Some(prompt.to_string_lossy().into_owned()),
                extensions: vec![extension.to_string_lossy().into_owned()],
                ..wire::Launch::default()
            },
            "this machine's own sign-in carries the selection its local sessions run with"
        );
    }

    /// Each request goes as `login_input`, as the helper reads it; dropping
    /// it stops the helper there.
    #[test]
    fn requests_go_to_the_helper_and_dropping_it_closes_it() {
        let (desktop, relay) = pair();
        let login = RemoteLogin {
            connection: desktop,
            closed: Arc::default(),
        };
        let answer = LoginRequest::Answer {
            id: 4,
            value: "sk-key".into(),
        };
        login.request(&answer).unwrap();
        let incoming = relay.incoming();
        assert_eq!(
            run(incoming.recv()).unwrap(),
            json!({"type":"login_input", "id":ID,
                "request":{"type":"response", "id":4, "value":"sk-key"}})
        );
        drop(login);
        assert_eq!(run(incoming.recv()).unwrap(), wire::login_close(ID));
    }

    /// Once the machine says its helper closed, or the connection ends,
    /// the screen hears it ended and a request fails at once: nothing
    /// waits on a helper that is gone.
    #[test]
    fn requests_fail_once_the_helper_closed() {
        for closes in [true, false] {
            let (desktop, relay) = pair();
            let login = RemoteLogin {
                connection: desktop,
                closed: Arc::default(),
            };
            let (tx, rx) = async_channel::unbounded();
            relay
                .send(&wire::login_message(ID, &json!({"type": "ready"})))
                .unwrap();
            login.request(&LoginRequest::List).unwrap();
            if closes {
                relay.send(&wire::login_closed(ID)).unwrap();
            } else {
                // What it sent goes out first; then it ends.
                relay.finish();
                drop(relay);
            }
            run(follow(
                login.connection.incoming(),
                tx,
                login.closed.clone(),
            ));
            assert_eq!(rx.try_recv(), Ok(LoginMessage::Ready));
            assert_eq!(rx.try_recv(), Ok(LoginMessage::Exited));
            let refused = login.request(&LoginRequest::List).unwrap_err();
            assert_eq!(refused.to_string(), "sign-in helper closed", "{closes}");
        }
    }
}
