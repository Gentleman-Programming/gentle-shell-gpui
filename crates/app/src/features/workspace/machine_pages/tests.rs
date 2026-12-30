//! A local link of another machine's tab, from the click to the page, with a
//! host that answers as `gentle-shell-server` does.

use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

use gentle_core::remote_machines::{Machine as Saved, SshAddress};
use gentle_core::resources::{Kind, Resource};
use gentle_core::web_browsers::AgentPages;
use gpui_kit::component::WindowExt as _;
use gpui_kit::{Entity, Global, Modifiers, TestAppContext, VisualTestContext, px, size};
use pi_rpc::remote::relay::{self as wire, OpenPage};
use pi_rpc::remote::{Connection, Stream};
use serde_json::{Value, json};

use super::super::command_center::tests::heard;
use super::super::view::tests::workspace_window;
use super::super::{PaneId, Workspace};
use crate::features::browser::external;
use crate::features::remote::{self, OpenSession, SessionRef};
use crate::features::session::{SessionEvent, SessionView};

const BOX: &str = "ssh://me@box";
const HOME: &str = "ssh://me@home";
const LINK: &str = "http://localhost:5173/docs?a=1#b";
/// The page as the app calls it.
const PAGE: &str = ":5173 · box";
const ADDRESS: &str = "https://h:8444/docs?a=1#b";

/// What the notices said, in order.
#[derive(Default)]
pub(super) struct Said(pub(super) Vec<String>);

impl Global for Said {}

fn pair() -> (Connection, Connection) {
    let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let app = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (server, _) = listener.accept().unwrap();
    let plain = |socket, name: &str| Connection::plain(Stream::Tcp(socket), name.into()).unwrap();
    (plain(server, "server"), plain(app, "app"))
}

fn hello(instance: &str) -> Value {
    json!({"type": "hello", "version": 1, "instance": instance})
}

fn host_hello() -> Value {
    let mut hello = hello("home");
    hello["host"] = json!(true);
    hello["linkMachines"] = json!(true);
    hello
}

/// The machine whose key is `key`, connected to a server that said `hello`:
/// that server's end.
fn connect(key: &str, hello: &Value, cx: &mut VisualTestContext) -> Connection {
    let address = key.strip_prefix("ssh://").unwrap();
    let saved = Saved::over_ssh(&SshAddress::parse(address).unwrap());
    let (placeholder, _) = pair();
    let (server, app) = pair();
    cx.update(|_, cx| {
        remote::serve_machine(saved, placeholder, hello, Vec::new(), cx);
        remote::reconnect(key, Some(app), hello, cx);
    });
    server
}

/// A window with a tab of the machine `box`, and the owner's host.
struct Desk {
    workspace: Entity<Workspace>,
    cx: VisualTestContext,
    host: Option<Connection>,
    _far: Connection,
    pane: PaneId,
    session: Entity<SessionView>,
    _dir: crate::TestDir,
}

impl Desk {
    fn new(cx: &mut TestAppContext) -> Self {
        Self::with(Some(host_hello()), cx)
    }

