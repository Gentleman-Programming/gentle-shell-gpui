//! A diff in its own OS window (the ⚙ menu's "Show diff in separate window").
//!
//! The window is opened like the main one (`gpui_kit::open_window`, which adds
//! the kit's Root), so it takes the app's theme, fonts, interface size and
//! keybindings, which are global. Nothing here quits the app: the main
//! window's close handler stays the one that asks, and `app::mod` quits when
//! the main window goes (see `quits`).

use std::path::Path;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::*;

use super::viewer::{FileView, FileViewEvent};
use crate::shared::pane::CloseViewer;

/// The window's title: the file's name.
fn title(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// Whether the ⚙ menu offers the window: over a diff, and not inside the
/// separate window itself.
pub(super) fn offers_window(diff: bool, separate: bool) -> bool {
    diff && !separate
}

/// The window's root content: the diff on the theme's background.
struct DiffWindow {
    view: Entity<FileView>,
}

impl Render for DiffWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = self.view.entity_id();
        div()
            .size_full()
            .bg(cx.theme().background)
            // The header's ✕ closes this window, not a pane.
            .on_action(cx.listener(move |_, action: &CloseViewer, window, cx| {
                if action.pane == view {
                    window.remove_window();
                } else {
                    cx.propagate();
                }
            }))
            .child(self.view.clone())
    }
}

/// Open `origin`'s diff, with its current choices, in a new window. `main` is
/// the window the diff is in: its ✎ opens the file there, through `origin`'s
/// own host (the workspace or the review), so the file lands where a ✎ in the
/// pane would put it.
pub(super) fn open(origin: Entity<FileView>, main: AnyWindowHandle, cx: &mut App) {
    let name = title(origin.read(cx).path());
    let spec = origin.read(cx).separate_diff();
    // Each further window steps down and right, so they do not hide one another.
    let step = cx.windows().len().saturating_sub(1).min(8) as f32 * 28.;
    let mut bounds = Bounds::centered(None, size(px(1000.), px(720.)), cx);
    bounds.origin += point(px(step), px(step));
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(520.), px(360.))),
        window_background: WindowBackgroundAppearance::Opaque,
        titlebar: Some(TitlebarOptions {
            title: Some(name.into()),
            ..Default::default()
        }),
        app_id: Some("dev.gentle-shell.gpui".into()),
        ..Default::default()
    };
    let opened = gpui_kit::open_window(options, cx, |window, cx| {
        let view = cx.new(|cx| FileView::separate_from(spec, window, cx));
        // Keep the source alive for as long as this window is open. Its
        // workspace/review subscription still routes ✎ to the main window
        // even after the original pane is closed.
        let host = origin;
        cx.subscribe(&view, move |_, event: &FileViewEvent, cx| {
            // Bring the main window forward, then let the pane's host act.
            let _ = main.update(cx, |_, window, _| window.activate_window());
            host.update(cx, |_, cx| cx.emit(event.clone()));
        })
        .detach();
        cx.new(|_| DiffWindow { view })
    });
    if let Ok((window, _)) = opened {
        let _ = window.update(cx, |_, window, _| window.activate_window());
    }
}

#[cfg(test)]
mod tests {
    use super::{offers_window, title};
    use std::path::Path;

    #[test]
    fn the_window_is_titled_with_the_file_name() {
        assert_eq!(title(Path::new("/repo/src/main.rs")), "main.rs");
        assert_eq!(title(Path::new("README.md")), "README.md");
    }

    #[gpui::test]
    fn a_separate_window_keeps_its_source_after_the_pane_closes(cx: &mut gpui_kit::TestAppContext) {
        use crate::features::files::FileView;
        use crate::features::git;
        use gpui_kit::*;

        struct Main;
        impl Render for Main {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
            }
        }

        let Some(dir) = git::tests::stat_dirty_repo("separate-source") else {
            return;
        };
        cx.executor().allow_parking();
        cx.update(gpui_kit::init);
        let (_main, window) = cx.add_window_view(|_, _| Main);
        let origin = window.update(|window, cx| {
            cx.new(|cx| FileView::diff(dir.path().to_path_buf(), dir.join("edit.txt"), window, cx))
        });
        let weak = origin.downgrade();
        window.update(|window, cx| super::open(origin.clone(), window.window_handle(), cx));
        assert_eq!(window.update(|_, cx| cx.windows().len()), 2);
        drop(origin); // The workspace removed its pane; the main window remains.
        assert!(
            weak.upgrade().is_some(),
            "the window must retain its pencil source"
        );
    }

    #[test]
    fn only_a_diff_in_a_pane_offers_the_window() {
        assert!(offers_window(true, false));
        // Not inside the separate window itself, nor over a plain file.
        assert!(!offers_window(true, true));
        assert!(!offers_window(false, false));
    }
}
