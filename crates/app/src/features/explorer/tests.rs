//! The explorer in a headless window over a temporary folder: what it lists,
//! when, and which rows it draws.

use std::cell::RefCell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;

// Not a glob: GPUI exports a `test` attribute that would shadow `#[test]`.
use gpui_kit::{Bounds, Entity, Pixels, TestAppContext, VisualTestContext, point, px, rems, size};

use gentle_core::backend::Backend;

use super::{ExplorerEvent, ExplorerView};

/// A temporary folder, removed when dropped.
struct Temp(PathBuf);

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn temp(name: &str) -> Temp {
    let dir = std::env::temp_dir().join(format!("gs-explorer-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    Temp(dir)
}

/// A file, a folder, a repository and (on Unix) links to both folders.
fn project(root: &Path) {
    std::fs::write(root.join("notes.txt"), "").unwrap();
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("src/main.rs"), "").unwrap();
    std::fs::create_dir_all(root.join("repo/.git")).unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(root.join("src"), root.join("linked")).unwrap();
        std::os::unix::fs::symlink(root.join("repo"), root.join("linked-repo")).unwrap();
    }
}

fn init(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
}

fn open(cx: &mut TestAppContext, dir: PathBuf) -> (Entity<ExplorerView>, &mut VisualTestContext) {
    open_with(cx, dir, Vec::new())
}

fn open_with(
    cx: &mut TestAppContext,
    dir: PathBuf,
    recent: Vec<PathBuf>,
) -> (Entity<ExplorerView>, &mut VisualTestContext) {
    open_on(cx, dir, recent, Backend::Local)
}

fn open_on(
    cx: &mut TestAppContext,
    dir: PathBuf,
    recent: Vec<PathBuf>,
    backend: Backend,
) -> (Entity<ExplorerView>, &mut VisualTestContext) {
    init(cx);
    let (view, cx) =
        cx.add_window_view(|window, cx| ExplorerView::new(dir, recent, backend, window, cx));
    cx.run_until_parked();
    (view, cx)
}

fn load(view: &Entity<ExplorerView>, dir: PathBuf, cx: &mut VisualTestContext) {
    view.update_in(cx, |this, window, cx| this.load(dir, None, window, cx));
}

/// The rows as shown: folders with a trailing slash.
fn shown(view: &Entity<ExplorerView>, cx: &VisualTestContext) -> Vec<String> {
    view.read_with(cx, |this, _| {
        this.shown
            .iter()
            .map(|e| format!("{}{}", e.name, if e.is_dir { "/" } else { "" }))
            .collect()
    })
}

fn dir(view: &Entity<ExplorerView>, cx: &VisualTestContext) -> PathBuf {
    view.read_with(cx, |this, _| this.dir.clone())
}

fn row(i: usize) -> &'static str {
    Box::leak(format!("explorer-row-{i}").into_boxed_str())
}

/// Redraw at `rem` px per rem (16 is 100 %, 24 is 150 %) in a window
/// `width` px wide.
fn zoom(view: &Entity<ExplorerView>, rem: f32, width: f32, cx: &mut VisualTestContext) {
    cx.simulate_resize(size(px(width), px(900.)));
    cx.update(|window, _| window.set_rem_size(px(rem)));
    view.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
}

fn bounds(selector: &'static str, cx: &mut VisualTestContext) -> Bounds<Pixels> {
    cx.debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is not drawn"))
}

fn inside(inner: Bounds<Pixels>, outer: Bounds<Pixels>) -> bool {
    inner.left() >= outer.left()
        && inner.right() <= outer.right()
        && inner.top() >= outer.top()
        && inner.bottom() <= outer.bottom()
}

#[gpui_kit::test]
fn lists_folders_first_marking_repositories_and_following_links(cx: &mut TestAppContext) {
    let root = temp("list");
    project(&root.0);
    let (view, cx) = open(cx, root.0.clone());

    assert_eq!(dir(&view, cx), root.0);
    let repos = view.read_with(cx, |this, _| this.repos.clone());
    if cfg!(unix) {
        assert_eq!(
            shown(&view, cx),
            ["linked/", "linked-repo/", "repo/", "src/", "notes.txt"]
        );
        assert_eq!(repos, HashSet::from(["repo".into(), "linked-repo".into()]));
    } else {
        assert_eq!(shown(&view, cx), ["repo/", "src/", "notes.txt"]);
        assert_eq!(repos, HashSet::from(["repo".into()]));
    }
}

#[gpui_kit::test]
fn the_folder_is_read_off_the_ui_thread_keeping_the_previous_one_shown(cx: &mut TestAppContext) {
    let root = temp("off-thread");
    project(&root.0);
    let (view, cx) = open(cx, root.0.clone());
    let before = shown(&view, cx);

    load(&view, root.0.join("src"), cx);
    // Navigating returns before the folder is read: the previous listing
    // stays until the new one arrives.
    assert_eq!(dir(&view, cx), root.0);
    assert_eq!(shown(&view, cx), before);

    cx.run_until_parked();
    assert_eq!(dir(&view, cx), root.0.join("src"));
    assert_eq!(shown(&view, cx), ["main.rs"]);
}