    /// With no host when it says no `hello`.
    fn with(host: Option<Value>, cx: &mut TestAppContext) -> Self {
        let (workspace, mut cx) = workspace_window(cx);
        cx.executor().allow_parking();
        let dir = crate::TestDir::new();
        cx.update(|_, cx| {
            cx.set_reduce_motion(true);
            crate::features::files::init(cx);
            remote::load(None, Some(dir.0.join("remote")), false, cx);
        });
        let host = host.map(|hello| connect(HOME, &hello, &mut cx));
        let _far = connect(BOX, &hello("box"), &mut cx);
        cx.simulate_resize(size(px(1500.), px(1000.)));
        let at = SessionRef {
            machine: BOX.into(),
            machine_name: "box".into(),
            session: "7".into(),
            title: "agent".into(),
        };
        let (pane, session) = cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.on_open_remote_session(&OpenSession(at), window, cx);
                (ws.focused_pane().unwrap(), ws.active_session().unwrap())
            })
        });
        cx.run_until_parked();
        Self {
            workspace,
            cx,
            host,
            _far,
            pane,
            session,
            _dir: dir,
        }
    }

    /// Let what was sent arrive.
    fn tick(&mut self) {
        self.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(5));
        self.cx.run_until_parked();
        self.cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
    }

    fn click(&mut self, url: &str) {
        self.says(SessionEvent::OpenWeb(url.into()));
    }

    /// The tab's session says `event` to the window.
    fn says(&mut self, event: SessionEvent) {
        let session = self.session.clone();
        self.cx
            .update(|_, cx| session.update(cx, |_, cx| cx.emit(event)));
        self.tick();
    }

    /// The links the host was asked for since last time.
    fn asked(&mut self) -> Vec<Value> {
        for _ in 0..10 {
            self.tick();
        }
        let host = self.host.as_ref().unwrap();
        std::iter::from_fn(|| host.incoming().try_recv().ok())
            .filter(|message| message["type"] == "page_link")
            .collect()
    }

    /// The one link the host was asked for.
    #[track_caller]
    fn one(&mut self) -> Value {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let mut asked = self.asked();
            if let Some(one) = asked.pop() {
                assert!(asked.is_empty(), "{asked:?}");
                return one;
            }
            assert!(Instant::now() < deadline, "no link was asked for");
        }
    }

    /// Wait for what comes by the socket to show.
    #[track_caller]
    fn until(&mut self, shows: impl Fn(&Workspace) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !self.workspace.read_with(&self.cx, |ws, _| shows(ws)) {
            assert!(Instant::now() < deadline, "it never came");
            self.tick();
        }
        self.tick();
    }

    /// The host says `message`, which ends what was being opened.
    #[track_caller]
    fn answer(&mut self, message: Value) {
        self.host.as_ref().unwrap().send(&message).unwrap();
        self.until(|ws| ws.opening_pages.is_empty());
    }

    /// The host gives the link `asked` for, at its address on `port`.
    #[track_caller]
    fn gives(&mut self, asked: &Value, port: u16) {
        let url = format!("https://h:{port}/__gentle/open?code=secret");
        self.answer(wire::page_link_made(asked["id"].as_str().unwrap(), &url));
    }

    #[track_caller]
    fn refuses(&mut self, asked: &Value, why: &str, reason: Option<&str>, pages: &[OpenPage]) {
        let id = asked["id"].as_str().unwrap();
        self.answer(wire::page_link_refused(id, why, reason, pages));
    }

    /// Every card, as the list of pages and the card's header say it: what it
    /// is called and its address.
    fn cards(&mut self) -> Vec<(String, String)> {
        self.workspace.read_with(&self.cx, |ws, _| {
            ws.stages.iter().map(|one| one.summary.clone()).collect()
        })
    }

    /// The page of card `n` goes to `url`.
    fn goes(&mut self, n: usize, url: &str) {
        let panel = self
            .workspace
            .read_with(&self.cx, |ws, _| ws.stages[n].panel.clone());
        self.cx
            .update(|_, cx| panel.read(cx).surface().read(cx).went_to(url));
        self.tick();
    }

    fn heard(&mut self) -> String {
        heard(&mut self.cx)
    }

    /// What the last notice said.
    fn said(&mut self) -> String {
        let said = self.cx.update(|_, cx| cx.default_global::<Said>().0.pop());
        said.unwrap_or_default()
    }

    /// The only notice on screen says `text`; all of it.
    #[track_caller]
    fn told(&mut self, text: &str) -> String {
        let said = self.said();
        assert!(said.contains(text), "no {text:?} in {said}");
        assert_eq!(self.toasts(), 1, "{said}");
        self.cx.update(|window, cx| window.clear_notifications(cx));
        self.tick();
        said
    }

    fn toasts(&mut self) -> usize {
        // The one that goes is there until its way out ends.
        self.cx.executor().advance_clock(Duration::from_millis(500));
        self.tick();
        self.cx.update(|window, cx| window.notifications(cx).len())
    }

    fn press(&mut self, selector: &'static str) {
        let at = self.cx.debug_bounds(selector).expect(selector).center();
        self.cx.simulate_click(at, Modifiers::none());
        self.tick();
    }

    /// The tab closes, or its session goes to another conversation.
    fn leave(&mut self, closes: bool) {
        let (workspace, session, pane) = (self.workspace.clone(), self.session.clone(), self.pane);
        self.cx.update(|window, cx| {
            if closes {
                workspace.update(cx, |ws, cx| ws.close_pane_now(pane, window, cx));
            } else {
                session.update(cx, |session, cx| session.shows_another(cx));
            }
        });
        self.tick();
    }

    fn outside(&mut self) {
        self.cx
            .update(|_, cx| external::set_test_agent_pages(AgentPages::Browser, cx));
    }
}

