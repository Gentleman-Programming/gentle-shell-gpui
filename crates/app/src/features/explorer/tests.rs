//! The explorer in a headless window over a temporary folder: what it lists,
//! when, and which rows it draws.

use std::cell::RefCell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;

// Not a glob: GPUI exports a `test` attribute that would shadow `#[test]`.
#[cfg(windows)]
use gpui_kit::Modifiers;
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

/// A drive this computer lists (`C:\` on most Windows hosts), so the drive
/// tests do not depend on which letters exist there.
#[cfg(windows)]
fn a_drive() -> PathBuf {
    super::local_drives()
        .into_iter()
        .next()
        .map(|entry| PathBuf::from(entry.name))
        .expect("a drive this computer lists")
}

/// Select the row `name` in the shown listing.
#[cfg(windows)]
fn select_row(view: &Entity<ExplorerView>, name: &Path, cx: &mut VisualTestContext) {
    let index = view.read_with(cx, |this, _| {
        this.shown
            .iter()
            .position(|e| Path::new(&e.name) == name)
            .unwrap_or_else(|| panic!("{name:?} is listed"))
    });
    view.update(cx, |this, _| this.selected = index);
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

    view.update(cx, |this, cx| {
        this.open_agent(cx);
        this.open_terminal(cx);
    });
    assert!(opened.borrow().is_empty());
    assert_eq!(
        view.read_with(cx, |this, _| this.target()),
        None,
        "no folder to open before the first listing arrives"
    );

    cx.run_until_parked();
    view.update(cx, |this, cx| this.open_agent(cx));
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

/// A local folder's crumbs top with "This PC", one click away from the
/// drives.
#[cfg(windows)]
#[gpui_kit::test]
fn a_local_folders_crumbs_top_with_this_pc(cx: &mut TestAppContext) {
    let root = temp("crumbs-top");
    project(&root.0);
    let (view, cx) = open(cx, root.0.clone());
    view.read_with(cx, |this, cx| {
        let crumbs = this.crumb_list(cx);
        assert_eq!(
            crumbs
                .first()
                .map(|crumb| (crumb.0.clone(), crumb.1.clone())),
            Some(("This PC".to_string(), PathBuf::new()))
        );
        assert!(
            gentle_core::explorer::is_drive_root(&crumbs[1].1),
            "second crumb is the drive, not {crumbs:?}"
        );
        assert_eq!(
            crumbs.last().map(|crumb| crumb.1.clone()),
            Some(root.0.clone())
        );
    });
}

/// Every drive's root tops with This PC too: the folder it opens on is the
/// drives themselves.
#[cfg(windows)]
#[gpui_kit::test]
fn a_drive_roots_crumbs_top_with_this_pc(cx: &mut TestAppContext) {
    let drive = a_drive();
    let (view, cx) = open(cx, drive.clone());
    view.read_with(cx, |this, cx| {
        assert_eq!(
            this.crumb_list(cx),
            vec![
                ("This PC".to_string(), PathBuf::new()),
                (drive.display().to_string(), drive.clone()),
            ]
        );
    });
}

/// A verbatim disk path (`\\?\C:\`) is a drive like any other: This PC
/// tops its crumbs and going up from it lists the drives.
#[cfg(windows)]
#[gpui_kit::test]
fn a_verbatim_disk_gets_the_this_pc_crumb_and_can_go_up(cx: &mut TestAppContext) {
    let drive = a_drive();
    let verbatim = PathBuf::from(format!(r"\\?\{}", drive.display()));
    let (view, cx) = open(cx, verbatim.clone());
    assert_eq!(dir(&view, cx), verbatim);
    view.read_with(cx, |this, cx| {
        assert_eq!(
            this.crumb_list(cx).first().cloned(),
            Some((
                crate::shared::language::text(cx, "explorer.this_pc"),
                PathBuf::new()
            ))
        );
    });

    view.update_in(cx, |this, window, cx| this.go_up(window, cx));
    cx.run_until_parked();
    assert_eq!(dir(&view, cx), PathBuf::new());
    let entries = view.read_with(cx, |this, _| this.entries.clone());
    assert!(
        entries.iter().any(|e| Path::new(&e.name) == drive),
        "{entries:?}"
    );
}

/// A share's root (`\\server\share`) is no drive of this computer, so no
/// This PC tops its crumbs: the share is the first crumb, and going up from
/// it stays there.
#[cfg(windows)]
#[gpui_kit::test]
fn a_share_root_does_not_top_with_this_pc(cx: &mut TestAppContext) {
    let share = PathBuf::from(r"\\server\share");
    init(cx);
    let (view, cx) = cx.add_window_view(|window, cx| {
        ExplorerView::empty(PathBuf::new(), Vec::new(), Backend::Local, None, window, cx)
    });
    // Its listing handed over as it would arrive, so the test reads no
    // network share.
    view.update_in(cx, |this, window, cx| {
        this.show(
            share.clone(),
            share.clone(),
            Ok((Vec::new(), HashSet::new())),
            None,
            window,
            cx,
        )
    });
    cx.run_until_parked();
    assert_eq!(dir(&view, cx), share, "the folder shown is the share");
    view.read_with(cx, |this, cx| {
        let crumbs = this.crumb_list(cx);
        assert_eq!(crumbs.first().map(|crumb| crumb.1.clone()), Some(share));
        assert!(
            !crumbs.iter().any(|crumb| crumb.1.as_os_str().is_empty()),
            "a This PC crumb was added: {crumbs:?}"
        );
    });

    view.update_in(cx, |this, window, cx| this.go_up(window, cx));
    cx.run_until_parked();
    assert_eq!(dir(&view, cx), PathBuf::from(r"\\server\share"));
}

/// The crumb above the drives reads in the interface language: "This PC" in
/// English, "Este equipo" in Spanish.
#[cfg(windows)]
#[gpui_kit::test]
fn the_this_pc_crumb_reads_in_the_interface_language(cx: &mut TestAppContext) {
    let root = temp("this-pc-language");
    project(&root.0);
    let (view, cx) = open(cx, root.0.clone());
    let crumb = |cx: &mut VisualTestContext| {
        view.read_with(cx, |this, cx| {
            this.crumb_list(cx).first().map(|crumb| crumb.0.clone())
        })
    };

    assert_eq!(crumb(cx), Some("This PC".to_string()), "English by default");
    cx.update(|_, cx| crate::shared::language::use_for_test("es", cx));
    assert_eq!(crumb(cx), Some("Este equipo".to_string()), "in Spanish");
    cx.update(|_, cx| crate::shared::language::use_for_test("en", cx));
    assert_eq!(crumb(cx), Some("This PC".to_string()), "back in English");
}

/// This PC has a crumb of its own: the localized label the tooltip used to
/// keep to itself, drawn while the drives are listed.
#[cfg(windows)]
#[gpui_kit::test]
fn this_pc_shows_its_own_localized_crumb(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, a_drive());
    view.update_in(cx, |this, window, cx| this.go_up(window, cx));
    cx.run_until_parked();
    assert_eq!(dir(&view, cx), PathBuf::new(), "parked at This PC");

    view.read_with(cx, |this, cx| {
        assert_eq!(
            this.crumb_list(cx),
            vec![("This PC".to_string(), PathBuf::new())]
        );
    });
    assert!(drawn("explorer-crumb-0", cx), "This PC's crumb is drawn");

    cx.update(|_, cx| crate::shared::language::use_for_test("es", cx));
    view.read_with(cx, |this, cx| {
        assert_eq!(
            this.crumb_list(cx),
            vec![("Este equipo".to_string(), PathBuf::new())]
        );
    });
    cx.update(|_, cx| crate::shared::language::use_for_test("en", cx));
}