#[gpui_kit::test]
fn nothing_opens_before_the_first_folder_is_read(cx: &mut TestAppContext) {
    let root = temp("first");
    init(cx);
    let window = cx.add_window(|window, cx| {
        ExplorerView::new(root.0.clone(), Vec::new(), Backend::Local, window, cx)
    });
    let view = window.root(cx).unwrap();
    let opened = Rc::new(RefCell::new(Vec::new()));
    let seen = opened.clone();
    let _subscription = cx.update(|cx| {
        cx.subscribe(&view, move |_, event: &ExplorerEvent, _| {
            if let ExplorerEvent::OpenAgent(folder) | ExplorerEvent::OpenTerminal(folder) = event {
                seen.borrow_mut().push(folder.clone());
            }
        })
    });

    window
        .update(cx, |this, window, cx| {
            this.open_agent(window, cx);
            this.open_terminal(cx);
        })
        .unwrap();
    assert!(opened.borrow().is_empty());

    cx.run_until_parked();
    window
        .update(cx, |this, window, cx| this.open_agent(window, cx))
        .unwrap();
    assert_eq!(*opened.borrow(), std::slice::from_ref(&root.0));
}

#[gpui_kit::test]
fn the_latest_navigation_wins(cx: &mut TestAppContext) {
    let root = temp("latest");
    project(&root.0);
    let (view, cx) = open(cx, root.0.clone());

    load(&view, root.0.join("src"), cx);
    load(&view, root.0.join("repo"), cx);
    cx.run_until_parked();
    assert_eq!(dir(&view, cx), root.0.join("repo"));
    assert!(shown(&view, cx).is_empty());

    load(&view, root.0.join("repo"), cx);
    load(&view, root.0.join("src"), cx);
    cx.run_until_parked();
    assert_eq!(dir(&view, cx), root.0.join("src"));
    assert_eq!(shown(&view, cx), ["main.rs"]);
}

#[gpui_kit::test]
fn going_up_selects_the_folder_left_and_clears_the_filter(cx: &mut TestAppContext) {
    let root = temp("up");
    project(&root.0);
    let (view, cx) = open(cx, root.0.join("src"));
    view.update_in(cx, |this, window, cx| {
        this.filter
            .update(cx, |state, cx| state.set_value("ma", window, cx))
    });
    cx.run_until_parked();

    view.update_in(cx, |this, window, cx| this.go_up(window, cx));
    cx.run_until_parked();
    assert_eq!(dir(&view, cx), root.0);
    view.read_with(cx, |this, cx| {
        assert_eq!(this.filter.read(cx).value(), "");
        assert_eq!(this.selected_entry().map(|e| e.name.as_str()), Some("src"));
    });
}

#[gpui_kit::test]
fn an_unreadable_folder_says_why(cx: &mut TestAppContext) {
    let root = temp("missing");
    let missing = root.0.join("gone");
    let why = std::fs::read_dir(&missing).unwrap_err().to_string();
    let (view, cx) = open(cx, missing.clone());

    assert_eq!(dir(&view, cx), missing);
    assert!(shown(&view, cx).is_empty());
    assert_eq!(view.read_with(cx, |this, _| this.error.clone()), Some(why));
}

/// A pasted absolute path is not a filter: the list says where ↵ goes,
/// nothing opens until then, and ↵ shows that folder (a file in its folder,
/// selected).
#[gpui_kit::test]
fn a_pasted_path_goes_there_on_enter(cx: &mut TestAppContext) {
    let root = temp("paste");
    project(&root.0);
    let (view, cx) = open(cx, root.0.join("src"));

    cx.simulate_input(&root.0.join("repo").display().to_string());
    cx.run_until_parked();
    view.read_with(cx, |this, _| {
        assert_eq!(this.typed.as_deref(), Some(root.0.join("repo").as_path()));
        // It completes from its folder: the folder it names comes first.
        assert_eq!(this.selected_entry().map(|e| e.name.as_str()), Some("repo"));
        assert_eq!(this.target(), Some(root.0.join("repo")));
    });
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(dir(&view, cx), root.0.join("repo"));
    view.read_with(cx, |this, cx| {
        assert_eq!(this.filter.read(cx).value(), "");
        assert_eq!(this.typed, None);
    });

    cx.simulate_input(&root.0.join("notes.txt").display().to_string());
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(dir(&view, cx), root.0);
    view.read_with(cx, |this, _| {
        assert_eq!(
            this.selected_entry().map(|e| e.name.as_str()),
            Some("notes.txt")
        );
    });
}

#[gpui_kit::test]
fn a_long_folder_draws_the_rows_in_view_and_follows_the_selection(cx: &mut TestAppContext) {
    let root = temp("long");
    for i in 0..300 {
        std::fs::write(root.0.join(format!("file-{i:03}")), "").unwrap();
    }
    let (view, cx) = open(cx, root.0.clone());

    // Rows keep their place and size (as drawn before the list was virtual).
    assert_eq!(
        cx.debug_bounds(row(0)),
        Some(gpui_kit::Bounds::new(
            point(px(629.), px(361.)),
            size(px(662.), px(32.))
        ))
    );
    assert!(cx.debug_bounds(row(299)).is_none());

    // ↑ from the first row wraps to the last, scrolled into view.
    cx.simulate_keystrokes("up");
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |this, _| this.selected), 299);
    assert!(cx.debug_bounds(row(299)).is_some());
    assert!(cx.debug_bounds(row(0)).is_none());
}