fn full() -> Vec<OpenPage> {
    [(None, 3000), (Some(BOX.to_string()), 8000)]
        .map(|(machine, port)| OpenPage {
            machine,
            port,
            url: "https://h:8444".into(),
        })
        .to_vec()
}

/// A click asks the host for the page of the tab's machine, saying which it
/// opens, and its card shows it: called by its port and its machine, with its
/// address once it is there, and never the one that opens it.
#[gpui::test]
fn a_local_link_opens_the_page_of_its_machine_in_a_card(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.click(LINK);
    let asked = desk.one();
    assert_eq!(asked["machine"], BOX);
    assert_eq!(asked["port"], 5173);
    assert_eq!(asked["path"], "/docs?a=1#b");
    assert_eq!(desk.toasts(), 1);
    assert_eq!(desk.said(), format!("Asking for a link to {PAGE}…"));
    assert!(desk.cards().is_empty(), "nothing opens before its link");

    desk.gives(&asked, 8444);
    assert_eq!(desk.toasts(), 0, "it is open");
    assert_eq!(desk.cards(), [(PAGE.into(), String::new())]);
    let secret = |desk: &mut Desk| {
        let (listed, saved, url) = desk.workspace.read_with(&desk.cx, |ws, cx| {
            let url = ws.stages[0].panel.read(cx).url().to_string();
            let saved = serde_json::to_string(&ws.snapshot(cx)).unwrap();
            (format!("{:?}", ws.browser_tabs(cx)), saved, url)
        });
        let outside = desk
            .workspace
            .read_with(&desk.cx, |ws, _| format!("{:?}", ws.opened_outside));
        assert!(!saved.contains("8444"), "a card isn't saved: {saved}");
        desk.press("Copy address");
        let copied = desk.cx.update(|_, cx| cx.read_from_clipboard());
        let copied = copied.and_then(|item| item.text()).unwrap();
        for seen in [desk.heard(), listed, saved, url, outside, copied] {
            assert!(!seen.contains("secret"), "{seen}");
        }
    };
    secret(&mut desk);
    // The address that opens it isn't the page yet.
    desk.goes(0, "https://h:8444/__gentle/open?code=secret");
    assert_eq!(desk.cards(), [(PAGE.into(), String::new())]);
    desk.goes(0, ADDRESS);
    let address = ADDRESS.trim_start_matches("https://");
    assert_eq!(desk.cards(), [(PAGE.into(), address.into())]);
    secret(&mut desk);
}

/// With "Open pages" on the browser outside, it opens there, and the app
/// keeps nothing of it.
#[gpui::test]
fn a_local_link_opens_outside_when_pages_do(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.outside();
    opens_outside(desk);
}

/// So it does where no card can show a page, whatever "Open pages" says.
#[gpui::test]
fn on_wayland_a_local_link_opens_outside(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.cx
        .update(|_, cx| external::set_test_window_on_wayland(cx));
    opens_outside(desk);
}

fn opens_outside(mut desk: Desk) {
    desk.click(LINK);
    let asked = desk.one();
    assert_eq!(desk.cx.opened_url(), None);
    desk.gives(&asked, 8444);
    let opened = desk.cx.opened_url();
    let once = "https://h:8444/__gentle/open?code=secret";
    assert_eq!(opened.as_deref(), Some(once));
    assert_eq!(desk.toasts(), 0);
    let workspace = desk.workspace.clone();
    workspace.read_with(&desk.cx, |ws, _| {
        assert!(ws.stages.is_empty() && ws.opened_outside.is_empty());
    });
}

/// A local address that opens nothing from another computer says why, and the
/// host isn't asked; its user and password aren't said.
#[gpui::test]
fn a_local_address_with_no_page_says_why(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    for outside in [false, true] {
        if outside {
            desk.outside();
        }
        for (url, address, why) in [
            (
                "https://localhost:5173/a",
                "https://localhost:5173",
                "not https ones",
            ),
            (
                "http://app.localhost:3000/a",
                "http://app.localhost:3000",
                "Only pages at localhost",
            ),
            (
                "http://me:secret@localhost:3000/",
                "http://localhost:3000",
                "a user or a password",
            ),
        ] {
            desk.click(url);
            let said = desk.told(why);
            assert!(said.contains(&format!(" {address}: ")), "{said}");
            assert!(!said.contains("secret"), "{said}");
        }
    }
    assert!(desk.asked().is_empty());
    assert!(desk.cards().is_empty());
    assert_eq!(desk.cx.opened_url(), None);
}