/// A drive's root has no parent folder of its own: going up shows This PC,
/// this computer's drives, and entering one goes back to its root.
#[cfg(windows)]
#[gpui_kit::test]
fn going_up_from_a_drives_root_lists_this_computers_drives(cx: &mut TestAppContext) {
    let drive = a_drive();
    let (view, cx) = open(cx, drive.clone());
    assert_eq!(dir(&view, cx), drive);

    view.update_in(cx, |this, window, cx| this.go_up(window, cx));
    cx.run_until_parked();
    assert_eq!(dir(&view, cx), PathBuf::new());
    let entries = view.read_with(cx, |this, _| this.entries.clone());
    assert!(
        entries.iter().any(|e| Path::new(&e.name) == drive),
        "{entries:?}"
    );
    assert!(entries.iter().all(|e| e.is_dir), "{entries:?}");

    let index = view.read_with(cx, |this, _| {
        this.shown
            .iter()
            .position(|e| Path::new(&e.name) == drive)
            .expect("the drive is listed")
    });
    view.update_in(cx, |this, window, cx| this.enter(index, window, cx));
    cx.run_until_parked();
    assert_eq!(dir(&view, cx), drive);
}

/// This PC is a listing like any other: Ctrl+↵ there opens an agent on the
/// drive selected, not nothing.
#[cfg(windows)]
#[gpui_kit::test]
fn opening_an_agent_from_this_pc_targets_the_selected_drive(cx: &mut TestAppContext) {
    let drive = a_drive();
    let (view, cx) = open(cx, drive.clone());
    view.update_in(cx, |this, window, cx| this.go_up(window, cx));
    cx.run_until_parked();
    assert_eq!(dir(&view, cx), PathBuf::new());

    select_row(&view, &drive, cx);
    view.read_with(cx, |this, _| {
        assert_eq!(this.target(), Some(drive.clone()));
    });
    assert_eq!(opens(&view, cx), [drive]);
}

