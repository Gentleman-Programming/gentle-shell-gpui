//! The palette in a headless window: its footer at any interface size.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

// Not a glob: GPUI exports a `test` attribute that would shadow `#[test]`.
use gpui_kit::{Bounds, Entity, Pixels, TestAppContext, VisualTestContext, px, size};

use super::{
    Category, PaletteAction, PaletteEvent, PaletteInput, PaletteView, TabRow, WorkspaceRow,
};
use crate::features::workspaces::TabLayout;

/// A temporary folder, removed when dropped.
struct Temp(PathBuf);

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn open(cx: &mut TestAppContext, root: PathBuf) -> (Entity<PaletteView>, &mut VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    let input = PaletteInput {
        tabs: ["Build", "Notes", "Build"]
            .into_iter()
            .zip(["alpha", "alpha", "beta"])
            .enumerate()
            .map(|(ix, (title, workspace))| TabRow {
                id: ix + 10,
                title: title.into(),
                workspace: workspace.into(),
                icon: gpui_kit::assets::IconName::Bot,
                current: ix == 0,
            })
            .collect(),
        commands: Vec::new(),
        workspaces: Vec::new(),
        recent: Vec::new(),
        root: root.clone(),
        cwd: root,
        category: Category::Commands,
        tab_layout: TabLayout::Horizontal,
        browser_card: None,
    };
    cx.add_window_view(|window, cx| PaletteView::new(input, window, cx))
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
fn the_footer_keeps_close_in_the_window_at_any_zoom(cx: &mut TestAppContext) {
    let root = std::env::temp_dir().join(format!("gs-palette-footer-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let root = Temp(root);
    let (view, cx) = open(cx, root.0.clone());

    // `rem` px per rem (16 is 100 %, 24 is 150 %) in a window `width` px wide.
    for (rem, width) in [
        (24., 1920.),
        (24., 800.),
        (16., 560.),
        (16., 1920.),
        (12.8, 1920.),
    ] {
        cx.simulate_resize(size(px(width), px(900.)));
        cx.update(|window, _| window.set_rem_size(px(rem)));
        view.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        let at = format!("{rem} px rem, {width} px window");
        let close = bounds("palette-esc", cx);
        assert!(
            close.left() >= px(0.) && close.right() <= px(width),
            "esc close clipped at {at}"
        );
        // Every other hint shows whole or not at all (dropped off the row).
        let hints = bounds("palette-hints", cx);
        assert!(
            close.left() >= hints.right(),
            "esc close over the hints at {at}"
        );
        let run = bounds("palette-run", cx);
        assert!(
            inside(run, hints) || run.top() >= hints.bottom(),
            "palette-run cut at {at}"
        );
    }
}

/// Tabs are listed only in their category; a query matches the title or the
/// workspace, and same-titled tabs keep their own ids.
#[gpui_kit::test]
fn tabs_are_found_by_title_or_workspace(cx: &mut TestAppContext) {
    let root = std::env::temp_dir().join(format!("gs-palette-tabs-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let root = Temp(root);
    let (view, cx) = open(cx, root.0.clone());
    let found = |query: &str, cx: &mut VisualTestContext| -> Vec<usize> {
        view.update_in(cx, |this, window, cx| {
            this.query
                .update(cx, |state, cx| state.set_value(query, window, cx));
            this.refresh_rows(cx);
            this.rows
                .iter()
                .filter_map(|row| match row.action {
                    PaletteAction::GoToTab(id) => Some(id),
                    _ => None,
                })
                .collect()
        })
    };
    assert!(found("", cx).is_empty(), "not among the commands");
    view.update_in(cx, |this, window, cx| {
        this.set_category(Category::Tabs, window, cx)
    });
    assert_eq!(found("", cx), [10, 11, 12]);
    assert_eq!(found("build", cx), [10, 12]);
    assert_eq!(found("beta", cx), [12]);
    assert_eq!(found("beta build", cx), [12]);
    assert!(found("zzz", cx).is_empty());
}

/// Every category can be reached by the pointer, whatever the size.
#[gpui_kit::test]
fn the_categories_stay_in_the_window_at_any_zoom(cx: &mut TestAppContext) {
    let root = std::env::temp_dir().join(format!("gs-palette-cats-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let root = Temp(root);
    let (view, cx) = open(cx, root.0.clone());
    for (rem, width) in [(12.8, 400.), (16., 400.), (24., 560.), (24., 1920.)] {
        cx.simulate_resize(size(px(width), px(900.)));
        cx.update(|window, _| window.set_rem_size(px(rem)));
        view.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        for label in [
            "palette-cat-All",
            "palette-cat-Tabs",
            "palette-cat-Branches",
        ] {
            let chip = bounds(label, cx);
            assert!(
                chip.left() >= px(0.) && chip.right() <= px(width),
                "{label} clipped at {rem} px rem, {width} px window"
            );
        }
    }
}

/// A fresh folder holding `alpha/inner/`, `alpine/`, `beta/`, `.hidden/`
/// and a file, removed when dropped.
fn tree(name: &str) -> Temp {
    let root = std::env::temp_dir().join(format!("gs-palette-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    for dir in ["alpha/inner", "alpine", "beta", ".hidden"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    std::fs::write(root.join("notes.txt"), "").unwrap();
    Temp(root)
}

/// The palette on Workspaces with one workspace and one recent folder, its
/// relative paths starting at `cwd`, and every action it runs.
fn open_workspaces(
    cx: &mut TestAppContext,
    cwd: PathBuf,
) -> (
    Entity<PaletteView>,
    Rc<RefCell<Vec<PaletteAction>>>,
    &mut VisualTestContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    let input = PaletteInput {
        tabs: Vec::new(),
        commands: Vec::new(),
        workspaces: vec![WorkspaceRow {
            index: 0,
            name: "alpha".into(),
            tabs: 1,
            current: true,
            activity: Default::default(),
        }],
        recent: vec![PathBuf::from("/x/notes-app")],
        root: cwd.clone(),
        cwd,
        category: Category::Workspaces,
        tab_layout: TabLayout::Horizontal,
        browser_card: None,
    };
    let (view, cx) = cx.add_window_view(|window, cx| PaletteView::new(input, window, cx));
    let ran = Rc::new(RefCell::new(Vec::new()));
    let log = ran.clone();
    cx.update(|_, cx| {
        cx.subscribe(&view, move |_, event: &PaletteEvent, _| {
            if let PaletteEvent::Run(action) = event {
                log.borrow_mut().push(action.clone());
            }
        })
        .detach()
    });
    (view, ran, cx)
}

/// Type `query` and let the folder read finish.
fn type_query(view: &Entity<PaletteView>, query: &str, cx: &mut VisualTestContext) {
    view.update_in(cx, |this, window, cx| {
        this.query
            .update(cx, |state, cx| state.set_value(query, window, cx));
        this.refresh_rows(cx);
    });
    cx.run_until_parked();
}

fn rows(view: &Entity<PaletteView>, cx: &VisualTestContext) -> Vec<(String, PaletteAction, bool)> {
    view.read_with(cx, |this, _| {
        this.rows
            .iter()
            .map(|row| (row.title.clone(), row.action.clone(), row.pending))
            .collect()
    })
}

fn value(view: &Entity<PaletteView>, cx: &VisualTestContext) -> String {
    view.read_with(cx, |this, cx| this.query.read(cx).value().to_string())
}

fn open_folder(path: PathBuf) -> PaletteAction {
    PaletteAction::OpenFolder(path)
}

/// S1, S2: a typed path lists only that folder's subfolders (dotfolders
/// when the filter starts with a dot), the folder itself first while no
/// filter is typed; no workspace, Create, Browse or Recent row.
#[gpui_kit::test]
fn a_typed_path_lists_only_its_subfolders(cx: &mut TestAppContext) {
    let tree = tree("path-rows");
    let (view, _, cx) = open_workspaces(cx, tree.0.clone());
    let dir = tree.0.display().to_string();
    let sep = std::path::MAIN_SEPARATOR;

    type_query(&view, &format!("{dir}{sep}"), cx);
    assert_eq!(
        rows(&view, cx),
        [
            (format!("{dir}{sep}"), open_folder(tree.0.clone()), false),
            ("alpha".into(), open_folder(tree.0.join("alpha")), false),
            ("alpine".into(), open_folder(tree.0.join("alpine")), false),
            ("beta".into(), open_folder(tree.0.join("beta")), false),
        ]
    );
    view.read_with(cx, |this, _| {
        assert!(this.rows.iter().all(|row| row.group == "Folders"));
    });

    type_query(&view, &format!("{dir}{sep}al"), cx);
    assert_eq!(
        rows(&view, cx),
        [
            ("alpha".into(), open_folder(tree.0.join("alpha")), false),
            ("alpine".into(), open_folder(tree.0.join("alpine")), false),
        ]
    );
    type_query(&view, &format!("{dir}{sep}."), cx);
    assert_eq!(
        rows(&view, cx),
        [(".hidden".into(), open_folder(tree.0.join(".hidden")), false)]
    );
}

/// S2: Enter on a folder row opens (or switches to) its workspace.
#[gpui_kit::test]
fn enter_on_a_folder_row_opens_it(cx: &mut TestAppContext) {
    let tree = tree("path-enter");
    let (view, ran, cx) = open_workspaces(cx, tree.0.clone());
    let sep = std::path::MAIN_SEPARATOR;
    type_query(&view, &format!("{}{sep}bet", tree.0.display()), cx);
    view.update_in(cx, |this, window, cx| this.press_enter(window, cx));
    assert_eq!(*ran.borrow(), [open_folder(tree.0.join("beta"))]);
}

/// S5: `./` and `../` start at the focused pane's folder.
#[gpui_kit::test]
fn a_relative_path_starts_at_the_focused_folder(cx: &mut TestAppContext) {
    let tree = tree("path-relative");
    let (view, _, cx) = open_workspaces(cx, tree.0.join("beta"));
    type_query(&view, "../alp", cx);
    assert_eq!(
        rows(&view, cx),
        [
            ("alpha".into(), open_folder(tree.0.join("alpha")), false),
            ("alpine".into(), open_folder(tree.0.join("alpine")), false),
        ]
    );
    type_query(&view, "./", cx);
    assert_eq!(
        rows(&view, cx),
        [("./".into(), open_folder(tree.0.join("beta")), false)]
    );
}

/// S2: a folder that isn't there, or a filter nothing matches, is one row
/// that says so and runs nothing; never a workspace by that name.
#[gpui_kit::test]
fn an_invalid_path_says_so_and_enter_does_nothing(cx: &mut TestAppContext) {
    let tree = tree("path-invalid");
    let (view, ran, cx) = open_workspaces(cx, tree.0.clone());
    let dir = tree.0.display().to_string();
    let sep = std::path::MAIN_SEPARATOR;
    for (query, title) in [
        (
            format!("{dir}{sep}missing{sep}"),
            format!("No folder at {dir}{sep}missing{sep}"),
        ),
        (
            format!("{dir}{sep}missing{sep}x"),
            format!("No folder at {dir}{sep}missing{sep}"),
        ),
        (
            format!("{dir}{sep}zzz"),
            format!("No folder matches \u{201c}zzz\u{201d} in {dir}{sep}"),
        ),
    ] {
        type_query(&view, &query, cx);
        let shown = rows(&view, cx);
        assert_eq!(shown.len(), 1, "{query}: {shown:?}");
        assert_eq!(shown[0].0, title, "{query}");
        assert!(shown[0].2, "{query}: not pending");
        view.update_in(cx, |this, window, cx| this.press_enter(window, cx));
        assert!(ran.borrow().is_empty(), "{query}: ran {:?}", ran.borrow());
    }
}

/// S3, S4: Tab completes the selected subfolder and lists its children;
/// Shift+Tab lists the parent of the listed folder.
#[gpui_kit::test]
fn tab_completes_a_folder_and_shift_tab_goes_to_its_parent(cx: &mut TestAppContext) {
    let tree = tree("path-tab");
    let (view, _, cx) = open_workspaces(cx, tree.0.clone());
    let dir = tree.0.display().to_string();
    let sep = std::path::MAIN_SEPARATOR;

    type_query(&view, &format!("{dir}{sep}alp"), cx);
    cx.simulate_keystrokes("tab");
    cx.run_until_parked();
    assert_eq!(value(&view, cx), format!("{dir}{sep}alpha{sep}"));
    assert_eq!(
        rows(&view, cx),
        [
            (
                format!("{dir}{sep}alpha{sep}"),
                open_folder(tree.0.join("alpha")),
                false
            ),
            (
                "inner".into(),
                open_folder(tree.0.join("alpha").join("inner")),
                false
            ),
        ]
    );
    view.read_with(cx, |this, _| {
        assert_eq!(this.category, Category::Workspaces)
    });

    cx.simulate_keystrokes("shift-tab");
    cx.run_until_parked();
    let parent = value(&view, cx);
    assert!(parent.ends_with(sep), "{parent}");
    let listed: Vec<_> = rows(&view, cx).into_iter().map(|row| row.1).collect();
    assert!(
        listed.contains(&open_folder(tree.0.join("alpha"))),
        "{parent}: {listed:?}"
    );
}

/// S4: in path mode, Tab on a row that is no subfolder does nothing (and
/// keeps the category).
#[gpui_kit::test]
fn tab_on_a_non_folder_row_does_nothing(cx: &mut TestAppContext) {
    let tree = tree("path-tab-none");
    let (view, _, cx) = open_workspaces(cx, tree.0.clone());
    let sep = std::path::MAIN_SEPARATOR;
    let query = format!("{}{sep}zzz", tree.0.display());
    type_query(&view, &query, cx);
    cx.simulate_keystrokes("tab");
    cx.run_until_parked();
    assert_eq!(value(&view, cx), query);
    view.read_with(cx, |this, _| {
        assert_eq!(this.category, Category::Workspaces)
    });
}

/// S4 (previous behavior): with no path typed, Tab and Shift+Tab still
/// cycle the categories, and a name still offers a workspace by that name.
#[gpui_kit::test]
fn tab_without_a_path_still_cycles_categories(cx: &mut TestAppContext) {
    let tree = tree("path-tab-cycle");
    let (view, _, cx) = open_workspaces(cx, tree.0.clone());
    for query in ["", "gentle"] {
        type_query(&view, query, cx);
        if !query.is_empty() {
            assert!(
                rows(&view, cx).iter().any(|row| row.1
                    == PaletteAction::CreateWorkspace {
                        name: "gentle".into()
                    }),
                "{query}"
            );
        }
        cx.simulate_keystrokes("tab");
        view.read_with(cx, |this, _| assert_eq!(this.category, Category::Tabs));
        cx.simulate_keystrokes("shift-tab");
        view.read_with(cx, |this, _| {
            assert_eq!(this.category, Category::Workspaces)
        });
    }
}

/// S1: path entry is the Workspaces category's: All keeps matching names.
#[gpui_kit::test]
fn a_path_in_all_lists_no_folders(cx: &mut TestAppContext) {
    let tree = tree("path-all");
    let (view, _, cx) = open_workspaces(cx, tree.0.clone());
    view.update_in(cx, |this, window, cx| {
        this.set_category(Category::All, window, cx)
    });
    let sep = std::path::MAIN_SEPARATOR;
    type_query(&view, &format!("{}{sep}", tree.0.display()), cx);
    view.read_with(cx, |this, _| {
        assert!(this.rows.iter().all(|row| row.group != "Folders"));
    });
}

/// S4: the footer says what Tab does while a path is typed.
#[gpui_kit::test]
fn the_footer_names_tab_in_path_mode(cx: &mut TestAppContext) {
    let tree = tree("path-footer");
    let (view, _, cx) = open_workspaces(cx, tree.0.clone());
    cx.simulate_resize(size(px(1920.), px(900.)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("palette-hint-category").is_some());
    assert!(cx.debug_bounds("palette-hint-complete").is_none());
    let sep = std::path::MAIN_SEPARATOR;
    type_query(&view, &format!("{}{sep}", tree.0.display()), cx);
    view.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    assert!(cx.debug_bounds("palette-hint-complete").is_some());
    assert!(cx.debug_bounds("palette-hint-parent").is_some());
    assert!(cx.debug_bounds("palette-hint-category").is_none());
}