/// What ⌘↵ would open now.
fn opens(view: &Entity<ExplorerView>, cx: &mut VisualTestContext) -> Vec<PathBuf> {
    let opened = Rc::new(RefCell::new(Vec::new()));
    let seen = opened.clone();
    let _subscription = cx.update(|_, cx| {
        cx.subscribe(view, move |_, event: &ExplorerEvent, _| {
            if let ExplorerEvent::OpenAgent(folder) = event {
                seen.borrow_mut().push(folder.clone());
            }
        })
    });
    view.update_in(cx, |this, window, cx| this.open_agent(window, cx));
    opened.take()
}

fn drawn(selector: &'static str, cx: &mut VisualTestContext) -> bool {
    cx.run_until_parked();
    cx.debug_bounds(selector).is_some()
}

/// The recent folders top the folder the explorer opened on while nothing is
/// typed, under a Recent header, the first one selected: ⌘↵ opens it and ↵
/// browses into it. Typing or browsing elsewhere lists only the folder's
/// entries; coming back brings them again, keeping the folder left selected.
#[gpui_kit::test]
fn recent_folders_top_the_folder_it_opened_on(cx: &mut TestAppContext) {
    let root = temp("recent");
    project(&root.0);
    let elsewhere = temp("recent-elsewhere");
    std::fs::create_dir_all(elsewhere.0.join("inner")).unwrap();
    let other = root.0.join("repo");
    // The folder shown is no recent row of its own (Open here opens it),
    // however it was reached.
    let itself = dunce::canonicalize(&root.0).unwrap();
    let recent = vec![elsewhere.0.clone(), itself, other.clone()];
    let (view, cx) = open_with(cx, root.0.clone(), recent);

    assert!(drawn("explorer-recent-header", cx));
    assert!(drawn("explorer-recent-0", cx));
    assert!(drawn("explorer-recent-1", cx));
    assert!(!drawn("explorer-recent-2", cx));
    assert!(drawn("explorer-row-0", cx), "the folder's entries follow");
    // The recent rows draw above the entries.
    assert!(bounds("explorer-recent-1", cx).bottom() <= bounds("explorer-row-0", cx).top());
    assert_eq!(opens(&view, cx), std::slice::from_ref(&elsewhere.0));

    // ↓ moves to the second recent folder, then into the entries.
    cx.simulate_keystrokes("down");
    assert_eq!(opens(&view, cx), std::slice::from_ref(&other));
    cx.simulate_keystrokes("down");
    let first_entry = shown(&view, cx)[0].trim_end_matches('/').to_string();
    assert_eq!(opens(&view, cx), [root.0.join(&first_entry)]);

    // Typing filters the entries only.
    cx.simulate_input("src");
    assert!(!drawn("explorer-recent-0", cx));
    assert!(!drawn("explorer-recent-header", cx));
    assert_eq!(shown(&view, cx), ["src/"]);
    assert_eq!(opens(&view, cx), [root.0.join("src")]);
    // Esc clears the filter and they come back.
    cx.simulate_keystrokes("escape");
    assert!(drawn("explorer-recent-0", cx));

    // ↵ on a recent folder browses into it, without the recent rows.
    view.update_in(cx, |this, window, cx| {
        this.selected = 0;
        this.enter(0, window, cx)
    });
    cx.run_until_parked();
    assert_eq!(dir(&view, cx), elsewhere.0);
    assert_eq!(shown(&view, cx), ["inner/"]);
    assert!(!drawn("explorer-recent-0", cx));
    assert_eq!(opens(&view, cx), [elsewhere.0.join("inner")]);

    // Back on the folder it opened on, from `src`: they show again and
    // `src` stays selected.
    load(&view, root.0.join("src"), cx);
    cx.run_until_parked();
    view.update_in(cx, |this, window, cx| this.go_up(window, cx));
    cx.run_until_parked();
    assert!(drawn("explorer-recent-0", cx));
    assert_eq!(opens(&view, cx), [root.0.join("src")]);
}

/// With no recent folder the list is the folder's entries alone.
#[gpui_kit::test]
fn without_recent_folders_no_header_shows(cx: &mut TestAppContext) {
    let root = temp("no-recent");
    project(&root.0);
    let (_view, cx) = open(cx, root.0.clone());
    assert!(!drawn("explorer-recent-header", cx));
    assert!(drawn("explorer-row-0", cx));
}

/// How wide `text` draws in the crumbs' type at the window's zoom.
fn crumb_text_width(text: &str, cx: &mut VisualTestContext) -> Pixels {
    let text = text.to_string();
    cx.update(|window, _| {
        let size = rems(13. / 16.).to_pixels(window.rem_size());
        let run = window.text_style().to_run(text.len());
        window
            .text_system()
            .shape_line(text.into(), size, &[run], None)
            .width
    })
}

/// `explorer-crumb-{i}` for every depth a test path reaches, kept for the
/// whole run because `debug_bounds` looks selectors up by `&'static str`.
static CRUMB_SELECTORS: std::sync::LazyLock<Vec<String>> =
    std::sync::LazyLock::new(|| (0..64).map(|i| format!("explorer-crumb-{i}")).collect());

