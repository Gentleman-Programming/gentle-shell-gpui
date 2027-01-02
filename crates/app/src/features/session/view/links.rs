//! Links in an answer: a click opens one (a web page where Configuration ›
//! Devices › Browser › Open pages says, anything else as anywhere); a
//! right-click (a long press on a touch screen) offers to copy its address,
//! which a label like “Read the guide” doesn't show and copying its text
//! doesn't give.
//!
//! The menu is the tab's own: the text reports a link's click once the
//! button is released, after the answer's selection menu has already
//! looked for something to offer.

use std::borrow::Cow;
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
                // A `file:` link never falls back to the URL opener: on
                // a remote tab it would open this computer's file, and
                // for a missing local target it would open nothing
                // useful there either. Only non-file schemes do.
                let fallback = has_scheme(&url) && !is_file_scheme(&url);
                match cwd.and_then(|cwd| local_link_path(&url, &cwd)) {
                    // A network (UNC) place is probed off the click
                    // thread: `metadata`/`canonicalize` on a slow or
                    // unreachable share surfacing synchronously here
                    // would hold up the whole desktop until the SMB
                    // timeout, before anything could open or refuse.
                    // `open_path` likewise revalidates a network
                    // system-open on the background executor, so the
                    // click-time recheck cannot stall the UI either.
                    Some(path) if is_network_path(&path) => {
                        let view = view.clone();
                        let url = url.clone();
                        cx.spawn(async move |cx| {
                            let found = cx
                                .background_executor()
                                .spawn(async move { probe_link(path) })
                                .await;
                            cx.update(|cx| match found {
                                Some(found) => open_path(&found, true, &view, cx),
                                None if fallback => cx.open_url(&url),
                                None => {}
                            });
                        })
                        .detach();
                    }
                    Some(path) => match probe_link(path) {
                        Some(found) => open_path(&found, true, &view, cx),
                        None if fallback => cx.open_url(&url),
                        None => {}
                    },
                    None if fallback => cx.open_url(&url),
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

    /// The link menu is open, and on screen: it has the keyboard.
    pub(crate) fn link_menu_shows(&self, window: &Window, cx: &App) -> bool {
        let open = self.live.link_menu.as_ref();
        open.is_some_and(|open| open.menu.focus_handle(cx).contains_focused(window, cx))
    }

    /// The link menu over everything, where it was asked for.
    pub(crate) fn render_link_menu(&self) -> Option<AnyElement> {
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
    let url = unwrapped(url);
    let rest: Cow<'_, str> = if is_file_scheme(url) {
        let after = &url["file:".len()..];
        match after.strip_prefix("//") {
            Some(authority_and_path) => {
                let (authority, path) = match authority_and_path.find('/') {
                    Some(ix) => authority_and_path.split_at(ix),
                    None => (authority_and_path, ""),
                };
                // An empty or `localhost` authority names this host: the
                // authority is no folder. Another host's path is a UNC
                // place on Windows and no local place elsewhere.
                if authority.is_empty()
                    || authority.eq_ignore_ascii_case("localhost")
                    || authority == "127.0.0.1"
                {
                    Cow::Borrowed(path)
                } else if cfg!(windows) {
                    Cow::Owned(format!("//{authority}{path}"))
                } else {
                    return None;
                }
            }
            None => Cow::Borrowed(after),
        }
    } else if has_scheme(url) {
        return None;
    } else {
        Cow::Borrowed(url)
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
    // `~/…` is the reader's home, as a path span resolves it; `~user/…`
    // names someone else's home and resolves nowhere here.
    if let Some(home_rest) = path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\")) {
        return dirs::home_dir().map(|home| home.join(home_rest));
    }
    if path.starts_with('~') {
        return None;
    }
    // An absolute path replaces `cwd`.
    (!path.is_empty()).then(|| cwd.join(path))
}

/// A UNC/network place (`\\server\share\…`, and its `\\?\UNC\…`
/// device spelling), by spelling alone: asking the disk about one
/// can wait out a network timeout, so the click handler keeps such
/// probes off its own thread. A local device path (`\\?\C:\…`) is
/// the local disk and stays synchronous, as off Windows every path
/// here is local. No filesystem touch: the answer is lexical.
pub(super) fn is_network_path(path: &Path) -> bool {
    #[cfg(windows)]
    {
        let text = path.to_string_lossy();
        if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
            return !rest.is_empty();
        }
        if text.starts_with(r"\\?\") {
            return false;
        }
        text.starts_with(r"\\") || text.starts_with("//")
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        false
    }
}

/// Ask the disk about a clicked local link, as the probe of a path span
/// does: opening a symlink opens its target, so both names have to pass
/// [`safe_to_open`], and a file with an execute bit never goes to the
/// system. The routing is `open_path`'s: what might run stays in the
/// viewer (a file) or is only revealed (a folder).
fn probe_link(path: PathBuf) -> Option<Found> {
    let meta = std::fs::metadata(&path).ok()?;
    let dir = meta.is_dir();
    // A FIFO or other special file is neither read in the viewer (which
    // would block on it) nor handed to the system opener.
    if !dir && !meta.is_file() {
        return None;
    }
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

/// `url` carries the `file` scheme, in any case or wrapping: the one
/// scheme a click must never hand to the URL opener as a local place.
fn is_file_scheme(url: &str) -> bool {
    unwrapped(url)
        .split_once(':')
        .is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("file"))
}

