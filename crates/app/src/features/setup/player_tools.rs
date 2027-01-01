//! The tools of ♪'s built-in and external players, on the computer the app runs on (never in
//! the backend agents run in): mpv, installed by the system's package
//! manager, and yt-dlp, the official release binary in the app's toolchain.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use gentle_core::player_tools::{
    Button, Found, Installer, MpvInstall, Offer, PlayerTool, buttons, mpv_install, offer,
    tool_version,
};

use super::probe::{Answer, DEADLINE, FIRST_RUN, ask, output_of, parse_version, run_logged};
use super::{
    Fix, Log, Status, Words, apply_toolchain_path, extras, fetch, refresh_paths, toolchain_dir,
};

const MPV_PAGE: &str = "https://mpv.io/installation/";

/// What was found of one tool.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolStatus {
    pub tool: PlayerTool,
    /// `Ok` says the tool and its version.
    pub status: Status,
    /// How to install it; `Fix::None` for a copy that runs.
    pub fix: Fix,
    pub path: Option<PathBuf>,
    /// The copy is the app's own, so it can be updated ([`install`]) and
    /// removed ([`remove_ytdlp`]).
    pub app_owned: bool,
}

impl ToolStatus {
    /// What its row offers.
    pub fn buttons(&self) -> Vec<Button> {
        let found = self.path.is_some().then_some(Found {
            app_owned: self.app_owned,
            runs: matches!(self.status, Status::Ok(_)),
        });
        let installer = match self.fix {
            Fix::Terminal(_) => Installer::Command,
            Fix::Page(_) => Installer::Page,
            _ => Installer::Unattended,
        };
        buttons(found, installer)
    }
}

/// The oldest Node the built-in player runs on.
const PLAYER_NODE: (u64, u64, u64) = (22, 0, 0);

/// Blocking: the Node the built-in player runs on: the app's own, else the
/// one it runs Gentle Shell with (a self-contained or gentle-ai managed
/// install's, else the first new enough on the PATH).
pub fn node() -> Option<PathBuf> {
    apply_toolchain_path();
    let app = toolchain_dir().map(|toolchain| {
        super::prefix_bin(&toolchain.join("node"), cfg!(windows)).join(if cfg!(windows) {
            "node.exe"
        } else {
            "node"
        })
    });
    let here = std::env::temp_dir();
    first_node(
        app.filter(|path| path.is_file()),
        || {
            let spec = pi_rpc::resolve_backend(&here).ok()?;
            Some(spec.bundled?.node)
        },
        || {
            // The first first: looking it up reads the login PATH again when
            // there is none. The app's own can be that one, so then all.
            let first = pi_rpc::resolve_node(&here).ok();
            first.into_iter().chain(nodes_on(&pi_rpc::child_path()))
        },
        |path| output_of(path, &["--version"]),
    )
}

/// Every `node` on the search PATH `path`, in its order.
fn nodes_on(path: &OsStr) -> Vec<PathBuf> {
    let name = if cfg!(windows) { "node.exe" } else { "node" };
    std::env::split_paths(path)
        .map(|dir| dir.join(name))
        .filter(|node| node.is_file())
        .collect()
}

/// The first Node new enough for the player: the app's own, then the one of
/// the install the app runs Gentle Shell with, then the PATH's.
fn first_node<I: IntoIterator<Item = PathBuf>>(
    app: Option<PathBuf>,
    shell_install: impl FnOnce() -> Option<PathBuf>,
    on_path: impl FnOnce() -> I,
    version: impl Fn(&Path) -> Option<String>,
) -> Option<PathBuf> {
    // Looked for only when the ones before don't do.
    app.into_iter()
        .chain(std::iter::once_with(shell_install).flatten())
        .chain(std::iter::once_with(on_path).flatten())
        .find(|path| {
            version(path)
                .and_then(|version| parse_version(&version))
                .is_some_and(|version| version >= PLAYER_NODE)
        })
}

/// Blocking: download the app's own Node and see that it answers, as the
/// setup checklist does.
pub fn install_node(log: &Log, words: &Words) -> Result<(), String> {
    super::install(super::CheckId::Node, log, words)
}