/// What the host refuses is said in the app's words, by the page's name, and
/// the rest as the host says it.
#[gpui::test]
fn a_page_that_doesnt_open_says_why(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    for (reason, why, said) in [
        (Some("machine"), "x", "no longer in the host’s list"),
        (Some("paired"), "x", "Add it by SSH or Tailscale"),
        (Some("out-of-reach"), "x", "Check that it is on"),
        (Some("too-old"), "x", "Update it there"),
        (Some("own-port"), "x", "own services"),
        (Some("no-answer"), "x", "Nothing answers on that port"),
        (Some("busy"), "x", "Try again in a moment"),
        (None, "the sky is falling", "the sky is falling"),
        (
            None,
            "links aren't shared from this machine: start its server",
            "turn on “Share links between my devices”",
        ),
    ] {
        desk.click(LINK);
        let asked = desk.one();
        desk.refuses(&asked, why, reason, &[]);
        let all = desk.told(said);
        assert!(all.starts_with(&format!("Couldn’t open {PAGE}: ")), "{all}");
    }
    assert!(desk.cards().is_empty());
}

/// Without a host that makes links it says so, and what to do.
#[gpui::test]
fn a_page_with_no_host_to_ask_says_what_to_do(cx: &mut TestAppContext) {
    let mut desk = Desk::with(None, cx);
    desk.click(LINK);
    desk.told("Make host");
    let mut old = host_hello();
    old["linkMachines"] = json!(false);
    let mut desk = Desk::with(Some(old), cx);
    desk.click(LINK);
    desk.told("Update Gentle Shell on home");
    let mut desk = Desk::new(cx);
    desk.cx
        .update(|_, cx| remote::reconnect(HOME, None, &host_hello(), cx));
    desk.click(LINK);
    desk.told("home, the host, isn’t connected");
    // It goes while it is asked.
    let mut desk = Desk::new(cx);
    desk.click(LINK);
    desk.one();
    desk.host = None;
    desk.until(|ws| ws.opening_pages.is_empty());
    desk.told("isn’t connected");
}

/// With every address taken, the person chooses which page gives its up, each
/// by its port and its machine; nothing is replaced without that.
#[gpui::test]
fn with_every_address_taken_the_person_chooses(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.click(LINK);
    let asked = desk.one();
    assert_eq!(asked.get("replace"), None);
    desk.refuses(&asked, "all taken", None, &full());
    let heard = desk.heard();
    for name in ["Which page goes?", PAGE, ":3000 · home", ":8000 · box"] {
        assert!(heard.contains(name), "no {name} in {heard}");
    }
    assert_eq!(desk.toasts(), 0);
    desk.press("machine-page-keep");
    assert!(desk.asked().is_empty(), "nothing is replaced");
    assert!(!desk.cx.update(|window, cx| window.has_active_dialog(cx)));

    desk.click(LINK);
    let asked = desk.one();
    desk.refuses(&asked, "all taken", None, &full());
    desk.press("machine-page-goes-1");
    let asked = desk.one();
    assert_eq!(asked["replace"], json!({"machine": BOX, "port": 8000}));
    assert_eq!(asked["port"], 5173);
    // What was open changed meanwhile.
    let gone = "no address links open at has a page on 8000 to replace: leave --replace out";
    desk.refuses(&asked, gone, None, &[]);
    desk.told("nothing was replaced");
    assert!(desk.cards().is_empty());

    desk.click(LINK);
    let asked = desk.one();
    desk.refuses(&asked, "all taken", None, &full());
    desk.press("machine-page-goes-0");
    let asked = desk.one();
    assert_eq!(asked["replace"], json!({"machine": "this", "port": 3000}));
    desk.gives(&asked, 8444);
    assert_eq!(desk.cards().len(), 1);
}

/// The names fit in a narrow window at every interface size: nothing goes
/// past the dialog.
#[gpui::test]
fn the_choice_fits_a_narrow_window_at_every_size(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.click(LINK);
    let asked = desk.one();
    desk.refuses(&asked, "all taken", None, &full());
    for scale in [0.8, 1., 1.5] {
        desk.cx.update(|window, _| {
            window.set_rem_size(px(16. * scale));
        });
        desk.cx.simulate_resize(size(px(480.), px(700.)));
        desk.tick();
        for selector in [
            "machine-page-goes-0",
            "machine-page-goes-1",
            "machine-page-keep",
        ] {
            let bounds = desk.cx.debug_bounds(selector).expect(selector);
            assert!(
                bounds.left() >= px(0.) && bounds.right() <= px(480.),
                "{selector} at {scale}: {bounds:?}"
            );
            assert!(bounds.bottom() <= px(700.), "{selector} at {scale}");
        }
    }
}

