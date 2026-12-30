//! Links to pages, asked of a host that answers as `gentle-shell-server`
//! does, over a connection of its own.

use std::time::{Duration, Instant};

use gentle_core::remote_machines::{Machine as Saved, SshAddress, THIS_MACHINE};
use gpui_kit::{Task, TestAppContext};
use pi_rpc::remote::Connection;
use pi_rpc::remote::relay::{self as wire, OpenPage, PageAt};
use serde_json::{Value, json};

use super::Scratch;
use super::agents::pair;
use crate::features::remote::links::{Made, NoLink, page_link};
use crate::features::remote::{reconnect, serve_machine};

const BOX: &str = "ssh://me@box";
const HOME: &str = "ssh://me@home";

fn hello(instance: &str) -> Value {
    json!({"type": "hello", "version": 1, "instance": instance})
}

/// A host's `hello`, which makes links for this app.
fn host_hello() -> Value {
    let mut hello = hello("home");
    hello["host"] = json!(true);
    hello["linkMachines"] = json!(true);
    hello
}

fn saved(key: &str) -> Saved {
    if key == THIS_MACHINE {
        return Saved::this_machine();
    }
    let Some(address) = key.strip_prefix("ssh://") else {
        return Saved {
            name: "paired".into(),
            host: "here".into(),
            port: 47470,
            fingerprint: key.into(),
        };
    };
    Saved::over_ssh(&SshAddress::parse(address).unwrap())
}

/// The machine whose key is `key`, added and connected to a server that said
/// `hello`: that server's end.
fn connect(key: &str, hello: &Value, cx: &mut TestAppContext) -> Connection {
    let (placeholder, _) = pair();
    let (server, app) = pair();
    cx.update(|cx| {
        serve_machine(saved(key), placeholder, hello, Vec::new(), cx);
        reconnect(key, Some(app), hello, cx);
    });
    server
}

fn start(name: &str, cx: &mut TestAppContext) -> Scratch {
    let scratch = Scratch::new(name);
    cx.executor().allow_parking();
    scratch.start(cx);
    scratch
}

/// Let what was sent arrive.
fn tick(cx: &mut TestAppContext) {
    cx.run_until_parked();
    std::thread::sleep(Duration::from_millis(5));
}

fn ask(machine: &str, port: u16, replace: Option<&PageAt>, cx: &mut TestAppContext) -> Task<Made> {
    cx.update(|cx| page_link(machine, port, "/docs?a=1#b", replace, cx))
}

/// The next `page_link` `host` was sent.
fn asked(host: &Connection, cx: &mut TestAppContext) -> Value {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        while let Ok(message) = host.incoming().try_recv() {
            if message["type"] == "page_link" {
                return message;
            }
        }
        assert!(Instant::now() < deadline, "no link was asked for");
        tick(cx);
    }
}

/// What came of `asking`.
fn told(asking: Task<Made>, cx: &mut TestAppContext) -> Made {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !asking.is_ready() {
        assert!(Instant::now() < deadline, "nothing came of it");
        tick(cx);
    }
    cx.foreground_executor().block_test(asking)
}

fn url(made: Made) -> String {
    made.unwrap().into_string()
}

/// The host, this computer or another, is asked for the page by its machine's
/// key in the list; its own, by any key this app knows it by, by none. What
/// answers goes to who asked for it, by its id.
#[gpui_kit::test]
fn the_host_is_asked_for_a_page_by_its_machine(cx: &mut TestAppContext) {
    for host in [HOME, THIS_MACHINE] {
        let _scratch = start("links-ask", cx);
        let server = connect(host, &host_hello(), cx);
        let _other = connect(BOX, &hello("box"), cx);
        // The same run of the host's server, by another address.
        let _alias = connect("ssh://me@10.0.0.7", &hello("home"), cx);
        let mut asking = Vec::new();
        for (machine, named) in [
            (BOX, json!(BOX)),
            (host, Value::Null),
            ("ssh://me@10.0.0.7", Value::Null),
            // Not in this app's list: the host says so.
            ("ssh://me@gone", json!("ssh://me@gone")),
        ] {
            let task = ask(machine, 5173, None, cx);
            let sent = asked(&server, cx);
            assert_eq!(sent["machine"], named, "{machine}");
            let page = json!([5173, "/docs?a=1#b"]);
            assert_eq!(json!([sent["port"], sent["path"]]), page);
            assert_eq!(sent.get("replace"), None);
            asking.push((task, sent["id"].as_str().unwrap().to_string()));
        }
        // Answered out of order, and one that nobody asked for.
        server
            .send(&wire::page_link_made("other", "https://x"))
            .unwrap();
        for (_, id) in asking.iter().rev() {
            let url = format!("https://h/{id}");
            server.send(&wire::page_link_made(id, &url)).unwrap();
        }
        for (task, id) in asking {
            assert_eq!(url(told(task, cx)), format!("https://h/{id}"));
        }
    }
}

/// This computer's own pages are asked of another host by the key its list
/// has for this computer; without one, it isn't asked: it would take this
/// app's own name for itself.
#[gpui_kit::test]
fn this_computers_pages_are_asked_by_its_key_in_the_list(cx: &mut TestAppContext) {
    let _scratch = start("links-here", cx);
    let server = connect(HOME, &host_hello(), cx);
    let _here = connect(THIS_MACHINE, &hello("here"), cx);
    let alone = ask(THIS_MACHINE, 5173, None, cx);
    assert_eq!(told(alone, cx).unwrap_err(), NoLink::Machine);
    // Paired by a link first: the host can't reach it by that one.
    let paired = connect("SHA256:paired", &hello("here"), cx);
    let _asking = ask(THIS_MACHINE, 5173, None, cx);
    assert_eq!(asked(&server, cx)["machine"], "SHA256:paired");
    let _listed = connect(BOX, &hello("here"), cx);
    let _asking = ask(THIS_MACHINE, 5173, None, cx);
    assert_eq!(asked(&server, cx)["machine"], BOX);
    drop(paired);
}