/// mpv itself: on Windows a `PATH` search finds the `mpv.com` console wrapper
/// first.
pub fn not_the_wrapper(mpv: PathBuf) -> PathBuf {
    let exe = mpv.with_extension("exe");
    let wrapper = mpv
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("com"));
    if wrapper && exe.is_file() { exe } else { mpv }
}

/// Blocking: mpv and yt-dlp on the app's PATH.
pub fn status(words: &Words) -> Vec<ToolStatus> {
    apply_toolchain_path();
    each_tool(|tool| check(tool, DEADLINE, words))
}

/// `look` at every tool at the same time (each probe can take its whole
/// deadline), in display order.
fn each_tool<T: Send>(look: impl Fn(PlayerTool) -> T + Sync) -> Vec<T> {
    let look = &look;
    std::thread::scope(|scope| {
        [PlayerTool::Mpv, PlayerTool::YtDlp]
            .map(|tool| scope.spawn(move || look(tool)))
            .map(|probe| {
                probe
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            })
            .into()
    })
}

/// Where the app keeps its yt-dlp.
pub(super) fn ytdlp_path(toolchain: &Path) -> PathBuf {
    toolchain.join("bin").join(if cfg!(windows) {
        "yt-dlp.exe"
    } else {
        "yt-dlp"
    })
}

/// The copy that runs when the tool is asked for by name, and whether it is
/// the app's: its yt-dlp comes first on the app's PATH.
fn locate(tool: PlayerTool) -> Option<(PathBuf, bool)> {
    let app = (tool == PlayerTool::YtDlp)
        .then(toolchain_dir)
        .flatten()
        .map(|toolchain| ytdlp_path(&toolchain))
        .filter(|path| path.is_file());
    match app {
        Some(path) => Some((path, true)),
        None => pi_rpc::find_program(tool.program()).map(|path| (path, false)),
    }
}

fn check(tool: PlayerTool, deadline: Duration, words: &Words) -> ToolStatus {
    let found = locate(tool);
    let answer = found
        .as_ref()
        .map(|(path, _)| ask(path, &["--version"], deadline));
    judge(tool, found, answer, deadline, install_fix(tool), words)
}

/// `found` is the path and whether it is the app's; `answer` what its
/// `--version` did.
fn judge(
    tool: PlayerTool,
    found: Option<(PathBuf, bool)>,
    answer: Option<Answer>,
    deadline: Duration,
    install: Fix,
    words: &Words,
) -> ToolStatus {
    let Some((path, app_owned)) = found else {
        return ToolStatus {
            tool,
            status: Status::Missing(words.not_installed.clone()),
            fix: install,
            path: None,
            app_owned: false,
        };
    };
    let program = tool.program();
    let (runs, status) = match answer {
        Some(Answer::Exited(true, text)) => (
            true,
            Status::Ok(match tool_version(tool, &text) {
                Some(version) => format!("{program} {version}"),
                None => program.to_string(),
            }),
        ),
        Some(Answer::Late) => (
            false,
            Status::Failed(format!(
                "{} {} {deadline:?}",
                path.display(),
                words.didnt_answer
            )),
        ),
        _ => (
            false,
            Status::Failed(format!("{} {}", path.display(), words.no_run)),
        ),
    };
    let fix = match offer(Some(Found { app_owned, runs })) {
        Offer::Install => install,
        Offer::UpdateOrRemove | Offer::Nothing => Fix::None,
    };
    ToolStatus {
        tool,
        status,
        fix,
        path: Some(path),
        app_owned,
    }
}

fn mpv_how() -> MpvInstall {
    mpv_install(
        std::env::consts::OS,
        extras::winget().is_some(),
        extras::brew().is_some(),
    )
}

fn distro_command() -> String {
    let release = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    extras::linux_install_command("mpv", &release, |m| pi_rpc::find_program(m).is_some())
}

fn mpv_fix(how: MpvInstall, distro_command: impl FnOnce() -> String) -> Fix {
    match how {
        MpvInstall::Winget | MpvInstall::Brew => Fix::Auto,
        MpvInstall::DistroCommand => Fix::Terminal(distro_command()),
        MpvInstall::Page => Fix::Page(MPV_PAGE),
    }
}

fn install_fix(tool: PlayerTool) -> Fix {
    match tool {
        PlayerTool::Mpv => mpv_fix(mpv_how(), distro_command),
        PlayerTool::YtDlp => Fix::Auto,
    }
}

