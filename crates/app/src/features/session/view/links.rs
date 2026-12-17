//! Links in an answer: a click opens one (a web page where Configuration ›
//! Devices › Browser › Open pages says, anything else as anywhere); a
//! right-click (a long press on a touch screen) offers to copy its address,
//! which a label like “Read the guide” doesn't show and copying its text
//! doesn't give.
//!
//! The menu is the tab's own: the text reports a link's click once the
//! button is released, after the answer's selection menu has already
//! looked for something to offer.

use std::path::{Path, PathBuf};

use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::*;

use gentle_core::system_open::safe_to_open;

use super::super::{SessionEvent, SessionView};
use super::paths::{Found, open_path};
use crate::features::browser::external;
use crate::shared::language;

/// The open link menu: where it was asked for, and the focus to give back.
pub(in crate::features::session) struct LinkMenu {
    menu: Entity<PopupMenu>,
    position: Point<Pixels>,
    previous_focus: Option<FocusHandle>,
    _dismiss: Subscription,
}

/// The answer text's link handler: a secondary click opens the link menu,
/// any other the link (a middle click too, as the text does by default). A
/// web page goes where the pages agents open go: a card in the app, shown
/// at once, or the browser outside it. A local file opens as a path,
/// through the system opener ([`local_link_path`]) — unless it might
/// run something, in which case in the viewer, as a path span does;
/// anything else (`mailto:`, …) opens as the system does.
pub(super) fn on_link_click(
    view: WeakEntity<SessionView>,
) -> impl Fn(&SharedString, &ClickEvent, &mut Window, &mut App) + Send + Sync + 'static {
    move |url, event, window, cx| {
        if event.is_secondary() {
            let (url, position) = (url.to_string(), event.position());
            let _ = view.update(cx, |this, cx| {
                this.open_link_menu(url, position, window, cx)
            });
        } else if event.standard_click() || event.is_middle_click() {
            if gentle_core::web_browsers::is_web_url(url) {
                if external::agent_pages(cx).outside() {
                    external::open(url, cx);
                } else {
                    let url = url.to_string();
                    let _ = view.update(cx, |_, cx| cx.emit(SessionEvent::OpenWeb(url)));
                }
            } else {
                let url = url.to_string();
                // A remote answer names the host's paths, never this
                // computer's: only a tab of this computer resolves a
                // local link at all.
                let cwd = view
                    .update(cx, |this, _| {
                        (!this.is_remote()).then(|| this.cwd().clone())
                    })
                    .ok()
                    .flatten();
                match cwd
                    .and_then(|cwd| local_link_path(&url, &cwd))
                    .and_then(probe_link)
                {
                    Some(found) => open_path(&found, true, &view, cx),
                    None if has_scheme(&url) => cx.open_url(&url),
                    None => {}
                }
            }
        }
    }
}

impl SessionView {
    fn open_link_menu(
        &mut self,
        url: String,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_link_menu(window, cx);
        let previous_focus = window.focused(cx);
        let view = cx.entity().downgrade();
        let menu = PopupMenu::build(window, cx, move |menu, _, cx| {
            menu.item(
                PopupMenuItem::new(language::text(cx, "session.view.copy_link"))
                    .icon(Icon::new(IconName::Link))
                    .on_click(move |_, _, cx| {
                        let url = url.clone();
                        let _ = view.update(cx, |this, cx| this.copy_text(url, cx));
                    }),
            )
        });
        menu.focus_handle(cx).focus(window, cx);
        let dismiss = cx.subscribe_in(&menu, window, |this, menu, _: &DismissEvent, window, cx| {
            if this
                .live
                .link_menu
                .as_ref()
                .is_some_and(|m| &m.menu == menu)
            {
                this.close_link_menu(window, cx);
            }
        });
        self.live.link_menu = Some(LinkMenu {
            menu,
            position,
            previous_focus,
            _dismiss: dismiss,
        });
        cx.notify();
    }