/// Clicking the header's primary button at This PC opens the drive selected
/// there, like Ctrl+↵ does.
#[cfg(windows)]
#[gpui_kit::test]
fn clicking_open_here_at_this_pc_opens_the_selected_drive(cx: &mut TestAppContext) {
    let drive = a_drive();
    let (view, cx) = open(cx, drive.clone());
    view.update_in(cx, |this, window, cx| this.go_up(window, cx));
    cx.run_until_parked();
    select_row(&view, &drive, cx);
    let opened = Rc::new(RefCell::new(Vec::new()));
    let seen = opened.clone();
    let _subscription = cx.update(|_, cx| {
        cx.subscribe(&view, move |_, event: &ExplorerEvent, _| {
            if let ExplorerEvent::OpenAgent(folder) = event {
                seen.borrow_mut().push(folder.clone());
            }
        })
    });

    let button = bounds("explorer-open-agent", cx);
    cx.simulate_click(button.center(), Modifiers::none());
    cx.run_until_parked();
    assert_eq!(*opened.borrow(), std::slice::from_ref(&drive));
}

/// Picking a folder from This PC with the header's primary button chooses the
/// drive selected there.
#[cfg(windows)]
#[gpui_kit::test]
fn clicking_pick_at_this_pc_picks_the_selected_drive(cx: &mut TestAppContext) {
    let drive = a_drive();
    init(cx);
    let (view, cx) = cx.add_window_view(|window, cx| {
        ExplorerView::new(drive.clone(), Vec::new(), Backend::Local, window, cx).picking()
    });
    cx.run_until_parked();
    view.update_in(cx, |this, window, cx| this.go_up(window, cx));
    cx.run_until_parked();
    select_row(&view, &drive, cx);
    let picked = Rc::new(RefCell::new(Vec::new()));
    let seen = picked.clone();
    let _subscription = cx.update(|_, cx| {
        cx.subscribe(&view, move |_, event: &ExplorerEvent, _| {
            if let ExplorerEvent::Pick(folder) = event {
                seen.borrow_mut().push(folder.clone());
            }
        })
    });

    let button = bounds("explorer-pick", cx);
    cx.simulate_click(button.center(), Modifiers::none());
    cx.run_until_parked();
    assert_eq!(*picked.borrow(), std::slice::from_ref(&drive));
}

/// With no destination the primary button is disabled: a click emits nothing,
/// at This PC with no matching drive.
#[cfg(windows)]
#[gpui_kit::test]
fn the_primary_button_is_disabled_when_there_is_no_destination(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, a_drive());
    view.update_in(cx, |this, window, cx| this.go_up(window, cx));
    cx.run_until_parked();
    cx.simulate_input("zz-no-such-drive");
    cx.run_until_parked();
    let opened = Rc::new(RefCell::new(Vec::new()));
    let seen = opened.clone();
    let _subscription = cx.update(|_, cx| {
        cx.subscribe(&view, move |_, event: &ExplorerEvent, _| {
            if let ExplorerEvent::OpenAgent(folder) = event {
                seen.borrow_mut().push(folder.clone());
            }
        })
    });

    assert!(drawn("explorer-open-agent", cx));
    let button = bounds("explorer-open-agent", cx);
    cx.simulate_click(button.center(), Modifiers::none());
    cx.run_until_parked();
    assert!(
        opened.borrow().is_empty(),
        "no destination, no event: {:?}",
        *opened.borrow()
    );
}

