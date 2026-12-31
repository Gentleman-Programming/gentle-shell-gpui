//! Pure decisions for the external ♪ player's tools: mpv, which the system's
//! package manager installs, and yt-dlp, the official release binary the app
//! downloads into its own toolchain.

/// A tool the external player runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PlayerTool {
    Mpv,
    YtDlp,
}

impl PlayerTool {
    /// The program's name on the PATH.
    pub fn program(self) -> &'static str {
        match self {
            PlayerTool::Mpv => "mpv",
            PlayerTool::YtDlp => "yt-dlp",
        }
    }
}

/// The file a yt-dlp release publishes its digests in.
pub const YTDLP_SUMS: &str = "SHA2-256SUMS";

/// yt-dlp's standalone release binary for `(os, arch)` as `std::env::consts`
/// names them.
pub fn ytdlp_asset(os: &str, arch: &str) -> Option<&'static str> {
    Some(match (os, arch) {
        ("windows", "x86_64") => "yt-dlp.exe",
        ("windows", "aarch64") => "yt-dlp_arm64.exe",
        // One universal binary.
        ("macos", "x86_64" | "aarch64") => "yt-dlp_macos",
        ("linux", "x86_64") => "yt-dlp_linux",
        ("linux", "aarch64") => "yt-dlp_linux_aarch64",
        _ => return None,
    })
}

/// The version in `<tool> --version`'s output.
pub fn tool_version(tool: PlayerTool, output: &str) -> Option<String> {
    let mut words = output.lines().next()?.split_whitespace();
    // yt-dlp prints the version alone, mpv `mpv v0.40.0 Copyright …`.
    if tool == PlayerTool::Mpv && words.next() != Some("mpv") {
        return None;
    }
    let word = words.next()?;
    let version = word.strip_prefix('v').unwrap_or(word);
    version
        .starts_with(|c: char| c.is_ascii_digit())
        .then(|| version.to_string())
}

/// The copy of a tool that was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Found {
    /// The app downloaded it, so it may update and delete it.
    pub app_owned: bool,
    /// It answered `--version`.
    pub runs: bool,
}

/// What to offer for a tool.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Offer {
    Install,
    UpdateOrRemove,
    Nothing,
}

/// A copy that runs and isn't the app's is left alone, so the app never
/// puts its own in front of it unasked.
pub fn offer(found: Option<Found>) -> Offer {
    match found {
        None | Some(Found { runs: false, .. }) => Offer::Install,
        Some(Found {
            app_owned: true, ..
        }) => Offer::UpdateOrRemove,
        Some(_) => Offer::Nothing,
    }
}

/// How a tool that isn't there gets installed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Installer {
    /// The app does it.
    Unattended,
    /// The user runs a command.
    Command,
    /// The user follows the tool's installation page.
    Page,
}

/// A button on a tool's row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Install,
    CopyCommand,
    OpenPage,
    Update,
    Remove,
}

/// The buttons for a tool, in the order they are drawn.
pub fn buttons(found: Option<Found>, installer: Installer) -> Vec<Button> {
    let mut buttons = match offer(found) {
        Offer::Install => vec![match installer {
            Installer::Unattended => Button::Install,
            Installer::Command => Button::CopyCommand,
            Installer::Page => Button::OpenPage,
        }],
        Offer::UpdateOrRemove => vec![Button::Update, Button::Remove],
        Offer::Nothing => Vec::new(),
    };
    // A broken copy of the app's still comes first on the PATH.
    if found.is_some_and(|copy| copy.app_owned && !copy.runs) {
        buttons.push(Button::Remove);
    }
    buttons
}

/// How mpv gets installed on a system.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MpvInstall {
    Winget,
    Brew,
    /// The distro's package manager: a command shown to the user, never run.
    DistroCommand,
    /// No package manager the app can use: mpv's installation page.
    Page,
}

/// `os` as `std::env::consts::OS` names it.
pub fn mpv_install(os: &str, has_winget: bool, has_brew: bool) -> MpvInstall {
    match os {
        "windows" if has_winget => MpvInstall::Winget,
        "macos" if has_brew => MpvInstall::Brew,
        "windows" | "macos" => MpvInstall::Page,
        _ => MpvInstall::DistroCommand,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_on_the_path() {
        assert_eq!(PlayerTool::Mpv.program(), "mpv");
        assert_eq!(PlayerTool::YtDlp.program(), "yt-dlp");
    }

    #[test]
    fn ytdlp_assets_per_platform() {
        for (os, arch, name) in [
            ("windows", "x86_64", "yt-dlp.exe"),
            ("windows", "aarch64", "yt-dlp_arm64.exe"),
            ("macos", "x86_64", "yt-dlp_macos"),
            ("macos", "aarch64", "yt-dlp_macos"),
            ("linux", "x86_64", "yt-dlp_linux"),
            ("linux", "aarch64", "yt-dlp_linux_aarch64"),
        ] {
            assert_eq!(ytdlp_asset(os, arch), Some(name), "{os} {arch}");
        }
        assert_eq!(ytdlp_asset("linux", "arm"), None);
        assert_eq!(ytdlp_asset("freebsd", "x86_64"), None);
    }

    #[test]
    fn versions_from_each_tool() {
        let version = |tool, text| tool_version(tool, text);
        assert_eq!(
            version(PlayerTool::YtDlp, "2026.03.17\r\n").as_deref(),
            Some("2026.03.17")
        );
        assert_eq!(
            version(
                PlayerTool::Mpv,
                "mpv v0.40.0-605-g1234 Copyright © 2000-2025 mpv\n built on x\n"
            )
            .as_deref(),
            Some("0.40.0-605-g1234")
        );
        assert_eq!(
            version(PlayerTool::Mpv, "mpv 0.37.0 Copyright").as_deref(),
            Some("0.37.0")
        );
        assert_eq!(version(PlayerTool::YtDlp, "Traceback:"), None);
        assert_eq!(version(PlayerTool::Mpv, "something else 1.0"), None);
        assert_eq!(version(PlayerTool::Mpv, ""), None);
    }

    #[test]
    fn offers_per_found_copy() {
        let found = |app_owned, runs| Some(Found { app_owned, runs });
        assert_eq!(offer(None), Offer::Install);
        assert_eq!(offer(found(false, false)), Offer::Install);
        assert_eq!(offer(found(true, false)), Offer::Install);
        assert_eq!(offer(found(true, true)), Offer::UpdateOrRemove);
        assert_eq!(offer(found(false, true)), Offer::Nothing);
    }

    #[test]
    fn buttons_per_copy_and_installer() {
        use Button::*;
        let found = |app_owned, runs| Some(Found { app_owned, runs });
        for (installer, install) in [
            (Installer::Unattended, Install),
            (Installer::Command, CopyCommand),
            (Installer::Page, OpenPage),
        ] {
            assert_eq!(buttons(None, installer), [install]);
            assert_eq!(buttons(found(false, false), installer), [install]);
            // A broken app copy comes first on the PATH, so it can go.
            assert_eq!(buttons(found(true, false), installer), [install, Remove]);
            assert_eq!(buttons(found(true, true), installer), [Update, Remove]);
            assert_eq!(buttons(found(false, true), installer), []);
        }
    }

    #[test]
    fn mpv_install_per_system() {
        use MpvInstall::*;
        assert_eq!(mpv_install("windows", true, false), Winget);
        assert_eq!(mpv_install("windows", false, true), Page);
        assert_eq!(mpv_install("macos", false, true), Brew);
        assert_eq!(mpv_install("macos", true, false), Page);
        assert_eq!(mpv_install("linux", true, true), DistroCommand);
    }
}