/// The same link again loads in the card it has, which shows; one to another
/// path gets its own.
#[gpui::test]
fn the_same_link_again_goes_to_its_card(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.click(LINK);
    let asked = desk.one();
    desk.gives(&asked, 8444);
    desk.goes(0, ADDRESS);
    let workspace = desk.workspace.clone();
    desk.cx.update(|window, cx| {
        workspace.update(cx, |ws, cx| ws.hide_all_stages(window, cx));
    });
    desk.click(LINK);
    let asked = desk.one();
    desk.gives(&asked, 8444);
    assert_eq!(desk.cards(), [(PAGE.into(), String::new())]);
    assert!(workspace.read_with(&desk.cx, |ws, _| ws.stages[0].shown));
    desk.click("http://localhost:5173/other");
    let asked = desk.one();
    desk.gives(&asked, 8444);
    assert_eq!(desk.cards().len(), 2);
}

/// The host's gateway refuses the address of one use (used, or too old): what
/// it says isn't the page, so the card goes, one the page had before too, and
/// a notice says to click the link again. Only while it opens, and only that
/// server says so.
#[gpui::test]
fn a_link_the_gateway_refuses_leaves_no_card(cx: &mut TestAppContext) {
    const REFUSED: &str = "https://h:8444/__gentle/refused/code";
    let mut desk = Desk::new(cx);
    let open = |desk: &mut Desk| {
        desk.click(LINK);
        let asked = desk.one();
        desk.gives(&asked, 8444);
        assert_eq!(desk.cards().len(), 1);
    };
    let refused = |desk: &mut Desk| {
        desk.goes(0, REFUSED);
        assert!(desk.cards().is_empty());
        let said = desk.told("Click it again");
        assert!(
            said.starts_with(&format!("Couldn’t open {PAGE}: ")),
            "{said}"
        );
    };
    open(&mut desk);
    refused(&mut desk);
    // Its page is there: nothing it goes to later takes it away.
    open(&mut desk);
    desk.goes(0, ADDRESS);
    desk.goes(0, REFUSED);
    assert_eq!(desk.cards().len(), 1);
    // The same link again, in that card.
    open(&mut desk);
    refused(&mut desk);
    open(&mut desk);
    desk.goes(0, "https://elsewhere/__gentle/refused/code");
    assert_eq!(desk.cards().len(), 1, "another server");
    assert_eq!(desk.toasts(), 0);
}

/// Hidden before its page is there, a card has nothing to show later: it
/// goes, and says nothing.
#[gpui::test]
fn a_card_hidden_while_its_page_opens_goes(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    let workspace = desk.workspace.clone();
    for arrived in [false, true] {
        desk.click(LINK);
        let asked = desk.one();
        desk.gives(&asked, 8444);
        if arrived {
            desk.goes(0, ADDRESS);
        }
        desk.press("Hide · it stays in the top bar");
        assert_eq!(desk.cards().len(), usize::from(arrived));
        assert_eq!(desk.toasts(), 0);
        workspace.read_with(&desk.cx, |ws, _| {
            assert!(ws.stages.iter().all(|stage| !stage.shown));
        });
    }
}

/// Another page took the address of a card's: that card isn't the first
/// page's any more, nor called by it, and its link opens another.
#[gpui::test]
fn a_card_whose_address_went_to_another_page_loses_its_name(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.click(LINK);
    let asked = desk.one();
    desk.gives(&asked, 8444);
    desk.goes(0, ADDRESS);
    desk.click("http://localhost:3000");
    let asked = desk.one();
    desk.gives(&asked, 8444);
    let names = desk.cards().into_iter().map(|(name, _)| name);
    assert_eq!(names.collect::<Vec<_>>(), ["h:8444", ":3000 · box"]);
    desk.click(LINK);
    let asked = desk.one();
    desk.gives(&asked, 8445);
    let names = desk.cards().into_iter().map(|(name, _)| name);
    assert_eq!(names.collect::<Vec<_>>(), ["h:8444", ":3000 · box", PAGE]);
}