/// Each refusal by its name, the pages that have every address, whose
/// machine names which gives its up, and any other in the host's words.
#[gpui_kit::test]
fn a_refusal_says_which_it_is(cx: &mut TestAppContext) {
    let _scratch = start("links-why", cx);
    let server = connect(HOME, &host_hello(), cx);
    let mut refused = |reason: Option<&str>, pages: &[OpenPage]| {
        let asking = ask(BOX, 5173, None, cx);
        let id = asked(&server, cx)["id"].as_str().unwrap().to_string();
        let no = wire::page_link_refused(&id, "why not", reason, pages);
        server.send(&no).unwrap();
        told(asking, cx).unwrap_err()
    };
    for (reason, no) in [
        ("machine", NoLink::Machine),
        ("paired", NoLink::Paired),
        ("out-of-reach", NoLink::OutOfReach),
        ("too-old", NoLink::TooOld),
        ("own-port", NoLink::OwnPort),
        ("no-answer", NoLink::NoAnswer),
        ("busy", NoLink::Busy),
        ("late", NoLink::Late),
        ("no-port", NoLink::Refused("why not".into())),
    ] {
        assert_eq!(refused(Some(reason), &[]), no, "{reason}");
    }
    assert_eq!(refused(None, &[]), NoLink::Refused("why not".into()));
    let open = [None, Some(BOX.to_string())].map(|machine| OpenPage {
        machine,
        port: 3000,
        url: "https://h:8444".into(),
    });
    let pages = [None, Some(BOX.to_string())].map(|machine| PageAt {
        machine,
        port: 3000,
    });
    assert_eq!(refused(None, &open), NoLink::Full(pages.to_vec()));
    // Never by its port alone, which two of them have.
    for (page, machine) in pages.iter().zip(["this", BOX]) {
        let _asking = ask(BOX, 5173, Some(page), cx);
        let replace = json!({"machine": machine, "port": 3000});
        assert_eq!(asked(&server, cx)["replace"], replace);
    }
}

/// With no host, one that isn't connected, or one that makes no links for
/// this app, nothing is asked and it says which.
#[gpui_kit::test]
fn without_a_host_that_makes_links_it_says_which(cx: &mut TestAppContext) {
    let _scratch = start("links-none", cx);
    let _other = connect(BOX, &hello("box"), cx);
    let none = |cx: &mut TestAppContext| told(ask(BOX, 5173, None, cx), cx).unwrap_err();
    assert_eq!(none(cx), NoLink::NoHost);
    let older = json!({"type": "hello", "version": 1, "host": true});
    let server = connect(HOME, &older, cx);
    assert_eq!(none(cx), NoLink::NotOffered);
    tick(cx);
    while let Ok(message) = server.incoming().try_recv() {
        assert_ne!(message["type"], "page_link");
    }
    cx.update(|cx| reconnect(HOME, None, &older, cx));
    assert_eq!(none(cx), NoLink::HostAway);
}

/// What was asked ends with the connection, and with its time, after which
/// its answer reaches nobody, as when who asked is gone.
#[gpui_kit::test]
fn an_answer_is_waited_for_while_it_can_come(cx: &mut TestAppContext) {
    let _scratch = start("links-wait", cx);
    let server = connect(HOME, &host_hello(), cx);
    let late = ask(BOX, 5173, None, cx);
    let id = asked(&server, cx)["id"].as_str().unwrap().to_string();
    cx.executor().advance_clock(Duration::from_secs(59));
    tick(cx);
    assert!(!late.is_ready());
    cx.executor().advance_clock(Duration::from_secs(2));
    assert_eq!(told(late, cx).unwrap_err(), NoLink::Late);

    drop(ask(BOX, 5173, None, cx));
    let gone = asked(&server, cx)["id"].as_str().unwrap().to_string();
    for id in [id, gone] {
        server
            .send(&wire::page_link_made(&id, "https://late"))
            .unwrap();
    }
    let next = ask(BOX, 5173, None, cx);
    let id = asked(&server, cx)["id"].as_str().unwrap().to_string();
    server
        .send(&wire::page_link_made(&id, "https://next"))
        .unwrap();
    assert_eq!(url(told(next, cx)), "https://next");

    let cut = ask(BOX, 5173, None, cx);
    asked(&server, cx);
    drop(server);
    assert_eq!(told(cut, cx).unwrap_err(), NoLink::HostAway);
}

/// The address is good for whoever reads it: printing what came of asking
/// doesn't show it.
#[gpui_kit::test]
fn a_links_address_is_never_printed(cx: &mut TestAppContext) {
    let _scratch = start("links-secret", cx);
    let server = connect(HOME, &host_hello(), cx);
    let asking = ask(BOX, 5173, None, cx);
    let id = asked(&server, cx)["id"].as_str().unwrap().to_string();
    let made = wire::page_link_made(&id, "https://h/open?code=secret");
    server.send(&made).unwrap();
    let made = told(asking, cx);
    assert!(!format!("{made:?}").contains("secret"), "{made:?}");
    assert_eq!(url(made), "https://h/open?code=secret");
}