#[gpui_kit::test]
fn a_deep_path_shows_the_whole_current_folder_dropping_the_first_crumbs(cx: &mut TestAppContext) {
    let root = temp("deep");
    let mut deep = root.0.clone();
    for i in 0..8 {
        deep.push(format!("a-rather-long-folder-name-{i}"));
    }
    deep.push("the-current-folder");
    std::fs::create_dir_all(&deep).unwrap();
    // One crumb less than components on Windows: the drive prefix and the
    // root merge into a single `C:\` crumb.
    let last = gentle_core::explorer::local_crumbs(&deep).len() - 1;
    let current: &'static str = Box::leak(format!("explorer-crumb-{last}").into_boxed_str());
    let (view, cx) = open(cx, deep);

    for (rem, width) in [(12.8, 1920.), (16., 1920.), (24., 1920.), (24., 800.)] {
        zoom(&view, rem, width, cx);
        let crumbs = bounds("explorer-crumbs", cx);
        let shown = bounds(current, cx);
        let at = format!("{rem} px rem, {width} px window");
        assert!(inside(shown, crumbs), "current folder clipped at {at}");
        assert!(
            shown.right() <= bounds("explorer-open-agent", cx).left(),
            "current folder under the button at {at}"
        );
        assert!(
            shown.size.width >= crumb_text_width("the-current-folder", cx),
            "current folder truncated at {at}"
        );
        // The earliest crumbs are the ones that give way.
        assert!(
            !inside(bounds("explorer-crumb-0", cx), crumbs),
            "first crumb still shown at {at}"
        );
        // ...without leaving room empty: the first crumb still showing sits
        // at the left edge (after This PC on Windows), cut or after its
        // chevron, not further in.
        let left = cx
            .debug_bounds("explorer-this-pc")
            .map_or(crumbs.left(), |this_pc| this_pc.right());
        let first_shown = CRUMB_SELECTORS[..last]
            .iter()
            .map(|selector| bounds(selector, cx))
            .find(|b| b.right() > left)
            .expect("a crumb before the current one shows");
        assert!(
            first_shown.left() <= left + px(1.5 * rem),
            "empty room before the crumbs at {at}"
        );
    }
}

#[gpui_kit::test]
fn the_footer_keeps_close_in_the_panel_at_any_zoom(cx: &mut TestAppContext) {
    let root = temp("footer");
    let (view, cx) = open(cx, root.0.clone());

    for (rem, width) in [
        (24., 1920.),
        (24., 800.),
        (16., 560.),
        (16., 1920.),
        (12.8, 1920.),
    ] {
        zoom(&view, rem, width, cx);
        let at = format!("{rem} px rem, {width} px window");
        let panel = bounds("explorer", cx);
        let close = bounds("explorer-close", cx);
        assert!(
            inside(close, panel) && close.right() <= px(width),
            "esc close clipped at {at}"
        );
        // Every other hint shows whole or not at all (dropped off the row).
        let hints = bounds("explorer-hints", cx);
        for key in ["explorer-agent", "explorer-terminal"] {
            let key_bounds = bounds(key, cx);
            assert!(
                inside(key_bounds, hints) || key_bounds.top() >= hints.bottom(),
                "{key} cut at {at}"
            );
        }
    }
}

/// With agents in a WSL distro the header gains the button that crosses
/// trees (the distro's from here, Windows' once in the distro, as on
/// Windows it starts there); the path yields to it, never Open here.
#[gpui_kit::test]
fn the_tree_switch_keeps_open_here_in_the_panel_at_any_zoom(cx: &mut TestAppContext) {
    let root = temp("distro");
    let (view, cx) = open_on(
        cx,
        root.0.clone(),
        Vec::new(),
        Backend::Wsl {
            distro: "Ubuntu-24.04".into(),
        },
    );

    for (rem, width) in [(24., 1920.), (24., 800.), (16., 560.), (12.8, 1920.)] {
        zoom(&view, rem, width, cx);
        let at = format!("{rem} px rem, {width} px window");
        let panel = bounds("explorer", cx);
        let switch = bounds("explorer-switch", cx);
        let open = bounds("explorer-open-agent", cx);
        assert!(inside(switch, panel), "tree switch clipped at {at}");
        assert!(
            inside(open, panel) && switch.right() <= open.left(),
            "Open here clipped at {at}"
        );
        assert!(bounds("explorer-crumbs", cx).right() <= switch.left());
    }
}

/// Picking, a folder that couldn't be listed is never chosen: neither its
/// main action (Pick) nor ⌘↵ chooses it, and the reason stays shown. A
/// folder listed empty is chosen as any other.
#[gpui_kit::test]
fn picking_never_chooses_a_folder_that_couldnt_be_listed(cx: &mut TestAppContext) {
    let root = temp("pick-missing");
    let missing = root.0.join("gone");
    let empty = root.0.join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    init(cx);
    let (view, cx) = cx.add_window_view(|window, cx| {
        ExplorerView::new(missing.clone(), Vec::new(), Backend::Local, window, cx).picking()
    });
    cx.run_until_parked();
    let picked = Rc::new(RefCell::new(Vec::new()));
    let seen = picked.clone();
    let _subscription = cx.update(|_, cx| {
        cx.subscribe(&view, move |_, event: &ExplorerEvent, _| {
            if let ExplorerEvent::Pick(folder) = event {
                seen.borrow_mut().push(folder.clone());
            }
        })
    });
    let choose = |cx: &mut VisualTestContext| {
        let pick = bounds("explorer-pick", cx).center();
        cx.simulate_click(pick, gpui_kit::Modifiers::none());
        cx.run_until_parked();
        view.update_in(cx, |this, window, cx| this.open_agent(window, cx));
        cx.run_until_parked();
    };

    assert!(view.read_with(cx, |this, _| this.error.is_some()));
    choose(cx);
    assert!(
        picked.borrow().is_empty(),
        "a folder that failed was picked"
    );
    assert!(view.read_with(cx, |this, _| this.error.is_some()));

    load(&view, empty.clone(), cx);
    cx.run_until_parked();
    choose(cx);
    assert_eq!(*picked.borrow(), [empty.clone(), empty]);
}