/// Blocking: install `tool` unattended, or update the app's yt-dlp,
/// streaming progress lines to `log`. An mpv that needs the user is an error
/// naming the command; nothing is run for it.
pub fn install(tool: PlayerTool, log: &Log, words: &Words) -> Result<(), String> {
    let result = match tool {
        PlayerTool::YtDlp => {
            // From before the release is looked up until it is in place.
            let _copy = ytdlp_copy();
            fetch::install_ytdlp(log, words)
        }
        PlayerTool::Mpv => match mpv_how() {
            MpvInstall::Winget => extras::winget_install("shinchiro.mpv", "mpv", log, words),
            MpvInstall::Brew => brew_install_mpv(log, words),
            how => {
                return match mpv_fix(how, distro_command) {
                    Fix::Terminal(command) => {
                        Err(format!("mpv: {} — `{command}`", words.not_installed))
                    }
                    Fix::Page(url) => Err(format!("mpv: {} — {url}", words.not_installed)),
                    _ => Err(format!("mpv: {}", words.not_installed)),
                };
            }
        },
    };
    refresh_paths();
    // winget exits non-zero when it's already installed; the probe decides.
    // A new yt-dlp's first run can be slow (an antivirus reading it).
    match check(tool, FIRST_RUN, words).status {
        Status::Ok(found) => {
            // A yt-dlp the user has doesn't make a failed download a success.
            if tool == PlayerTool::YtDlp {
                result?;
            }
            log(format!("{found}."));
            Ok(())
        }
        Status::Missing(why) | Status::Outdated(why) | Status::Failed(why) => {
            result.and(Err(format!("{}: {why}", tool.program())))
        }
    }
}

fn brew_install_mpv(log: &Log, words: &Words) -> Result<(), String> {
    let brew = extras::brew().ok_or_else(|| format!("mpv: {}", words.not_installed))?;
    let mut command = pi_rpc::command(brew);
    command.args(["install", "mpv"]);
    log(format!("{} mpv…", words.installing));
    run_logged(command, "brew install", log, words)
}

/// Held while the app's yt-dlp is installed or removed, so that a removal
/// can't be undone by an install still downloading.
fn ytdlp_copy() -> MutexGuard<'static, ()> {
    static COPY: Mutex<()> = Mutex::new(());
    COPY.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Delete the app's yt-dlp; one installed elsewhere is left alone. mpv has no
/// remove: the app never owns it.
pub fn remove_ytdlp(log: &Log, words: &Words) -> Result<(), String> {
    let toolchain = toolchain_dir().ok_or_else(|| words.no_data_dir.clone())?;
    remove_app_copy(&toolchain, log, words)?;
    refresh_paths();
    Ok(())
}