/// In a folder the header's primary button opens the folder shown, not the
/// row selected inside it.
#[cfg(windows)]
#[gpui_kit::test]
fn clicking_open_here_in_a_folder_opens_the_folder_shown_not_the_selected_row(
    cx: &mut TestAppContext,
) {
    let root = temp("click-folder");
    std::fs::create_dir_all(root.0.join("src")).unwrap();
    let (view, cx) = open(cx, root.0.clone());
    view.read_with(cx, |this, _| {
        assert_eq!(
            this.selected_entry().map(|e| e.name.as_str()),
            Some("src"),
            "the subfolder is the selected row"
        );
    });
    let opened = Rc::new(RefCell::new(Vec::new()));
    let seen = opened.clone();
    let _subscription = cx.update(|_, cx| {
        cx.subscribe(&view, move |_, event: &ExplorerEvent, _| {
            if let ExplorerEvent::OpenAgent(folder) = event {
                seen.borrow_mut().push(folder.clone());
            }
        })
    });

    let button = bounds("explorer-open-agent", cx);
    cx.simulate_click(button.center(), Modifiers::none());
    cx.run_until_parked();
    assert_eq!(*opened.borrow(), std::slice::from_ref(&root.0));
}

/// Leaving This PC for a drive returns before the drive is read: while the
/// drives stay on screen their rows still act, not only once the reading
/// lands.
#[cfg(windows)]
#[gpui_kit::test]
fn a_slow_drive_keeps_this_pc_actions_while_the_drive_list_is_visible(cx: &mut TestAppContext) {
    let drive = a_drive();
    let (view, cx) = open(cx, drive.clone());
    view.update_in(cx, |this, window, cx| this.go_up(window, cx));
    cx.run_until_parked();
    assert_eq!(dir(&view, cx), PathBuf::new(), "parked at This PC");
    select_row(&view, &drive, cx);

    // Asked for, not read yet: the drive is on its way, the drives still show.
    load(&view, drive.clone(), cx);
    view.read_with(cx, |this, _| {
        assert!(this.has_listing(), "the drives are still listed");
        assert!(!this.entries.is_empty(), "the drives are still listed");
        assert_eq!(this.target(), Some(drive.clone()));
    });

    cx.run_until_parked();
    assert_eq!(dir(&view, cx), drive);
}

/// Types `text` into the focused field without parking the background work
/// it starts: `simulate_input` parks the executor, which would land the
/// listing the typed path asked for before the explorer is read back.
#[cfg(windows)]
fn type_unparked(cx: &mut VisualTestContext, text: &str) {
    let os = cx.update(|_, cx| cx.platform_info().os);
    cx.update(|window, cx| {
        for character in text.chars() {
            let keystroke = gpui_kit::Keystroke::parse_with_os(&character.to_string(), os).unwrap();
            window.dispatch_keystroke(keystroke, cx);
        }
    });
}

/// Clicks at `position` without parking the background work: the explorer
/// reads back what it showed while the listing was still on its way.
#[cfg(windows)]
fn click_unparked(cx: &mut VisualTestContext, position: gpui_kit::Point<Pixels>) {
    cx.update(|window, cx| {
        let modifiers = Modifiers::none();
        window.dispatch_event(
            gpui_kit::PlatformInput::MouseDown(gpui_kit::MouseDownEvent {
                button: gpui_kit::MouseButton::Left,
                position,
                modifiers,
                click_count: 1,
                first_mouse: false,
            }),
            cx,
        );
        window.dispatch_event(
            gpui_kit::PlatformInput::MouseUp(gpui_kit::MouseUpEvent {
                button: gpui_kit::MouseButton::Left,
                position,
                modifiers,
                click_count: 1,
            }),
            cx,
        );
    });
}

/// A drive path typed at This PC asks for the drive: while that listing is
/// on its way the drives still shown are no completion of the path, so no
/// drive is a target there.
#[cfg(windows)]
#[gpui_kit::test]
fn typing_a_drive_path_then_a_letter_has_no_stale_drive_target(cx: &mut TestAppContext) {
    let drive = a_drive();
    let letter = drive.display().to_string().chars().next().unwrap();
    let (view, cx) = open(cx, drive.clone());
    view.update_in(cx, |this, window, cx| this.go_up(window, cx));
    cx.run_until_parked();
    assert_eq!(dir(&view, cx), PathBuf::new(), "parked at This PC");

    // The drive's listing stays in flight: the filter names a path in it.
    type_unparked(cx, &format!("{letter}:\\"));
    type_unparked(cx, &letter.to_string());
    view.read_with(cx, |this, _| {
        assert_eq!(this.target(), None, "no stale drive target while loading");
        assert_eq!(this.open_here_target(), None);
    });

    cx.run_until_parked();
    assert_eq!(dir(&view, cx), drive, "the drive's listing landed");
}