/// Picking, a folder chosen from its parent's listing is chosen once it
/// lists itself: one that no longer does is shown with its reason and not
/// chosen; one listed empty is chosen.
#[gpui_kit::test]
fn picking_a_folder_from_its_parents_listing_needs_its_own(cx: &mut TestAppContext) {
    let root = temp("pick-child");
    let gone = root.0.join("gone");
    let empty = root.0.join("empty");
    std::fs::create_dir_all(&gone).unwrap();
    std::fs::create_dir_all(&empty).unwrap();
    init(cx);
    let (view, cx) = cx.add_window_view(|window, cx| {
        ExplorerView::new(root.0.clone(), Vec::new(), Backend::Local, window, cx).picking()
    });
    cx.run_until_parked();
    let picked = Rc::new(RefCell::new(Vec::new()));
    let seen = picked.clone();
    let _subscription = cx.update(|_, cx| {
        cx.subscribe(&view, move |_, event: &ExplorerEvent, _| {
            if let ExplorerEvent::Pick(folder) = event {
                seen.borrow_mut().push(folder.clone());
            }
        })
    });
    // Listed as a folder, then gone before it is chosen.
    std::fs::remove_dir(&gone).unwrap();
    let choose = |name: &str, cx: &mut VisualTestContext| {
        view.update(cx, |this, _| {
            let at = this.shown.iter().position(|e| e.name == name).unwrap();
            this.selected = this.recent_shown + at;
        });
        view.update_in(cx, |this, window, cx| this.open_agent(window, cx));
        cx.run_until_parked();
    };

    choose("gone", cx);
    assert!(
        picked.borrow().is_empty(),
        "a folder that failed was picked"
    );
    assert_eq!(dir(&view, cx), gone);
    assert!(view.read_with(cx, |this, _| this.error.is_some()));

    load(&view, root.0.clone(), cx);
    cx.run_until_parked();
    choose("empty", cx);
    assert_eq!(*picked.borrow(), [empty]);
}

/// On another machine a name is joined with `/` whatever this computer
/// uses, a backslash staying part of it; up from a Windows server's folder
/// at its drive's root goes to that root, not to the bare drive.
#[gpui_kit::test]
fn a_remote_folder_keeps_its_own_path_format(cx: &mut TestAppContext) {
    init(cx);
    let (view, cx) = cx.add_window_view(|window, cx| {
        ExplorerView::remote("box".into(), "box".into(), None, window, cx).picking()
    });
    cx.run_until_parked();
    let listed = |dir: &str, names: &[&str], cx: &mut VisualTestContext| {
        let entries = names
            .iter()
            .map(|name| gentle_core::explorer::Entry {
                name: name.to_string(),
                is_dir: true,
            })
            .collect();
        view.update_in(cx, |this, window, cx| {
            this.show(
                PathBuf::from(dir),
                Ok((entries, HashSet::new())),
                None,
                window,
                cx,
            )
        });
    };

    listed("/srv", &[r"a\b"], cx);
    let target = view.read_with(cx, |this, _| this.target()).unwrap();
    assert_eq!(super::remote_path(&target), r"/srv/a\b");

    listed("C:/Users", &["me"], cx);
    view.update_in(cx, |this, window, cx| this.go_up(window, cx));
    cx.run_until_parked();
    assert_eq!(super::remote_path(&dir(&view, cx)), "C:/");

    // A Windows server's folder reported with backslashes goes up too.
    listed(r"C:\Users\me", &[], cx);
    view.update_in(cx, |this, window, cx| this.go_up(window, cx));
    cx.run_until_parked();
    assert_eq!(super::remote_path(&dir(&view, cx)), "C:/Users");
}

/// Picking, a folder chosen from its parent's listing is the one its own
/// listing names, as Pick on the folder shown is: another machine lists a
/// link as the folder it leads to, where its sessions say they run.
#[gpui_kit::test]
fn picking_a_link_on_another_machine_chooses_the_folder_it_lists(cx: &mut TestAppContext) {
    init(cx);
    let (view, cx) = cx.add_window_view(|window, cx| {
        ExplorerView::remote("box".into(), "box".into(), None, window, cx).picking()
    });
    cx.run_until_parked();
    let picked = Rc::new(RefCell::new(Vec::new()));
    let seen = picked.clone();
    let _subscription = cx.update(|_, cx| {
        cx.subscribe(&view, move |_, event: &ExplorerEvent, _| {
            if let ExplorerEvent::Pick(folder) = event {
                seen.borrow_mut().push(folder.clone());
            }
        })
    });
    view.update_in(cx, |this, window, cx| {
        let link = gentle_core::explorer::Entry {
            name: "current".into(),
            is_dir: true,
        };
        let listed = |dir: &str, entries| (PathBuf::from(dir), Ok((entries, HashSet::new())));
        let (dir, read) = listed("/srv", vec![link]);
        this.show(dir, read, None, window, cx);
        this.open_agent(window, cx);
        // The machine's answer to listing `/srv/current`.
        let (dir, read) = listed("/srv/releases/7", Vec::new());
        this.show(dir, read, None, window, cx);
    });
    cx.run_until_parked();
    assert_eq!(*picked.borrow(), [PathBuf::from("/srv/releases/7")]);
}