/// Two quick clicks ask once and open one page.
#[gpui::test]
fn two_quick_clicks_open_one_page(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.click(LINK);
    desk.click(LINK);
    let asked = desk.one();
    assert_eq!(desk.toasts(), 1);
    desk.gives(&asked, 8444);
    assert!(desk.asked().is_empty());
    assert_eq!(desk.cards().len(), 1);
    assert_eq!(desk.toasts(), 0);
}

/// Its tab closed, or its session in another conversation: nothing opens, and
/// nothing waits.
#[gpui::test]
fn what_a_tab_left_was_opening_doesnt_open(cx: &mut TestAppContext) {
    for closed in [true, false] {
        for choosing in [false, true] {
            let mut desk = Desk::new(cx);
            desk.click(LINK);
            let asked = desk.one();
            if choosing {
                desk.refuses(&asked, "all taken", None, &full());
            }
            desk.leave(closed);
            // Closing a tab says so.
            assert_eq!(desk.toasts(), usize::from(closed), "closed: {closed}");
            let workspace = desk.workspace.clone();
            workspace.read_with(&desk.cx, |ws, _| assert!(ws.opening_pages.is_empty()));
            if choosing {
                desk.press("machine-page-goes-1");
                assert!(desk.asked().is_empty(), "closed: {closed}");
            } else {
                desk.gives(&asked, 8444);
            }
            assert!(desk.cards().is_empty(), "closed: {closed}");
        }
    }
}

/// The page of a chosen address went when its tab was left before the answer:
/// what is open at that address isn't called by it any more, and nothing else
/// opens, in the app or outside.
#[gpui::test]
fn a_page_replaced_for_a_tab_left_loses_its_name(cx: &mut TestAppContext) {
    for closed in [true, false] {
        for outside in [false, true] {
            let mut desk = Desk::new(cx);
            desk.click("http://localhost:8000/");
            let asked = desk.one();
            desk.gives(&asked, 8444);
            desk.goes(0, "https://h:8444/");
            assert_eq!(desk.cards()[0].0, ":8000 · box");
            if outside {
                desk.outside();
            }
            desk.click(LINK);
            let asked = desk.one();
            desk.refuses(&asked, "all taken", None, &full());
            desk.press("machine-page-goes-1");
            let asked = desk.one();
            let before = desk.cx.opened_url();
            desk.leave(closed);
            desk.gives(&asked, 8444);
            desk.until(|ws| ws.stages[0].summary.0 != ":8000 · box");
            assert_eq!(desk.cards(), [("h:8444".into(), "h:8444/".into())]);
            assert_eq!(desk.cx.opened_url(), before);
        }
    }
}

/// A page the agent opens there opens nothing here, and asks nobody.
#[gpui::test]
fn a_page_its_agent_opens_there_is_left_alone(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.says(SessionEvent::AgentWeb(LINK.into()));
    assert!(desk.asked().is_empty());
    assert!(desk.cards().is_empty());
    assert_eq!(desk.toasts(), 0);
}

/// `/web` and the pages the Command center lists of the session go the same
/// way, wherever pages open.
#[gpui::test]
fn web_and_the_pages_of_the_session_open_as_its_links(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    let session = desk.session.clone();
    for outside in [false, true] {
        if outside {
            desk.outside();
        }
        desk.cx.update(|window, cx| {
            session.update(cx, |session, cx| {
                session.sends("/web http://localhost:4000", window, cx)
            });
        });
        assert_eq!(desk.one()["port"], 4000);
        for (kind, at, port) in [
            (Kind::Local, "http://localhost:4001/a", 4001),
            (Kind::Page, "http://0.0.0.0:4002/", 4002),
        ] {
            let resource = Resource {
                kind,
                at: at.into(),
                name: at.into(),
            };
            desk.cx.update(|_, cx| {
                cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("before".into()));
                session.update(cx, |session, cx| session.open_resource(&resource, cx));
            });
            assert_eq!(desk.one()["port"], port);
            let copied = desk.cx.update(|_, cx| cx.read_from_clipboard());
            assert_eq!(copied.unwrap().text().as_deref(), Some("before"));
        }
        // Each is under way: let them go.
        desk.workspace
            .clone()
            .update(&mut desk.cx, |ws, _| ws.opening_pages.clear());
    }
    assert_eq!(desk.cx.opened_url(), None);
}
