//! The menu over a file link in the pane (S12): its entries for a file and
//! for a folder, named for the system it runs on.

use gpui_kit::App;
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;

use crate::shared::language;

/// The systems the menu names its reveal entry for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum System {
    Macos,
    Windows,
    Linux,
}

impl System {
    /// The one the app runs on.
    pub(super) fn here() -> Self {
        if cfg!(target_os = "macos") {
            Self::Macos
        } else if cfg!(target_os = "windows") {
            Self::Windows
        } else {
            Self::Linux
        }
    }

    /// The catalog key of the reveal entry, as the file tree names it.
    fn reveal_key(self) -> &'static str {
        match self {
            Self::Macos => "files.tree.reveal_finder",
            Self::Windows => "files.tree.reveal_explorer",
            Self::Linux => "files.tree.reveal_manager",
        }
    }
}

/// What choosing an entry of the menu does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Choice {
    /// A file in the app's viewer, at its line.
    Viewer,
    /// The path in the system's own opener.
    System,
    /// The path in the file manager, selected.
    Reveal,
}

impl Choice {
    /// The catalog key of the entry on `system`.
    pub(super) fn key(self, system: System) -> &'static str {
        match self {
            Self::Viewer => "terminal.link_menu.open",
            Self::System => "terminal.link_menu.open_with",
            Self::Reveal => system.reveal_key(),
        }
    }

    pub(super) fn icon(self) -> Icon {
        Icon::new(match self {
            Self::Viewer => IconName::File,
            Self::System => IconName::ArrowUpRight,
            Self::Reveal => IconName::FolderInput,
        })
    }
}

/// The entries of the menu, in order. A folder has nothing to show in the
/// viewer, so the other two only.
pub(super) fn choices(dir: bool) -> &'static [Choice] {
    if dir {
        &[Choice::System, Choice::Reveal]
    } else {
        &[Choice::Viewer, Choice::System, Choice::Reveal]
    }
}

/// The text of the entries, in [`choices`]' order, as the menu draws them
/// for `system`.
pub(super) fn labels(dir: bool, system: System, cx: &App) -> Vec<String> {
    choices(dir)
        .iter()
        .map(|choice| language::text(cx, choice.key(system)))
        .collect()
}

#[cfg(test)]
mod tests {
    use gpui_kit::TestAppContext;

    use super::{System, labels};

    /// S12: each system's menu, from one machine: a file's three entries and
    /// a folder's two, with the file manager's own reveal text, in English
    /// and in Spanish.
    #[gpui::test]
    fn the_link_menu_names_its_entries_for_each_system(cx: &mut TestAppContext) {
        let english = |dir: bool, system: System| {
            cx.update(|cx| crate::shared::language::use_for_test("en", cx));
            cx.update(|cx| labels(dir, system, cx))
        };
        assert_eq!(
            english(false, System::Macos),
            ["Open file", "Open with default app", "Reveal in Finder"]
        );
        assert_eq!(
            english(false, System::Windows),
            [
                "Open file",
                "Open with default app",
                "Reveal in File Explorer"
            ]
        );
        assert_eq!(
            english(false, System::Linux),
            [
                "Open file",
                "Open with default app",
                "Reveal in File Manager"
            ]
        );
        assert_eq!(
            english(true, System::Macos),
            ["Open with default app", "Reveal in Finder"]
        );
        assert_eq!(
            english(true, System::Windows),
            ["Open with default app", "Reveal in File Explorer"]
        );
        assert_eq!(
            english(true, System::Linux),
            ["Open with default app", "Reveal in File Manager"]
        );

        let spanish = |dir: bool, system: System| {
            cx.update(|cx| crate::shared::language::use_for_test("es", cx));
            cx.update(|cx| labels(dir, system, cx))
        };
        assert_eq!(
            spanish(false, System::Macos),
            [
                "Abrir archivo",
                "Abrir con la app predeterminada",
                "Mostrar en el Finder"
            ]
        );
        assert_eq!(
            spanish(false, System::Windows),
            [
                "Abrir archivo",
                "Abrir con la app predeterminada",
                "Mostrar en el Explorador de archivos"
            ]
        );
        assert_eq!(
            spanish(false, System::Linux),
            [
                "Abrir archivo",
                "Abrir con la app predeterminada",
                "Mostrar en el gestor de archivos"
            ]
        );
        assert_eq!(
            spanish(true, System::Macos),
            ["Abrir con la app predeterminada", "Mostrar en el Finder"]
        );
        assert_eq!(
            spanish(true, System::Windows),
            [
                "Abrir con la app predeterminada",
                "Mostrar en el Explorador de archivos"
            ]
        );
        assert_eq!(
            spanish(true, System::Linux),
            [
                "Abrir con la app predeterminada",
                "Mostrar en el gestor de archivos"
            ]
        );
    }
}