/// A folder of another machine named `\` isn't the one holding it, though
/// a Windows computer compares both paths as equal: it is listed first too.
#[gpui_kit::test]
fn picking_a_remote_folder_named_as_a_separator_lists_it_first(cx: &mut TestAppContext) {
    init(cx);
    let (view, cx) = cx.add_window_view(|window, cx| {
        ExplorerView::remote("box".into(), "box".into(), None, window, cx).picking()
    });
    cx.run_until_parked();
    view.update_in(cx, |this, window, cx| {
        let entries = vec![gentle_core::explorer::Entry {
            name: r"\".into(),
            is_dir: true,
        }];
        let read = Ok((entries, HashSet::new()));
        this.show(PathBuf::from("/srv"), read, None, window, cx);
        this.open_agent(window, cx);
        assert!(this.pick_listed, "picked without its own listing");
    });
}

/// Picking, a folder waiting on its own listing to be chosen isn't once the
/// picker closes (Esc), nor once another folder is chosen first (Pick).
#[gpui_kit::test]
fn a_pick_waiting_on_its_listing_ends_with_close_or_another_pick(cx: &mut TestAppContext) {
    let root = temp("pick-pending");
    std::fs::create_dir_all(root.0.join("child")).unwrap();
    init(cx);
    let (view, cx) = cx.add_window_view(|window, cx| {
        ExplorerView::new(root.0.clone(), Vec::new(), Backend::Local, window, cx).picking()
    });
    cx.run_until_parked();
    let picked = Rc::new(RefCell::new(Vec::new()));
    let seen = picked.clone();
    let _subscription = cx.update(|_, cx| {
        cx.subscribe(&view, move |_, event: &ExplorerEvent, _| {
            if let ExplorerEvent::Pick(folder) = event {
                seen.borrow_mut().push(folder.clone());
            }
        })
    });
    // The child chosen: its listing is asked for, not answered yet.
    let choose_child = |cx: &mut VisualTestContext| {
        view.update(cx, |this, _| {
            let at = this.shown.iter().position(|e| e.name == "child").unwrap();
            this.selected = this.recent_shown + at;
        });
        view.update_in(cx, |this, window, cx| this.open_agent(window, cx));
    };

    choose_child(cx);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(picked.borrow().is_empty(), "picked after the picker closed");

    load(&view, root.0.clone(), cx);
    cx.run_until_parked();
    // Pick clicked on the folder shown while the child's listing is out
    // (between press and release, as no listing runs then).
    let pick = bounds("explorer-pick", cx).center();
    let none = gpui_kit::Modifiers::none();
    cx.simulate_mouse_down(pick, gpui_kit::MouseButton::Left, none);
    choose_child(cx);
    cx.simulate_mouse_up(pick, gpui_kit::MouseButton::Left, none);
    cx.run_until_parked();
    assert_eq!(*picked.borrow(), std::slice::from_ref(&root.0));
}

