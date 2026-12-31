//! A conversation picked in another tab's list and kept by a WSL distro's
//! store: a tab switches to it only while it runs where that distro keeps
//! it, checked when it is picked and again right before the switch is asked.

use gentle_core::backend::Backend;
use gentle_core::transcript::Item;

use super::tab_in;
use crate::features::sessions::backend_refusal;

const FILE: &str = "/home/me/sessions/a.jsonl";

fn distro(name: &str) -> Backend {
    Backend::Wsl {
        distro: name.into(),
    }
}

/// The last line the tab showed, when it is a notice.
fn last_notice(items: &[Item]) -> Option<&str> {
    match items.last() {
        Some(Item::Notice { text, .. }) => Some(text),
        _ => None,
    }
}

/// A tab of Debian's is not asked for a conversation Ubuntu keeps: it says
/// why and keeps no resume for later. Debian's own, however its name is
/// spelled, waits for the agent as before.
#[gpui::test]
fn a_tab_never_waits_to_switch_to_a_conversation_its_backend_does_not_keep(
    cx: &mut gpui_kit::TestAppContext,
) {
    let folder = r"\\wsl.localhost\NoSuchGsDebian\home\me\w";
    let (view, cx) = tab_in(cx, folder.into());
    view.update(cx, |view, cx| {
        let ubuntu = distro("NoSuchGsUbuntu");
        view.resume_when_ready(FILE.into(), Some(ubuntu.clone()), cx);
        assert_eq!(view.backend.pending_session, None, "nothing waits");
        let why = backend_refusal(&ubuntu, &distro("NoSuchGsDebian"), cx);
        assert_eq!(last_notice(&view.transcript.items), why.as_deref());

        view.resume_when_ready(FILE.into(), Some(distro("nosuchgsdebian")), cx);
        assert_eq!(view.backend.pending_session, Some(FILE.into()));
    });
}

/// A tab that took a resume while its agent started, and runs elsewhere by
/// the time it would ask for it, asks nothing: it says why and lets the
/// resume go.
#[gpui::test]
fn the_backend_is_checked_again_right_before_the_switch(cx: &mut gpui_kit::TestAppContext) {
    let folder = r"\\wsl.localhost\NoSuchGsUbuntu\home\me\w";
    let (view, cx) = tab_in(cx, folder.into());
    view.update(cx, |view, cx| {
        let ubuntu = distro("NoSuchGsUbuntu");
        view.resume_when_ready(FILE.into(), Some(ubuntu.clone()), cx);
        assert_eq!(view.backend.pending_session, Some(FILE.into()), "it waits");

        view.runs_on_for_test(Backend::Local);
        let before = view.transcript.items.len();
        view.run_pending_actions(cx);
        assert_eq!(view.backend.pending_session, None, "it no longer waits");
        assert!(view.opening.is_none(), "no switch was asked");
        assert_eq!(view.transcript.items.len(), before + 1);
        let why = backend_refusal(&ubuntu, &Backend::Local, cx);
        assert_eq!(last_notice(&view.transcript.items), why.as_deref());
    });
}

/// A resume whose owner isn't known waits for the agent as before, wherever
/// the tab runs.
#[gpui::test]
fn a_resume_without_an_owner_waits_as_before(cx: &mut gpui_kit::TestAppContext) {
    let folder = r"\\wsl.localhost\NoSuchGsDebian\home\me\w";
    let (view, cx) = tab_in(cx, folder.into());
    view.update(cx, |view, cx| {
        let before = view.transcript.items.len();
        view.resume_when_ready(FILE.into(), None, cx);
        assert_eq!(view.backend.pending_session, Some(FILE.into()));
        assert_eq!(view.transcript.items.len(), before);
    });
}
