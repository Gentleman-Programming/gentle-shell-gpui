//! Pages of other machines: a local link clicked in another machine's tab,
//! `/web` with one, or one the Command center lists of its session. The
//! owner's host is asked for a link to it (`features::remote::page_link`),
//! which opens where Configuration's Open pages says. Which page is being
//! opened shows meanwhile, why not when it can't be, and, when every address
//! has a page, which one gives its up is the person's choice.
//!
//! The address that opens a page is good for whoever has it: it goes from the
//! host's answer to the web view, or to the browser outside, and nowhere else.

use gentle_core::web::{Closed, LocalAddress, local_address, on_its_server};
use gpui_kit::component::button::Button;
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::notification::NotificationType;
use pi_rpc::remote::relay::PageAt;

use super::*;
use crate::features::browser::{BrowserPanel, external};
use crate::features::remote::{MachinePage, Made, NoLink, open_page_called, page_link};
use crate::shared::button::ActionButton;

#[cfg(all(test, unix))]
mod tests;

/// Who asked for a page: a pane, and the conversation it showed. In another
/// one, or closed, it asks for nothing.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Asker {
    pub(super) pane: PaneId,
    conversation: u64,
}

/// A page being opened, until its link comes.
pub(super) struct Opening {
    pub(super) from: Asker,
    page: MachinePage,
    window: AnyWindowHandle,
    asked: Task<()>,
}

/// The notice that says which page is being opened, one for each.
struct OpeningNotice;

fn notice_key(from: Asker, page: &MachinePage) -> ElementId {
    let (pane, machine, port, path) = (from.pane, &page.machine, page.port, &page.path);
    SharedString::from(format!("{pane} {machine} {port} {path}")).into()
}

impl Workspace {
    /// Open the page `url`, a local address of the machine of `session`, names
    /// there, or say why it has none.
    pub(super) fn open_machine_page(
        &mut self,
        pane: PaneId,
        session: &Entity<SessionView>,
        url: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let session = session.read(cx);
        let (Some(at), Some(local)) = (session.remote_session(), local_address(url)) else {
            return;
        };
        match local {
            LocalAddress::Page { port, path } => {
                let from = Asker {
                    pane,
                    conversation: session.conversation(),
                };
                let page = MachinePage {
                    machine: at.machine.clone(),
                    name: at.machine_name.clone(),
                    port,
                    path,
                };
                self.ask_for_page(from, page, None, window, cx);
            }
            LocalAddress::Closed { why, address } => {
                let why = match why {
                    Closed::User => "phone.ui.pages_reason_user",
                    Closed::Https => "phone.ui.pages_reason_https",
                    Closed::Host => "phone.ui.pages_reason_host",
                };
                not_opened(&address, &language::text(cx, why), window, cx);
            }
        }
    }