    fn close_link_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.live.link_menu.take() else {
            return;
        };
        if open.menu.focus_handle(cx).contains_focused(window, cx)
            && let Some(previous) = open.previous_focus
        {
            previous.focus(window, cx);
        }
        cx.notify();
    }

    /// The link menu over everything, where it was asked for.
    pub(super) fn render_link_menu(&self) -> Option<AnyElement> {
        let open = self.live.link_menu.as_ref()?;
        Some(
            deferred(
                anchored()
                    .position(open.position)
                    .snap_to_window_with_margin(px(8.))
                    .child(open.menu.clone()),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }
}

/// A clicked link as a local place, relative ones against the tab's
/// folder (`./docs/example.md`, `/abs/path`, `file://…`), as the file
/// viewer's preview links resolve theirs. The system opener takes a
/// path: the link's text handed to it as a URL is malformed, and macOS
/// answers with Finder error -50 instead of opening anything. `None`
/// for a URL with a scheme (`mailto:`, …), which stays a URL, and for
/// a bare anchor, which goes nowhere. A fragment or query is not part
/// of the place, and neither is a `localhost` authority.
fn local_link_path(url: &str, cwd: &Path) -> Option<PathBuf> {
    let url = url.trim();
    let rest = match url.strip_prefix("file://") {
        // `file://localhost/…` names this host: the authority is no folder.
        Some(rest) => rest
            .strip_prefix("localhost")
            .filter(|r| r.starts_with('/'))
            .unwrap_or(rest),
        None if has_scheme(url) => return None,
        None => url,
    };
    let end = rest.find(['?', '#']).unwrap_or(rest.len());
    let path = percent_decode(&rest[..end]);
    // A Windows file URI carries a slash before the drive (`/C:/…`),
    // which as a path would name a folder `C:` under the current drive.
    #[cfg(windows)]
    let path = if path.as_bytes().first() == Some(&b'/')
        && path
            .as_bytes()
            .get(1)
            .is_some_and(|b| b.is_ascii_alphabetic())
        && path.as_bytes().get(2) == Some(&b':')
    {
        path[1..].to_string()
    } else {
        path
    };
    // An absolute path replaces `cwd`.
    (!path.is_empty()).then(|| cwd.join(path))
}

/// Ask the disk about a clicked local link, as the probe of a path span
/// does: opening a symlink opens its target, so both names have to pass
/// [`safe_to_open`], and a file with an execute bit never goes to the
/// system. The routing is `open_path`'s: what might run stays in the
/// viewer (a file) or is only revealed (a folder).
fn probe_link(path: PathBuf) -> Option<Found> {
    let meta = std::fs::metadata(&path).ok()?;
    let dir = meta.is_dir();
    let system_open = !executable(&meta)
        && safe_to_open(&path, dir)
        && std::fs::canonicalize(&path).is_ok_and(|target| safe_to_open(&target, dir));
    Some(Found {
        path,
        line: None,
        dir,
        system_open,
    })
}

/// A file with an execute permission bit: opening it may run it.
fn executable(meta: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        meta.is_file() && meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        false
    }
}

/// `url` starts with a URL scheme (`https:`, `mailto:`). A single letter
/// is a Windows drive, not a scheme.
fn has_scheme(url: &str) -> bool {
    let Some((scheme, _)) = url.split_once(':') else {
        return false;
    };
    scheme.len() > 1
        && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

/// `%XX` escapes decoded; text that doesn't decode to UTF-8 stays as is.
fn percent_decode(text: &str) -> String {
    if !text.contains('%') {
        return text.to_string();
    }
    let hex = |b: Option<&u8>| b.and_then(|b| char::from(*b).to_digit(16));
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match (bytes[i], hex(bytes.get(i + 1)), hex(bytes.get(i + 2))) {
            (b'%', Some(high), Some(low)) => {
                out.push((high * 16 + low) as u8);
                i += 3;
            }
            (byte, _, _) => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| text.to_string())
}