fn remove_app_copy(toolchain: &Path, log: &Log, words: &Words) -> Result<(), String> {
    let _copy = ytdlp_copy();
    let path = ytdlp_path(toolchain);
    if !path.exists() {
        return Ok(());
    }
    log(format!("{} {}…", words.music_deleting, path.display()));
    std::fs::remove_file(&path)
        .map_err(|e| format!("{} {}: {e}", words.error_delete, path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(app: bool) -> Option<(PathBuf, bool)> {
        Some((PathBuf::from("/bin/yt-dlp"), app))
    }

    fn answer(ok: bool, text: &str) -> Option<Answer> {
        Some(Answer::Exited(ok, text.into()))
    }

    fn look(found: Option<(PathBuf, bool)>, answer: Option<Answer>) -> (Status, Fix, bool) {
        let words = Words::english();
        let status = judge(
            PlayerTool::YtDlp,
            found,
            answer,
            DEADLINE,
            Fix::Auto,
            &words,
        );
        (status.status, status.fix, status.app_owned)
    }

    /// Each `--version` can take the whole deadline: one doesn't wait for the
    /// other.
    #[test]
    fn the_tools_are_probed_at_the_same_time() {
        use std::sync::{Mutex, mpsc};
        let (to_mpv, mpv_hears) = mpsc::channel();
        let (to_ytdlp, ytdlp_hears) = mpsc::channel();
        let (mpv_hears, ytdlp_hears) = (Mutex::new(mpv_hears), Mutex::new(ytdlp_hears));
        let seen = each_tool(|tool| {
            let (other, hears) = match tool {
                PlayerTool::Mpv => (&to_ytdlp, &mpv_hears),
                PlayerTool::YtDlp => (&to_mpv, &ytdlp_hears),
            };
            other.send(()).unwrap();
            let met = hears.lock().unwrap().recv_timeout(Duration::from_secs(2));
            (tool, met.is_ok())
        });
        assert_eq!(seen, [(PlayerTool::Mpv, true), (PlayerTool::YtDlp, true)]);
    }

    #[test]
    fn mpvs_console_wrapper_gives_way_to_mpv() {
        let dir = std::env::temp_dir().join(format!("gs-mpv-wrapper-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (com, exe) = (dir.join("mpv.com"), dir.join("mpv.exe"));
        let alone = not_the_wrapper(com.clone());
        std::fs::write(&exe, "x").unwrap();
        let beside = not_the_wrapper(com.clone());
        let other = not_the_wrapper(dir.join("mpv"));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!((alone, beside, other), (com, exe, dir.join("mpv")));
    }

    /// gentle-ai's managed install has its own Node, not on the PATH.
    #[test]
    fn the_shell_installs_node_is_used_before_downloading_another() {
        let path = |name: &str| Some(PathBuf::from(name));
        let version = |node: &Path| {
            let old = node == Path::new("old");
            Some(if old { "v20.0.0" } else { "v22.19.0" }.to_string())
        };
        let pick = |app, shell, on_path| first_node(app, || shell, || on_path, version);
        assert_eq!(pick(None, path("shell"), None), path("shell"));
        assert_eq!(pick(None, path("shell"), path("system")), path("shell"));
        assert_eq!(pick(path("app"), path("shell"), None), path("app"));
        assert_eq!(
            pick(path("old"), path("old"), path("system")),
            path("system")
        );
        assert_eq!(pick(None, None, path("old")), None);
    }

    #[test]
    fn a_missing_tool_offers_its_install() {
        assert_eq!(
            look(None, None),
            (Status::Missing("Not installed".into()), Fix::Auto, false)
        );
    }

    #[test]
    fn a_running_copy_needs_no_fix_and_says_whose_it_is() {
        for app in [false, true] {
            assert_eq!(
                look(found(app), answer(true, "2026.03.17\n")),
                (Status::Ok("yt-dlp 2026.03.17".into()), Fix::None, app)
            );
        }
        assert_eq!(
            look(found(false), answer(true, "odd output")).0,
            Status::Ok("yt-dlp".into())
        );
    }

    #[test]
    fn a_copy_that_does_not_run_offers_the_install_again() {
        let path = PathBuf::from("/bin/yt-dlp").display().to_string();
        for broken in [answer(false, ""), Some(Answer::NotStarted)] {
            assert_eq!(
                look(found(true), broken),
                (
                    Status::Failed(format!("{path} doesn't run")),
                    Fix::Auto,
                    true
                )
            );
        }
        assert!(matches!(
            look(found(false), Some(Answer::Late)),
            (Status::Failed(why), Fix::Auto, false) if why.contains("didn't answer")
        ));
    }

    #[test]
    fn mpv_is_installed_by_the_system_or_by_hand() {
        let command = || "sudo apt install mpv".to_string();
        assert_eq!(mpv_fix(MpvInstall::Winget, command), Fix::Auto);
        assert_eq!(mpv_fix(MpvInstall::Brew, command), Fix::Auto);
        assert_eq!(
            mpv_fix(MpvInstall::DistroCommand, command),
            Fix::Terminal("sudo apt install mpv".into())
        );
        assert_eq!(
            mpv_fix(MpvInstall::Page, command),
            Fix::Page("https://mpv.io/installation/")
        );
    }

    #[test]
    fn a_row_offers_what_its_status_allows() {
        let row = |status, fix, path: Option<&str>, app_owned| ToolStatus {
            tool: PlayerTool::Mpv,
            status,
            fix,
            path: path.map(PathBuf::from),
            app_owned,
        };
        let missing = || Status::Missing("no".into());
        let ok = || Status::Ok("1".into());
        assert_eq!(
            row(missing(), Fix::Auto, None, false).buttons(),
            [Button::Install]
        );
        assert_eq!(
            row(missing(), Fix::Terminal("x".into()), None, false).buttons(),
            [Button::CopyCommand]
        );
        assert_eq!(
            row(missing(), Fix::Page(MPV_PAGE), None, false).buttons(),
            [Button::OpenPage]
        );
        assert_eq!(row(ok(), Fix::None, Some("p"), false).buttons(), []);
        assert_eq!(
            row(ok(), Fix::None, Some("p"), true).buttons(),
            [Button::Update, Button::Remove]
        );
        let broken = Status::Failed("x".into());
        assert_eq!(
            row(broken, Fix::Auto, Some("p"), true).buttons(),
            [Button::Install, Button::Remove]
        );
    }

    #[test]
    fn removing_deletes_only_the_apps_yt_dlp() {
        let toolchain =
            std::env::temp_dir().join(format!("gs-player-tools-{}", std::process::id()));
        let bin = toolchain.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let exe = if cfg!(windows) {
            "yt-dlp.exe"
        } else {
            "yt-dlp"
        };
        std::fs::write(bin.join(exe), "x").unwrap();
        std::fs::write(bin.join("engram"), "x").unwrap();
        let words = Words::english();
        remove_app_copy(&toolchain, &|_| {}, &words).unwrap();
        let (gone, kept) = (!bin.join(exe).exists(), bin.join("engram").exists());
        // Nothing left to remove is not an error.
        let again = remove_app_copy(&toolchain, &|_| {}, &words);
        std::fs::remove_dir_all(&toolchain).unwrap();
        assert!(gone && kept);
        assert_eq!(again, Ok(()));
    }

    #[test]
    fn a_rejected_node_does_not_hide_a_later_one_on_the_path() {
        let root = std::env::temp_dir().join(format!("gs-nodes-{}", std::process::id()));
        let name = if cfg!(windows) { "node.exe" } else { "node" };
        let nodes = ["old", "system"].map(|dir| {
            std::fs::create_dir_all(root.join(dir)).unwrap();
            let node = root.join(dir).join(name);
            std::fs::write(&node, "x").unwrap();
            node
        });
        let path = std::env::join_paths([root.join("old"), root.join("system")]).unwrap();
        let version = |node: &Path| {
            let old = node == nodes[0];
            Some(if old { "v20.0.0" } else { "v22.19.0" }.to_string())
        };
        let picked = first_node(Some(nodes[0].clone()), || None, || nodes_on(&path), version);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(picked.as_ref(), Some(&nodes[1]));
    }

    #[test]
    fn removing_waits_for_an_install_under_way() {
        let toolchain = std::env::temp_dir().join(format!("gs-ytdlp-lock-{}", std::process::id()));
        let path = ytdlp_path(&toolchain);
        std::fs::create_dir_all(toolchain.join("bin")).unwrap();
        std::fs::write(&path, "x").unwrap();
        let installing = ytdlp_copy();
        let (done, removed) = std::sync::mpsc::channel();
        let there = toolchain.clone();
        let removal = std::thread::spawn(move || {
            let words = Words::english();
            done.send(remove_app_copy(&there, &|_| {}, &words)).unwrap();
        });
        let early = removed.recv_timeout(Duration::from_millis(500)).ok();
        let kept = path.exists();
        drop(installing);
        removal.join().unwrap();
        let gone = !path.exists();
        std::fs::remove_dir_all(&toolchain).unwrap();
        assert_eq!((early, kept, gone), (None, true, true));
    }

    /// yt-dlp's `SHA2-256SUMS` names binaries that prefix one another.
    #[test]
    fn the_download_is_checked_against_its_own_line_of_the_sums() {
        let (a, b) = ("a".repeat(64), "b".repeat(64));
        let sums =
            format!("{a}  yt-dlp\n{a}  yt-dlp_linux_aarch64\n{b}  yt-dlp_linux\n{a}  yt-dlp.exe\n");
        let words = Words::english();
        let check =
            |name: &str, digest: &str| super::super::fetch::verify(name, digest, &sums, &words);
        assert!(check("yt-dlp_linux", &b).is_ok());
        assert!(check("yt-dlp_linux", &a).is_err());
        assert!(check("yt-dlp_macos", &a).is_err());
    }
}
