//! The host's active terminal theme, served to the phone client (`web.rs`'s
//! `/api/theme`): resolved the way the app resolves it — the app's
//! `settings.json` choice, then Pi's, then Gentleman-Cute — over the theme
//! folders this machine has, with the embedded Gentle themes as the base so
//! the fallback always resolves. [`vars`] is the base CSS-var roles
//! `crates/server/web/app.css` consumes; derived mixes stay client-side.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use gentle_core::data_dir;
use gentle_core::theme::{
    Source, Theme, by_name, chosen_name, css_roles, example_colors, is_theme_file, parse_colors,
    pick_default, standard_catalog,
};

/// The app's data folder, as `crates/app/src/shared/data_dir.rs` resolves
/// it: the one rule both share, `gentle_core::data_dir::resolve`
/// (`GENTLE_SHELL_GPUI_DATA_DIR` when set, else the system's
/// `<data dir>/gentle-shell-gpui`).
fn app_data_dir() -> Option<PathBuf> {
    data_dir::resolve(
        std::env::var_os(data_dir::OVERRIDE).as_deref(),
        dirs::data_dir(),
    )
}

/// The `theme` choice in the settings file at `path`; every failure
/// (missing file, unreadable, not JSON) is `None`.
fn setting_theme(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    chosen_name(&serde_json::from_str(&text).ok()?)
}

/// Every theme file in `dir` (`*.json`, and for the app's own folder shared
/// `*.gentletheme` files too), sorted by name; unreadable files are skipped.
/// The app's reader, `crates/app/src/shared/themes.rs`, minus its backdrop:
/// the parse and the sort are `gentle_core::theme`'s ([`parse_colors`],
/// [`by_name`]).
fn read_theme_dir(dir: &Path, source: Source) -> Vec<Theme> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    by_name(
        entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| is_theme_file(path, source))
            .filter_map(|path| {
                let text = std::fs::read_to_string(&path).ok()?;
                parse_colors(&text, source, Some(&path))
            })
            .collect(),
    )
}

/// The installed `gentle-pi`'s root, and when a failure was last tried.
/// Finding the launcher can spawn a login shell (as the app's
/// `themes::init` does off the main thread), so it is never read per
/// request.
static GENTLE_ROOT: Mutex<Option<(Instant, Option<PathBuf>)>> = Mutex::new(None);

/// How long a failed root resolve waits before it is tried again:
/// successes cache forever, and failures retry after this cooldown, so a
/// transient resolve failure or a late gentle-pi install heals without a
/// server restart, while an absent install is not probed on every request;
/// 60s balances those.
const ROOT_RETRY: Duration = Duration::from_secs(60);

/// The root at `now`: the cache's when it holds one — a success forever, a
/// failure within [`ROOT_RETRY`] of when it was tried — else what `read`
/// says, which restarts the cooldown when it fails again.
fn gentle_root_at(now: Instant, read: impl FnOnce() -> Option<PathBuf>) -> Option<PathBuf> {
    let mut cache = GENTLE_ROOT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, root)) = cache.as_ref()
        && (root.is_some() || now.saturating_duration_since(*at) < ROOT_RETRY)
    {
        return root.clone();
    }
    let root = read();
    *cache = Some((now, root.clone()));
    root
}

/// The active theme, with every path injected so tests use temp dirs: the
/// app's persisted choice, then Pi's, over the installed Gentle themes, the
/// user's themes and the popular schemes. The embedded Gentle themes are
/// the catalog's base, so Gentleman-Cute always exists to fall back to.
fn resolve(app_dir: Option<&Path>, agent: &Path, gentle_root: Option<&Path>) -> Theme {
    let persisted = app_dir.and_then(|dir| setting_theme(&dir.join("settings.json")));
    let pi = setting_theme(&agent.join("settings.json"));
    let gentle = gentle_root
        .map(|root| read_theme_dir(&root.join("themes"), Source::Gentle))
        .unwrap_or_default();
    let mut user = read_theme_dir(&agent.join("themes"), Source::Pi);
    if let Some(dir) = app_dir {
        user.extend(read_theme_dir(&dir.join("themes"), Source::App));
    }
    let catalog = standard_catalog(gentle, user, example_colors());
    catalog[pick_default(&catalog, persisted.as_deref(), pi.as_deref())].clone()
}

/// The host's active theme for the phone client.
pub fn active() -> Theme {
    let root = gentle_root_at(Instant::now(), || {
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
        pi_rpc::resolve_backend(&home)
            .ok()
            .and_then(|spec| pi_rpc::gentle_pi_root(&spec))
    });
    resolve(
        app_data_dir().as_deref(),
        &pi_rpc::resolve_homes().agent,
        root.as_deref(),
    )
}

/// The active theme as the phone's base CSS-var roles: `name`, `light` (which
/// way the client mixes) and the nine roles `app.css` consumes, as
/// lowercase `#rrggbb`.
pub fn vars() -> serde_json::Value {
    vars_of(&active())
}