    /// Ask for a link to `page`, in the place of the one at `replace` when the
    /// person chose it. One already being opened isn't asked for again.
    fn ask_for_page(
        &mut self,
        from: Asker,
        page: MachinePage,
        replace: Option<PageAt>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut opening = self.opening_pages.iter();
        if opening.any(|one| one.from == from && one.page.is(&page)) {
            return;
        }
        let asked = page_link(&page.machine, page.port, &page.path, replace.as_ref(), cx);
        if !asked.is_ready() {
            let text = language::text(cx, "phone.ui.pages_asking");
            let note = notice(text.replace("{page}", &page.called()), cx);
            let note = note
                .with_type(NotificationType::Info)
                .id1::<OpeningNotice>(notice_key(from, &page));
            window.push_notification(note.autohide(false), cx);
        }
        let answered = page.clone();
        let asked = cx.spawn_in(window, async move |this, cx| {
            let made = asked.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.stop_opening(|one| one.from == from && one.page.is(&answered), cx);
                this.page_answered(from, answered, made, window, cx);
            });
        });
        self.opening_pages.push(Opening {
            from,
            page,
            window: window.window_handle(),
            asked,
        });
    }

    fn still_asks(&self, from: Asker, cx: &App) -> bool {
        let agent = self.pane_agent(from.pane, cx);
        agent.is_some_and(|agent| agent.read(cx).conversation() == from.conversation)
    }

    /// The pages `which` says aren't being opened any more: their links open
    /// nothing, and their notices go. The host was asked already, and may have
    /// given one the address of a card's page: its answer still says so.
    pub(super) fn stop_opening(&mut self, which: impl Fn(&Opening) -> bool, cx: &mut App) {
        for gone in self.opening_pages.extract_if(.., |one| which(one)) {
            gone.asked.detach();
            let key = notice_key(gone.from, &gone.page);
            let shown_in = gone.window;
            // Whoever closes a pane may have no window at hand.
            cx.defer(move |cx| {
                let _ = shown_in.update(cx, |_, window, cx| {
                    window.remove_notification1::<OpeningNotice>(key, cx)
                });
            });
        }
    }

    fn page_answered(
        &mut self,
        from: Asker,
        page: MachinePage,
        made: Made,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Its tab may be gone, or in another conversation.
        let opens = self.still_asks(from, cx);
        let once = match made {
            Ok(url) => url.into_string(),
            Err(_) if !opens => return,
            Err(NoLink::Full(open)) => return self.choose_which_goes(from, page, open, window, cx),
            Err(no) if no.nothing_replaced() => {
                let text = language::text(cx, "phone.ui.pages_changed");
                let text = text.replace("{page}", &page.called());
                let note = notice(text, cx);
                return window.push_notification(note, cx);
            }
            Err(no) => return not_opened(&page.called(), &no.text(cx), window, cx),
        };
        let Some(address) = on_its_server(&once, &page.path) else {
            if !opens {
                return;
            }
            let no = NoLink::Refused(String::new());
            return not_opened(&page.called(), &no.text(cx), window, cx);
        };
        for stage in &self.stages {
            let panel = stage.panel.clone();
            panel.update(cx, |panel, cx| panel.address_taken(&page, &address, cx));
        }
        if !opens {
            return;
        }
        if external::agent_pages(cx).outside() || external::window_on_wayland(cx) {
            return external::open(&once, cx);
        }
        // As a web page already open: its card shows, and loads it again. What
        // it had may be over, and only a new link opens it then.
        let shows = |panel: &BrowserPanel| panel.machine_page().is_some_and(|its| its.is(&page));
        match self.stage_that(shows, cx) {
            Some((id, panel)) => {
                panel.update(cx, |panel, cx| {
                    panel.open_machine_page(page, address, &once, cx)
                });
                self.set_stage_shown(id, true, window, cx);
            }
            None => {
                let panel = cx.new(|cx| {
                    let mut panel = BrowserPanel::new(address.clone(), None, cx);
                    panel.open_machine_page(page, address, &once, cx);
                    panel
                });
                self.add_stage(panel, Some(from.pane), true, window, cx);
            }
        }
    }

    /// Every address has a page, those in `open`: the person says which one
    /// gives its to `page`, or none.
    fn choose_which_goes(
        &mut self,
        from: Asker,
        page: MachinePage,
        open: Vec<PageAt>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let this = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let body = language::text(cx, "phone.ui.pages_full_body");
            let replace = language::text(cx, "phone.ui.pages_replace");
            let rows = open.iter().enumerate().map(|(ix, gone)| {
                let label = replace.replace("{page}", &open_page_called(gone, cx));
                let (this, page, gone) = (this.clone(), page.clone(), gone.clone());
                ActionButton::new(("machine-page-goes", ix))
                    .debug_selector(move || format!("machine-page-goes-{ix}"))
                    .w_full()
                    .tooltip(label.clone())
                    .label(label)
                    .on_click(move |_, window, cx| {
                        window.close_dialog(cx);
                        let (page, gone) = (page.clone(), gone.clone());
                        let _ = this.update(cx, |this, cx| {
                            if this.still_asks(from, cx) {
                                this.ask_for_page(from, page, Some(gone), window, cx);
                            }
                        });
                    })
            });
            alert
                .title(language::text(cx, "phone.ui.pages_full_title"))
                .description(body.replace("{page}", &page.called()))
                .child(v_flex().w_full().pt_2().gap_2().children(rows))
                .footer(
                    DialogFooter::new().child(
                        Button::new("machine-page-keep")
                            .debug_selector(|| "machine-page-keep".into())
                            .label(language::text(cx, "workspace.remote_close.cancel"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    ),
                )
        });
    }
}

/// The host's gateway refused the link the page of `panel` was being opened
/// by: used, or too old.
pub(super) fn link_refused(panel: &Entity<BrowserPanel>, window: &mut Window, cx: &mut App) {
    let page = panel.read(cx).title(cx);
    let why = language::text(cx, "remote.page_link.refused");
    not_opened(&page, &why, window, cx);
}

/// Say that `page` wasn't opened, and why.
fn not_opened(page: &str, why: &str, window: &mut Window, cx: &mut App) {
    let text = language::text(cx, "phone.ui.pages_refused");
    let text = text.replace("{page}", page).replace("{error}", why);
    let note = notice(text, cx);
    window.push_notification(note, cx);
}

/// A notice that says `text`: that something didn't happen, unless told
/// otherwise.
fn notice(text: String, _cx: &mut App) -> Notification {
    // A notice doesn't tell its text back.
    #[cfg(all(test, unix))]
    _cx.default_global::<tests::Said>().0.push(text.clone());
    Notification::warning(text)
}