/// `url` without surrounding whitespace or matching quotes/angle brackets
/// a link destination may still wear (`"…"`, `'…'`, `<…>`).
fn unwrapped(url: &str) -> &str {
    let mut url = url.trim();
    loop {
        let wrapped = url.len() >= 2
            && ((url.starts_with('"') && url.ends_with('"'))
                || (url.starts_with('\'') && url.ends_with('\''))
                || (url.starts_with('<') && url.ends_with('>')));
        if !wrapped {
            return url;
        }
        url = url[1..url.len() - 1].trim();
    }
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

#[cfg(test)]
mod tests {
    // Explicit imports: `super::*` would pull gpui_kit's glob `test` macro
    // in front of the builtin `#[test]`.
    use super::{is_file_scheme, is_network_path, local_link_path};
    use std::path::{Path, PathBuf};

    #[test]
    fn file_spellings_resolve_as_local_paths() {
        let cwd = Path::new("/work");
        let at = |url: &str| local_link_path(url, cwd);
        for url in [
            "file:///tmp/a.md",
            "FILE:///tmp/a.md",
            "File:///tmp/a.md",
            "file:/tmp/a.md",
            "file://localhost/tmp/a.md",
            "file://LOCALHOST/tmp/a.md",
            "file://127.0.0.1/tmp/a.md",
            "file:///tmp/a.md#frag?x=1",
        ] {
            assert_eq!(at(url), Some(PathBuf::from("/tmp/a.md")), "{url}");
        }
        assert_eq!(at("file:docs/a.md"), Some(PathBuf::from("/work/docs/a.md")));
        assert_eq!(
            at("file:///tmp/a%20b.md"),
            Some(PathBuf::from("/tmp/a b.md"))
        );
        // Quoted and angle-bracketed destinations keep their spaces.
        assert_eq!(
            at("\"file:///tmp/a b.md\""),
            Some(PathBuf::from("/tmp/a b.md"))
        );
        assert_eq!(
            at("<file:///tmp/a b.md>"),
            Some(PathBuf::from("/tmp/a b.md"))
        );
        assert_eq!(
            at("./docs/a b.md"),
            Some(PathBuf::from("/work/docs/a b.md"))
        );
        assert_eq!(at("docs/a:b.md"), Some(PathBuf::from("/work/docs/a:b.md")));
        assert_eq!(
            at("//server/share/a.md"),
            Some(PathBuf::from("//server/share/a.md"))
        );
    }

    #[test]
    fn drive_and_unc_spellings_resolve() {
        let cwd = Path::new("/work");
        #[cfg(windows)]
        {
            assert_eq!(
                local_link_path("file://server/share/a.md", cwd),
                Some(PathBuf::from(r"\\server\share\a.md"))
            );
            assert_eq!(
                local_link_path("file:///C:/docs/a.md", cwd),
                Some(PathBuf::from("C:/docs/a.md"))
            );
            assert_eq!(
                local_link_path("C:/docs/a.md", cwd),
                Some(PathBuf::from("C:/docs/a.md"))
            );
        }
        #[cfg(not(windows))]
        {
            assert_eq!(local_link_path("file://server/share/a.md", cwd), None);
            assert_eq!(
                local_link_path("file:///C:/docs/a.md", cwd),
                Some(PathBuf::from("/C:/docs/a.md"))
            );
        }
    }

    /// Only a UNC/network spelling is a network path: probing one
    /// synchronously on the click thread can wait out an SMB timeout
    /// on an unreachable share, so the click handler routes those
    /// off-thread by this lexical check alone, before any syscall.
    #[test]
    fn only_network_spellings_are_network_paths() {
        let at = |p: &str| is_network_path(Path::new(p));
        #[cfg(windows)]
        {
            assert!(at(r"\\server\share\a.md"));
            assert!(at("//server/share/a.md"));
            assert!(at(r"\\?\UNC\server\share\a.md"));
            assert!(!at(r"C:\docs\a.md"));
            assert!(!at(r"\\?\C:\docs\a.md"));
            assert!(!at(r"\docs\a.md"));
            assert!(!at("docs/a.md"));
        }
        #[cfg(not(windows))]
        {
            // `//server/…` is a local path off Windows, never a share.
            assert!(!at("//server/share/a.md"));
            assert!(!at(r"\\server\share\a.md"));
        }
    }

    #[test]
    fn home_alias_resolves_and_other_users_do_not() {
        let cwd = Path::new("/work");
        match dirs::home_dir() {
            Some(home) => assert_eq!(
                local_link_path("~/notes.md", cwd),
                Some(home.join("notes.md"))
            ),
            None => assert_eq!(local_link_path("~/notes.md", cwd), None),
        }
        assert_eq!(local_link_path("~other/notes.md", cwd), None);
    }

    #[test]
    fn non_file_schemes_and_anchors_are_not_local_paths() {
        let cwd = Path::new("/work");
        for url in [
            "mailto:me@example.com",
            "https://example.com/a.md",
            "tel:+123",
            "#top",
            "",
            "file://",
            "file://localhost",
        ] {
            assert_eq!(local_link_path(url, cwd), None, "{url}");
        }
    }

    #[test]
    fn only_the_file_scheme_is_a_file_scheme() {
        for url in [
            "file:///tmp/a.md",
            "FILE:///tmp/a.md",
            "file:/tmp/a.md",
            "\"file:///tmp/a.md\"",
            " file:///tmp/a.md ",
        ] {
            assert!(is_file_scheme(url), "{url}");
        }
        for url in [
            "filex:///tmp/a.md",
            "mailto:a@b",
            "./docs/a:b.md",
            "C:/a.md",
        ] {
            assert!(!is_file_scheme(url), "{url}");
        }
    }
}