/// Typing into a path whose folder is still loading asks for that folder
/// once: more letters typed while the answer is on its way would only
/// repeat the same request, and the drives shown meanwhile are no
/// completion of the typed path.
#[cfg(windows)]
#[gpui_kit::test]
fn typing_more_letters_while_a_listing_is_in_flight_asks_for_it_once(cx: &mut TestAppContext) {
    let drive = a_drive();
    let letter = drive.display().to_string().chars().next().unwrap();
    let (view, cx) = open(cx, drive.clone());
    view.update_in(cx, |this, window, cx| this.go_up(window, cx));
    cx.run_until_parked();
    assert_eq!(dir(&view, cx), PathBuf::new(), "parked at This PC");
    let before = view.read_with(cx, |this, _| this.loads);

    // The drive's listing stays in flight while the path is typed on.
    let asked = PathBuf::from(format!("{letter}:\\"));
    type_unparked(cx, &format!("{letter}:\\"));
    type_unparked(cx, "ab");
    view.read_with(cx, |this, _| {
        assert!(this.shown.is_empty(), "no stale drive is a completion");
        assert_eq!(this.target(), None, "no stale drive target while loading");
        assert_eq!(this.open_here_target(), None);
        assert_eq!(
            this.pending.as_deref(),
            Some(asked.as_path()),
            "the folder asked for is on its way"
        );
        assert_eq!(
            this.loads - before,
            1,
            "one request for the folder, not one per key"
        );
    });

    cx.run_until_parked();
    assert_eq!(dir(&view, cx), drive, "the drive's listing landed");
    view.read_with(cx, |this, _| {
        assert_eq!(this.pending, None, "nothing is on its way once it landed");
        assert_eq!(
            this.loads - before,
            1,
            "no request repeated for the same folder once it landed"
        );
    });
}

/// A failed listing lands too: pending clears and the error shows, and a
/// later typed path asks for the failed folder again.
#[gpui_kit::test]
fn a_failed_listing_clears_pending_and_a_later_try_asks_again(cx: &mut TestAppContext) {
    let root = temp("pending-error");
    let missing = root.0.join("zz-missing");
    let (view, cx) = open(cx, root.0.clone());
    let before = view.read_with(cx, |this, _| this.loads);
    load(&view, missing.clone(), cx);
    cx.run_until_parked();
    view.read_with(cx, |this, _| {
        assert!(this.error.is_some(), "the failed listing shows why");
        assert_eq!(this.pending, None, "nothing is on its way");
    });

    load(&view, root.0.clone(), cx);
    cx.run_until_parked();
    let inside = format!("{}{}sub", missing.display(), std::path::MAIN_SEPARATOR);
    view.update_in(cx, |this, window, cx| {
        this.filter
            .update(cx, |state, cx| state.set_value(&inside, window, cx));
        this.refilter(None, window, cx);
    });
    cx.run_until_parked();
    view.read_with(cx, |this, _| {
        assert!(this.error.is_some(), "the failed folder shows its error");
        assert_eq!(this.loads - before, 3, "a fresh try asked for it again");
    });
}

/// A listing asked for by navigation, not by typing, keeps what is typed
/// into it when it lands: the typed path waits and then completes.
#[gpui_kit::test]
fn typing_into_a_folder_a_navigation_is_loading_keeps_the_typed_path(cx: &mut TestAppContext) {
    let root = temp("pending-nav");
    std::fs::create_dir_all(root.0.join("sub")).unwrap();
    let (view, cx) = open(cx, root.0.clone());
    let sub = root.0.join("sub");
    load(&view, sub.clone(), cx);
    let inside = format!("{}{}x", sub.display(), std::path::MAIN_SEPARATOR);
    view.update_in(cx, |this, window, cx| {
        this.filter
            .update(cx, |state, cx| state.set_value(&inside, window, cx));
        this.refilter(None, window, cx);
    });
    view.read_with(cx, |this, _| {
        assert!(this.shown.is_empty(), "another folder is not a completion");
        assert!(this.keep_filter, "the typed path waits for the folder");
    });
    cx.run_until_parked();
    view.read_with(cx, |this, cx| {
        assert_eq!(this.dir, sub, "the folder the navigation asked for landed");
        assert_eq!(
            this.filter.read(cx).value().as_str(),
            inside,
            "the typed path is kept for the landing"
        );
    });
}