fn vars_of(theme: &Theme) -> serde_json::Value {
    let hex = |color: u32| format!("#{color:06x}");
    let vars = css_roles(theme)
        .into_iter()
        .map(|(name, color)| (name.to_string(), serde_json::json!(hex(color))))
        .collect::<serde_json::Map<String, serde_json::Value>>();
    serde_json::json!({
        "name": theme.name.clone(),
        "light": theme.light,
        "vars": vars,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gentle_core::theme::embedded_gentle;
    use serde_json::json;

    fn scratch(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "gentle-server-theme-{name}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn choose(dir: &Path, theme: &str) {
        std::fs::write(
            dir.join("settings.json"),
            json!({"theme": theme}).to_string(),
        )
        .unwrap();
    }

    fn theme_dir(dir: &Path) -> PathBuf {
        let dir = dir.join("themes");
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_app_settings_choice_beats_pi_s() {
        let (app, agent) = (scratch("app-first"), scratch("app-first-pi"));
        choose(&app, "Nord");
        choose(&agent, "Dracula");
        assert_eq!(resolve(Some(&app), &agent, None).name, "Nord");
        let _ = std::fs::remove_dir_all(app);
        let _ = std::fs::remove_dir_all(agent);
    }

    #[test]
    fn an_unknown_name_falls_back_to_gentleman_cute() {
        let (app, agent) = (scratch("unknown"), scratch("unknown-pi"));
        choose(&app, "Gone");
        choose(&agent, "Also Gone");
        let theme = resolve(Some(&app), &agent, None);
        assert_eq!(theme.name, "Gentleman-Cute");
        assert_eq!((theme.bg, theme.accent), (0x060407, 0xf095c8));
        let _ = std::fs::remove_dir_all(app);
        let _ = std::fs::remove_dir_all(agent);
    }

    #[test]
    fn corrupt_settings_fall_through_to_pi_then_the_default() {
        let (app, agent) = (scratch("corrupt"), scratch("corrupt-pi"));
        std::fs::write(app.join("settings.json"), "{ oops").unwrap();
        choose(&agent, "Dracula");
        assert_eq!(resolve(Some(&app), &agent, None).name, "Dracula");
        std::fs::write(agent.join("settings.json"), "[").unwrap();
        assert_eq!(resolve(Some(&app), &agent, None).name, "Gentleman-Cute");
        let _ = std::fs::remove_dir_all(app);
        let _ = std::fs::remove_dir_all(agent);
    }

    #[test]
    fn a_user_theme_resolves_and_shared_files_belong_to_the_app_folder() {
        let (app, agent) = (scratch("user"), scratch("user-pi"));
        let pi_themes = theme_dir(&agent);
        std::fs::write(
            pi_themes.join("mine.json"),
            r##"{"name":"Mine","vars":{"bg":"#102030"},"colors":{"text":"#eef"}}"##,
        )
        .unwrap();
        choose(&app, "Mine");
        let mine = resolve(Some(&app), &agent, None);
        assert_eq!(
            (mine.name.as_str(), mine.bg, mine.fg),
            ("Mine", 0x102030, 0xeeeeff)
        );

        // A shared .gentletheme file: ignored in Pi's folder, read in the app's.
        let shared = r##"{"name":"Shared","vars":{"bg":"#010203"},"colors":{"text":"#dde"}}"##;
        std::fs::write(pi_themes.join("shared.gentletheme"), shared).unwrap();
        choose(&app, "Shared");
        assert_eq!(resolve(Some(&app), &agent, None).name, "Gentleman-Cute");
        let app_themes = theme_dir(&app);
        std::fs::write(app_themes.join("shared.gentletheme"), shared).unwrap();
        let shared = resolve(Some(&app), &agent, None);
        assert_eq!(
            (shared.name.as_str(), shared.bg, shared.fg),
            ("Shared", 0x010203, 0xddddee)
        );
        let _ = std::fs::remove_dir_all(app);
        let _ = std::fs::remove_dir_all(agent);
    }

    #[test]
    fn vars_is_the_exact_css_roles_with_lowercase_hex() {
        let (app, agent) = (scratch("vars"), scratch("vars-pi"));
        // The whole mapping, pinned on Gentleman-Cute's own colors: the
        // nine roles of `css_roles`, in its order, as lowercase #rrggbb.
        let cute = resolve(Some(&app), &agent, None);
        assert_eq!(cute.name, "Gentleman-Cute");
        let pinned = [
            "#060407", "#f6eff3", "#a78e9b", "#f095c8", "#2a1523", "#f2b86d", "#b4e7c7", "#a9c7ee",
            "#ff718f",
        ];
        let value = vars_of(&cute);
        assert_eq!(value["name"], "Gentleman-Cute");
        assert_eq!(value["light"], false);
        let vars = value["vars"].as_object().unwrap();
        assert_eq!(vars.len(), pinned.len());
        for ((role, color), hex) in css_roles(&cute).into_iter().zip(pinned) {
            assert_eq!(format!("#{color:06x}"), hex, "css_roles pins {role}");
            assert_eq!(vars[role], hex, "{role} diverges from Gentleman-Cute");
        }
        // A light theme: GitHub Light, a shipped scheme.
        choose(&app, "GitHub Light");
        let light = resolve(Some(&app), &agent, None);
        assert_eq!(
            (
                light.name.as_str(),
                light.light,
                light.bg,
                light.fg,
                light.accent
            ),
            ("GitHub Light", true, 0xffffff, 0x1f2328, 0x0969da)
        );
        let value = vars_of(&light);
        assert_eq!(value["name"], "GitHub Light");
        assert_eq!(value["light"], true);
        let vars = value["vars"].as_object().unwrap();
        assert_eq!(vars.len(), 9);
        for (role, color) in css_roles(&light) {
            let hex = vars[role]
                .as_str()
                .unwrap_or_else(|| panic!("{role}: {vars:?}"));
            let digits = hex.strip_prefix('#').unwrap_or_default();
            assert!(
                hex.len() == 7
                    && digits.len() == 6
                    && digits
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
                "{role}: {hex} is not lowercase #rrggbb"
            );
            assert_eq!(hex, format!("#{color:06x}"), "{role}");
        }
        let _ = std::fs::remove_dir_all(app);
        let _ = std::fs::remove_dir_all(agent);
    }

    #[test]
    fn a_choice_naming_an_example_theme_resolves_to_it() {
        let (app, agent) = (scratch("example"), scratch("example-pi"));
        choose(&app, "Aurora");
        let theme = resolve(Some(&app), &agent, None);
        assert_eq!(theme.name, "Aurora");
        assert_eq!(theme.bg, 0x070a14);
        assert_ne!(
            (theme.name.as_str(), theme.bg),
            ("Gentleman-Cute", 0x060407)
        );
        let _ = std::fs::remove_dir_all(app);
        let _ = std::fs::remove_dir_all(agent);
    }

    #[test]
    fn no_settings_anywhere_resolves_gentleman_cute() {
        let (app, agent) = (scratch("none"), scratch("none-pi"));
        assert_eq!(resolve(Some(&app), &agent, None).name, "Gentleman-Cute");
        assert_eq!(resolve(None, &agent, None).name, "Gentleman-Cute");
        let _ = std::fs::remove_dir_all(app);
        let _ = std::fs::remove_dir_all(agent);
    }

    /// The static fallback palette in `app.css` is Gentleman-Cute's own
    /// colors: the nine base vars the phone keeps when the theme endpoint
    /// can't be reached (or fails) must equal the embedded theme's roles,
    /// so a theme edit can't silently diverge from the fallback the client
    /// ships. The name-to-role mapping itself is `css_roles`'s, in core.
    #[test]
    fn the_css_fallback_palette_is_embedded_gentleman_cute() {
        let css = include_str!("../web/app.css");
        let cute = embedded_gentle::<()>()
            .into_iter()
            .find(|theme| theme.name == "Gentleman-Cute")
            .expect("Gentleman-Cute is embedded");
        let var = |name: &str| {
            let value = css
                .lines()
                .find_map(|line| line.trim().strip_prefix(&format!("--{name}:")))
                .unwrap_or_else(|| panic!("app.css has no --{name}"));
            let hex = value.trim().trim_end_matches(';').trim();
            let digits = hex.strip_prefix('#').unwrap_or(hex);
            u32::from_str_radix(digits, 16)
                .unwrap_or_else(|error| panic!("--{name} is {hex}, not a hex color: {error}"))
        };
        for (name, color) in css_roles(&cute) {
            assert_eq!(var(name), color, "--{name} diverges from Gentleman-Cute");
        }
    }

    /// The `gentle_root_at` tests share the `GENTLE_ROOT` cache; one at a
    /// time, each from an empty one.
    static ROOT_TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn a_failed_root_read_is_retried_after_the_cooldown() {
        let _guard = ROOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        *GENTLE_ROOT.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let start = std::time::Instant::now();
        let reads = std::cell::Cell::new(0);
        let read = || {
            reads.set(reads.get() + 1);
            None
        };
        assert_eq!(gentle_root_at(start, read), None);
        assert_eq!(reads.get(), 1);
        // Within the cooldown the failure is kept, without reading again.
        let soon = start + ROOT_RETRY - std::time::Duration::from_secs(1);
        assert_eq!(gentle_root_at(soon, read), None);
        assert_eq!(reads.get(), 1);
        // After it, the read runs again.
        let later = start + ROOT_RETRY;
        assert_eq!(gentle_root_at(later, read), None);
        assert_eq!(reads.get(), 2);
    }

    #[test]
    fn a_successful_root_read_is_read_once_and_cached() {
        let _guard = ROOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        *GENTLE_ROOT.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let start = std::time::Instant::now();
        let reads = std::cell::Cell::new(0);
        let read = || {
            reads.set(reads.get() + 1);
            Some(PathBuf::from("/gentle-pi"))
        };
        assert_eq!(
            gentle_root_at(start, read),
            Some(PathBuf::from("/gentle-pi"))
        );
        assert_eq!(reads.get(), 1);
        // However late, the cached root answers; the read never runs again.
        let late = start + ROOT_RETRY * 10;
        assert_eq!(
            gentle_root_at(late, || None),
            Some(PathBuf::from("/gentle-pi"))
        );
        assert_eq!(reads.get(), 1);
    }
}