/// Each bit of `GetLogicalDrives`' mask, from A, is a drive's root; bits
/// past Z name none.
#[test]
fn a_drive_mask_reads_as_drive_roots() {
    assert_eq!(
        super::drives::roots(0b1101),
        [
            PathBuf::from(r"A:\"),
            PathBuf::from(r"C:\"),
            PathBuf::from(r"D:\")
        ]
    );
    assert_eq!(
        super::drives::roots(1 << 25 | 1 << 26 | 1 << 31),
        [PathBuf::from(r"Z:\")]
    );
    assert!(super::drives::roots(0).is_empty());
}

/// This computer's drives, as Windows lists them, here folders of a test.
fn with_drives(view: &Entity<ExplorerView>, drives: Vec<PathBuf>, cx: &mut VisualTestContext) {
    view.update(cx, |this, cx| {
        this.drives = Some(Box::new(move || drives.clone()));
        cx.notify();
    });
    cx.run_until_parked();
}

fn this_pc(view: &Entity<ExplorerView>, cx: &VisualTestContext) -> bool {
    view.read_with(cx, |this, _| this.this_pc)
}

/// A drive's root, as Windows spells it: up from it lists This PC (on
/// macOS and Linux it names no folder, which the explorer then says).
const DRIVE: &str = r"C:\";

fn selected_name(view: &Entity<ExplorerView>, cx: &VisualTestContext) -> Option<String> {
    view.read_with(cx, |this, _| this.selected_entry().map(|e| e.name.clone()))
}

/// Only `X:\` (or `X:/`), any case, is a drive's root: never a share's
/// root, the Unix root or a folder in a drive.
#[test]
fn only_a_letter_colon_and_separator_is_a_drive_root() {
    use super::drives::root_letter;
    assert_eq!(root_letter(r"C:\"), Some('C'));
    assert_eq!(root_letter(r"d:\"), Some('D'));
    assert_eq!(root_letter("e:/"), Some('E'));
    // The verbatim spelling of a drive's root (Rust's `VerbatimDisk`).
    assert_eq!(root_letter(r"\\?\D:\"), Some('D'));
    assert_eq!(root_letter("//?/e:/"), Some('E'));
    for not_root in [
        r"\\server\share\",
        r"\\?\UNC\server\share\",
        r"\\?\D:\Users",
        "/",
        r"C:\Users",
        "C:",
        "",
        r"1:\",
    ] {
        assert_eq!(root_letter(not_root), None, "{not_root}");
    }
}

/// Up from a share's root (`\\server\share\`) stays off This PC: it is
/// no drive, so none of them would be the one left.
#[gpui_kit::test]
fn up_from_a_share_root_does_not_list_the_drives(cx: &mut TestAppContext) {
    let share = PathBuf::from(r"\\server\share\");
    let (view, cx) = open(cx, share.clone());
    with_drives(
        &view,
        vec![PathBuf::from(r"C:\"), PathBuf::from(r"D:\")],
        cx,
    );
    for key in ["backspace", "-"] {
        cx.simulate_keystrokes(key);
        cx.run_until_parked();
        assert!(!this_pc(&view, cx), "{key} listed the drives");
    }
    // On Windows, where it is a root, it stays there.
    if cfg!(windows) {
        assert_eq!(dir(&view, cx), share);
    }
}

/// A drive reached in another case (`d:\` pasted) is still the one left
/// selected under This PC; one no longer there leaves the first selected.
#[gpui_kit::test]
fn up_from_a_drive_in_another_case_selects_that_drive(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, PathBuf::from(r"d:\"));
    with_drives(
        &view,
        vec![PathBuf::from(r"C:\"), PathBuf::from(r"D:\")],
        cx,
    );
    cx.simulate_keystrokes("backspace");
    cx.run_until_parked();
    assert!(this_pc(&view, cx));
    assert_eq!(selected_name(&view, cx).as_deref(), Some(r"D:\"));

    load(&view, PathBuf::from(r"e:\"), cx);
    cx.run_until_parked();
    cx.simulate_keystrokes("backspace");
    cx.run_until_parked();
    assert!(this_pc(&view, cx));
    assert_eq!(selected_name(&view, cx).as_deref(), Some(r"C:\"));
}

/// A path typed on This PC completes from its own folder once listed,
/// never from the drives shown meanwhile: ↵ can't jump to a drive.
#[gpui_kit::test]
fn a_path_typed_on_this_pc_waits_for_its_folder(cx: &mut TestAppContext) {
    let alpha = temp("pc-typed-alpha");
    let zeta = temp("pc-typed-zeta");
    std::fs::create_dir_all(zeta.0.join("apple")).unwrap();
    let (view, cx) = open(cx, alpha.0.clone());
    with_drives(&view, vec![alpha.0.clone(), zeta.0.clone()], cx);
    let crumb = bounds("explorer-this-pc", cx).center();
    cx.simulate_click(crumb, gpui_kit::Modifiers::none());
    cx.run_until_parked();
    assert!(this_pc(&view, cx));

    let folder = format!("{}{}", zeta.0.display(), std::path::MAIN_SEPARATOR);
    view.update_in(cx, |this, window, cx| {
        for typed in [folder.clone(), format!("{folder}ap")] {
            this.filter
                .update(cx, |state, cx| state.set_value(typed, window, cx));
            this.refilter(None, window, cx);
        }
    });
    // Its folder's listing is on its way: nothing to complete yet.
    assert!(shown(&view, cx).is_empty());
    view.read_with(cx, |this, _| assert_eq!(this.target(), None));

    cx.run_until_parked();
    assert_eq!(shown(&view, cx), ["apple/"]);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(dir(&view, cx), zeta.0.join("apple"));
}

/// A current folder too long for the row truncates beside This PC, inside
/// the row, This PC whole before it.
#[gpui_kit::test]
fn a_long_current_folder_truncates_beside_this_pc(cx: &mut TestAppContext) {
    let root = temp("pc-long");
    let name = "a-very-long-folder-name-".repeat(6);
    let long = root.0.join(&name);
    std::fs::create_dir_all(&long).unwrap();
    let last = gentle_core::explorer::local_crumbs(&long).len() - 1;
    let current: &'static str = Box::leak(format!("explorer-crumb-{last}").into_boxed_str());
    let (view, cx) = open(cx, long);
    with_drives(&view, vec![PathBuf::from(DRIVE)], cx);

    for (rem, width) in [(12.8, 1920.), (16., 1920.), (24., 1920.), (24., 800.)] {
        zoom(&view, rem, width, cx);
        let at = format!("{rem} px rem, {width} px window");
        let crumbs = bounds("explorer-crumbs", cx);
        let this_pc = bounds("explorer-this-pc", cx);
        let shown = bounds(current, cx);
        assert!(inside(this_pc, crumbs), "This PC clipped at {at}");
        assert!(inside(shown, crumbs), "current folder clipped at {at}");
        assert!(
            this_pc.right() <= shown.left(),
            "This PC over the folder at {at}"
        );
        assert!(
            shown.size.width < crumb_text_width(&name, cx),
            "current folder not truncated at {at}"
        );
    }
}

/// Up from a drive's root lists the drives under This PC, the one left
/// selected: no folder there opens, up goes nowhere, typing filters them
/// and ↵ browses a drive's root.
#[gpui_kit::test]
fn up_from_a_drive_root_lists_the_drives_under_this_pc(cx: &mut TestAppContext) {
    let alpha = temp("pc-alpha");
    let zeta = temp("pc-zeta");
    std::fs::create_dir_all(zeta.0.join("project")).unwrap();
    let root = PathBuf::from(DRIVE);
    let drives = vec![alpha.0.clone(), root.clone(), zeta.0.clone()];
    let names: Vec<String> = drives.iter().map(|d| format!("{}/", d.display())).collect();
    let (view, cx) = open(cx, root.clone());
    with_drives(&view, drives, cx);

    cx.simulate_keystrokes("backspace");
    cx.run_until_parked();
    assert!(this_pc(&view, cx));
    let mut sorted = names.clone();
    sorted.sort_by_key(|name| name.to_lowercase());
    assert_eq!(shown(&view, cx), sorted);
    view.read_with(cx, |this, _| {
        assert_eq!(
            this.selected_entry().map(|e| PathBuf::from(&e.name)),
            Some(root.clone())
        );
        assert_eq!(this.target(), None);
    });
    assert!(opens(&view, cx).is_empty());
    assert!(!drawn("explorer-open-agent", cx));
    // The path is This PC alone.
    assert!(drawn("explorer-this-pc", cx));
    assert!(!drawn("explorer-crumb-0", cx));

    // Up from This PC goes nowhere.
    cx.simulate_keystrokes("-");
    cx.run_until_parked();
    assert!(this_pc(&view, cx));
    assert_eq!(shown(&view, cx), sorted);

    cx.simulate_input("zeta");
    cx.run_until_parked();
    assert_eq!(shown(&view, cx), [format!("{}/", zeta.0.display())]);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(!this_pc(&view, cx));
    assert_eq!(dir(&view, cx), zeta.0);
    assert_eq!(shown(&view, cx), ["project/"]);
    assert!(drawn("explorer-open-agent", cx));
    assert_eq!(opens(&view, cx), [zeta.0.join("project")]);
}

/// The path starts with This PC: a click on it lists the drives, from any
/// folder; the up button from a drive's root does too.
#[gpui_kit::test]
fn the_this_pc_crumb_and_the_up_button_list_the_drives(cx: &mut TestAppContext) {
    let alpha = temp("pc-crumb");
    let other = temp("pc-crumb-other");
    let root = PathBuf::from(DRIVE);
    let (view, cx) = open(cx, alpha.0.clone());
    with_drives(&view, vec![root.clone(), other.0.clone()], cx);

    let crumb = bounds("explorer-this-pc", cx).center();
    cx.simulate_click(crumb, gpui_kit::Modifiers::none());
    cx.run_until_parked();
    assert!(this_pc(&view, cx));
    // The folder left isn't a drive: the first one is selected.
    view.read_with(cx, |this, _| assert_eq!(this.selected, 0));

    load(&view, root.clone(), cx);
    cx.run_until_parked();
    assert!(!this_pc(&view, cx));
    let up = bounds("explorer-up", cx).center();
    cx.simulate_click(up, gpui_kit::Modifiers::none());
    cx.run_until_parked();
    assert!(this_pc(&view, cx));
}

/// However long the path, This PC stays in view at its start, whole, and
/// a click on it lists the drives; the current folder still shows whole.
#[gpui_kit::test]
fn this_pc_stays_clickable_on_a_deep_path(cx: &mut TestAppContext) {
    let root = temp("pc-deep");
    let mut deep = root.0.clone();
    for i in 0..12 {
        deep.push(format!("a-rather-long-folder-name-{i}"));
    }
    deep.push("the-current-folder");
    std::fs::create_dir_all(&deep).unwrap();
    let last = gentle_core::explorer::local_crumbs(&deep).len() - 1;
    let current: &'static str = Box::leak(format!("explorer-crumb-{last}").into_boxed_str());
    let drive = deep.ancestors().last().unwrap().to_path_buf();
    let (view, cx) = open(cx, deep);
    with_drives(&view, vec![drive], cx);

    for (rem, width) in [(12.8, 1920.), (16., 1920.), (24., 1920.), (24., 800.)] {
        zoom(&view, rem, width, cx);
        let at = format!("{rem} px rem, {width} px window");
        let crumbs = bounds("explorer-crumbs", cx);
        let this_pc = bounds("explorer-this-pc", cx);
        assert!(inside(this_pc, crumbs), "This PC clipped at {at}");
        assert!(
            this_pc.size.width >= crumb_text_width("This PC", cx),
            "This PC truncated at {at}"
        );
        // The path between gives way, under This PC.
        assert!(
            !inside(bounds("explorer-crumb-0", cx), crumbs),
            "the path didn't overflow at {at}"
        );
        let shown = bounds(current, cx);
        assert!(inside(shown, crumbs), "current folder clipped at {at}");
        assert!(
            this_pc.right() <= shown.left(),
            "This PC over the folder at {at}"
        );
    }

    zoom(&view, 16., 1920., cx);
    let crumb = bounds("explorer-this-pc", cx).center();
    cx.simulate_click(crumb, gpui_kit::Modifiers::none());
    cx.run_until_parked();
    assert!(this_pc(&view, cx));
}

/// Off Windows there is no This PC: up from `/` stays on `/`.
#[cfg(not(windows))]
#[gpui_kit::test]
fn up_from_the_root_stays_there_off_windows(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, PathBuf::from("/"));
    let before = shown(&view, cx);
    view.read_with(cx, |this, _| assert!(this.drives.is_none()));

    for key in ["backspace", "-", "left"] {
        cx.simulate_keystrokes(key);
        cx.run_until_parked();
        assert!(!this_pc(&view, cx));
        assert_eq!(dir(&view, cx), PathBuf::from("/"));
        assert_eq!(shown(&view, cx), before);
    }
    let up = bounds("explorer-up", cx).center();
    cx.simulate_click(up, gpui_kit::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(dir(&view, cx), PathBuf::from("/"));
    assert!(drawn("explorer-open-agent", cx));
}