/// Picking a folder from This PC with the primary button while a typed
/// drive path is still loading chooses nothing: the drives on screen are
/// not that path's completion.
#[cfg(windows)]
#[gpui_kit::test]
fn typing_a_drive_path_in_picking_has_no_stale_drive_target(cx: &mut TestAppContext) {
    let drive = a_drive();
    let letter = drive.display().to_string().chars().next().unwrap();
    init(cx);
    let (view, cx) = cx.add_window_view(|window, cx| {
        ExplorerView::new(drive.clone(), Vec::new(), Backend::Local, window, cx).picking()
    });
    cx.run_until_parked();
    view.update_in(cx, |this, window, cx| this.go_up(window, cx));
    cx.run_until_parked();
    assert_eq!(dir(&view, cx), PathBuf::new(), "parked at This PC");

    type_unparked(cx, &format!("{letter}:\\"));
    type_unparked(cx, &letter.to_string());
    view.read_with(cx, |this, _| {
        assert_eq!(
            this.open_here_target(),
            None,
            "no stale drive target while loading"
        );
    });
    let picked = Rc::new(RefCell::new(Vec::new()));
    let seen = picked.clone();
    let _subscription = cx.update(|_, cx| {
        cx.subscribe(&view, move |_, event: &ExplorerEvent, _| {
            if let ExplorerEvent::Pick(folder) = event {
                seen.borrow_mut().push(folder.clone());
            }
        })
    });
    let button = bounds("explorer-pick", cx);
    click_unparked(cx, button.center());
    assert!(
        picked.borrow().is_empty(),
        "no stale drive picked while loading: {:?}",
        *picked.borrow()
    );

    cx.run_until_parked();
    assert_eq!(dir(&view, cx), drive, "the drive's listing landed");
    // Once it landed the button picks the folder shown, the drive itself.
    let button = bounds("explorer-pick", cx);
    cx.simulate_click(button.center(), Modifiers::none());
    cx.run_until_parked();
    assert_eq!(*picked.borrow(), std::slice::from_ref(&drive));
}

/// This PC's drives are a listing like any other's: filtering them with no
/// match says so instead of leaving the panel blank, and opens nothing
/// there (This PC itself is no folder to open).
#[cfg(windows)]
#[gpui_kit::test]
fn filtering_this_pcs_drives_with_no_matches_says_so(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, a_drive());
    view.update_in(cx, |this, window, cx| this.go_up(window, cx));
    cx.run_until_parked();
    assert!(
        !view.read_with(cx, |this, _| this.entries.is_empty()),
        "the drives are listed"
    );

    cx.simulate_input("zz-no-such-drive");
    cx.run_until_parked();
    view.read_with(cx, |this, _| {
        assert!(this.shown.is_empty(), "no drive matches");
        assert_eq!(this.rows(), 0);
        assert!(!this.entries.is_empty(), "the drives are still listed");
        assert_eq!(this.target(), None, "no drive selected, nothing to open");
    });
    assert!(drawn("explorer-message", cx), "the panel says so");
}

/// Elsewhere the root has no folder above it either, and nothing else
/// lists: going up stays there.
#[cfg(unix)]
#[gpui_kit::test]
fn going_up_from_the_root_stays_at_the_root(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, PathBuf::from("/"));

    view.update_in(cx, |this, window, cx| this.go_up(window, cx));
    cx.run_until_parked();
    assert_eq!(dir(&view, cx), PathBuf::from("/"));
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
    view.update(cx, |this, cx| this.open_agent(cx));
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
    let (view, cx) = open(cx, deep);
    // The current crumb's index as drawn: "This PC" tops the crumbs on
    // Windows, where the drive prefix and root merge into one `C:\` crumb.
    let last: usize = view.read_with(cx, |this, cx| this.crumb_list(cx).len() - 1);
    let current: &'static str = Box::leak(format!("explorer-crumb-{last}").into_boxed_str());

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
        // at the left edge, cut or after its chevron, not further in.
        let first_shown = CRUMB_SELECTORS[..last]
            .iter()
            .map(|selector| bounds(selector, cx))
            .find(|b| b.right() > crumbs.left())
            .expect("a crumb before the current one shows");
        assert!(
            first_shown.left() <= crumbs.left() + px(1.5 * rem),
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
