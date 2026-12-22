//! Gentle Shell's own update status (`get_update_status`), for the
//! Configuration screen when the active agent tab's Shell advertises it:
//! Gentle Shell's release (as the same offer the npm path makes), Pi, and
//! Pi's packages. The npm registry path stays the answer for every other
//! Shell.

use gentle_core::version::offer_for;
use gpui_kit::App;
use pi_rpc::desktop_rpc::{
    PackageKind, PackageUpdate, PackageUpdateState, ShellChannel, ShellUpdate, UpdateState,
    UpdateStatus,
};

use super::UpdateOffer;
use crate::shared::language;

/// The text the status rows are made of: they are pure, and the screen that
/// draws them resolves these where it holds a context.
pub struct Words {
    channel: String,
    gentle_shell: String,
    update_command: String,
    pi: String,
    last_checked: String,
    channel_managed: String,
    channel_release: String,
    channel_main: String,
    channel_bundled: String,
    channel_unknown: String,
    updated_by_gentle_ai: String,
    channel_app: String,
    comes_with_app: String,
    newer_commit: String,
    on_main: String,
    available: String,
    update_available: String,
    up_to_date: String,
    newer_version: String,
    you_have: String,
    run: String,
    pi_only_bundled: String,
    offline: String,
    not_checked_yet: String,
    couldnt_check: String,
    update: String,
    pinned: String,
    not_checked: String,
    no_package_list: String,
    no_package_updates: String,
}

impl Words {
    pub fn read(cx: &App) -> Self {
        Self {
            channel: language::text(cx, "updates.status.channel"),
            gentle_shell: language::text(cx, "updates.status.gentle_shell"),
            update_command: language::text(cx, "updates.status.update_command"),
            pi: language::text(cx, "updates.status.pi"),
            last_checked: language::text(cx, "updates.status.last_checked"),
            channel_managed: language::text(cx, "updates.status.channel_managed"),
            channel_release: language::text(cx, "updates.status.channel_release"),
            channel_main: language::text(cx, "updates.status.channel_main"),
            channel_bundled: language::text(cx, "updates.status.channel_bundled"),
            channel_unknown: language::text(cx, "updates.status.channel_unknown"),
            updated_by_gentle_ai: language::text(cx, "updates.status.updated_by_gentle_ai"),
            channel_app: language::text(cx, "updates.status.channel_app"),
            comes_with_app: language::text(cx, "updates.status.comes_with_app"),
            newer_commit: language::text(cx, "updates.status.newer_commit"),
            on_main: language::text(cx, "updates.status.on_main"),
            available: language::text(cx, "updates.status.available"),
            update_available: language::text(cx, "updates.status.update_available"),
            up_to_date: language::text(cx, "updates.status.up_to_date"),
            newer_version: language::text(cx, "updates.status.newer_version"),
            you_have: language::text(cx, "updates.status.you_have"),
            run: language::text(cx, "updates.status.run"),
            pi_only_bundled: language::text(cx, "updates.status.pi_only_bundled"),
            offline: language::text(cx, "updates.status.offline"),
            not_checked_yet: language::text(cx, "updates.status.not_checked_yet"),
            couldnt_check: language::text(cx, "updates.status.couldnt_check"),
            update: language::text(cx, "updates.status.update"),
            pinned: language::text(cx, "updates.status.pinned"),
            not_checked: language::text(cx, "updates.status.not_checked"),
            no_package_list: language::text(cx, "updates.status.no_package_list"),
            no_package_updates: language::text(cx, "updates.status.no_package_updates"),
        }
    }

    /// The words in English, as the catalog ships them: the rows are exercised
    /// without an `&App` to read the interface language from.
    #[cfg(test)]
    fn english() -> Self {
        let catalog = gentle_core::locale::Catalog::builtin();
        let text = |key: &'static str| catalog.text("en", key).to_string();
        Self {
            channel: text("updates.status.channel"),
            gentle_shell: text("updates.status.gentle_shell"),
            update_command: text("updates.status.update_command"),
            pi: text("updates.status.pi"),
            last_checked: text("updates.status.last_checked"),
            channel_managed: text("updates.status.channel_managed"),
            channel_release: text("updates.status.channel_release"),
            channel_main: text("updates.status.channel_main"),
            channel_bundled: text("updates.status.channel_bundled"),
            channel_unknown: text("updates.status.channel_unknown"),
            updated_by_gentle_ai: text("updates.status.updated_by_gentle_ai"),
            channel_app: text("updates.status.channel_app"),
            comes_with_app: text("updates.status.comes_with_app"),
            newer_commit: text("updates.status.newer_commit"),
            on_main: text("updates.status.on_main"),
            available: text("updates.status.available"),
            update_available: text("updates.status.update_available"),
            up_to_date: text("updates.status.up_to_date"),
            newer_version: text("updates.status.newer_version"),
            you_have: text("updates.status.you_have"),
            run: text("updates.status.run"),
            pi_only_bundled: text("updates.status.pi_only_bundled"),
            offline: text("updates.status.offline"),
            not_checked_yet: text("updates.status.not_checked_yet"),
            couldnt_check: text("updates.status.couldnt_check"),
            update: text("updates.status.update"),
            pinned: text("updates.status.pinned"),
            not_checked: text("updates.status.not_checked"),
            no_package_list: text("updates.status.no_package_list"),
            no_package_updates: text("updates.status.no_package_updates"),
        }
    }
}

/// Who updates the Gentle Shell the active tab runs, as the app's own
/// launcher check sees it (the Shell's `channel` can still say gentle-ai).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Updater {
    /// Its own launcher (`gentle-shell upgrade`, `gentle-shell update`).
    #[default]
    Itself,
    /// gentle-ai's managed install: gentle-ai updates it.
    GentleAi,
    /// The Gentle Shell shipped inside the app: the app's update replaces it.
    App,
}

impl Updater {
    /// From the launcher probe: `managed` by gentle-ai, `embedded` in the app.
    pub fn of(managed: bool, embedded: bool) -> Self {
        if embedded {
            Self::App
        } else if managed {
            Self::GentleAi
        } else {
            Self::Itself
        }
    }
}

/// The "Gentle Shell X is available" offer from Gentle Shell's answer: only
/// a release (or bundled) install with a newer stable release, never a
/// skipped version, and never when gentle-ai or the app updates the install
/// (`updater` is the app's own launcher check, the `channel` the Shell's).
pub fn offer_from_status(
    shell: &ShellUpdate,
    updater: Updater,
    skipped: Option<&str>,
) -> Option<UpdateOffer> {
    if updater != Updater::Itself
        || shell.state != UpdateState::UpdateAvailable
        || !matches!(shell.channel, ShellChannel::Release | ShellChannel::Bundled)
    {
        return None;
    }
    offer_for(shell.current.as_deref()?, shell.latest.as_deref()?, skipped)
}

/// The commit offered by Update now for a self-managed main install.
pub fn main_update_target(shell: &ShellUpdate, updater: Updater) -> Option<&str> {
    if updater != Updater::Itself
        || shell.channel != ShellChannel::Main
        || shell.state != UpdateState::UpdateAvailable
    {
        return None;
    }
    shell.latest.as_deref()
}

/// Pi's update can be offered even when the Shell doesn't name a version.
pub fn pi_update_available(status: &UpdateStatus, updater: Updater) -> bool {
    updater != Updater::App
        && !is_managed(status.gentle_shell.channel, updater == Updater::GentleAi)
        && status.pi.state == UpdateState::UpdateAvailable
}

fn is_managed(channel: ShellChannel, managed: bool) -> bool {
    managed || channel == ShellChannel::GentleAiManaged
}

/// The rows shown beside the versions, always: the channel, Gentle Shell's
/// state, the update command Gentle Shell reports,
/// Pi's state, and when the answer was looked up. An `unknown` state is
/// never shown as up to date. A managed install says gentle-ai updates it;
/// the Gentle Shell shipped in the app, that it is updated with the app.
pub fn status_rows(
    status: &UpdateStatus,
    updater: Updater,
    words: &Words,
) -> Vec<(String, String)> {
    let shell = &status.gentle_shell;
    if updater == Updater::App {
        return app_rows(status, words);
    }
    let managed = is_managed(shell.channel, updater == Updater::GentleAi);
    let mut rows = vec![(
        words.channel.clone(),
        channel_label(shell.channel, managed, words),
    )];
    let shell_state = match shell.state {
        _ if managed => words.updated_by_gentle_ai.clone(),
        UpdateState::UpToDate => up_to_date(shell.current.as_deref(), words),
        UpdateState::UpdateAvailable => match (shell.channel, shell.latest.as_deref()) {
            (ShellChannel::Main, Some(latest)) => {
                format!("{} {latest} {}", words.newer_commit, words.on_main)
            }
            (_, Some(latest)) => format!("{latest} {}", words.available),
            (_, None) => words.update_available.clone(),
        },
        UpdateState::Unknown => not_checked(status.offline, shell.checked_at.as_deref(), words),
    };
    rows.push((words.gentle_shell.clone(), shell_state));
    // A launcher the app sees as managed, on a channel that still names
    // `gentle-shell upgrade`: gentle-ai updates it, so no command.
    let foreign = managed && shell.channel != ShellChannel::GentleAiManaged;
    if let Some(command) = shell.command.as_ref().filter(|_| !foreign) {
        rows.push((words.update_command.clone(), command.clone()));
    }
    let pi = &status.pi;
    let pi_state = match pi.state {
        UpdateState::UpToDate => up_to_date(pi.current.as_deref(), words),
        UpdateState::UpdateAvailable => {
            let latest = pi.latest.as_deref().unwrap_or(&words.newer_version);
            let current = pi
                .current
                .as_deref()
                .map(|c| format!(" ({} {c})", words.you_have))
                .unwrap_or_default();
            format!(
                "{latest} {available}{current} · {run} `{}`",
                pi.command,
                available = words.available,
                run = words.run
            )
        }
        // Gentle Shell looked itself up but not Pi: it checks Pi only on a
        // bundled install.
        UpdateState::Unknown
            if !status.offline && pi.checked_at.is_none() && shell.checked_at.is_some() =>
        {
            words.pi_only_bundled.clone()
        }
        UpdateState::Unknown => not_checked(status.offline, pi.checked_at.as_deref(), words),
    };
    rows.push((words.pi.clone(), pi_state));
    if let Some(at) = &shell.checked_at {
        rows.push((words.last_checked.clone(), checked_at_label(at)));
    }
    rows
}

/// The Gentle Shell shipped in the app, whatever channel it reports: the app's
/// update brings its Gentle Shell and its Pi, so no command and no update.
fn app_rows(status: &UpdateStatus, words: &Words) -> Vec<(String, String)> {
    let comes_with_app = |current: Option<&str>| {
        current.map_or_else(
            || words.comes_with_app.clone(),
            |c| format!("{} ({c})", words.comes_with_app),
        )
    };
    let mut rows = vec![
        (words.channel.clone(), words.channel_app.clone()),
        (
            words.gentle_shell.clone(),
            comes_with_app(status.gentle_shell.current.as_deref()),
        ),
        (
            words.pi.clone(),
            comes_with_app(status.pi.current.as_deref()),
        ),
    ];
    if let Some(at) = &status.gentle_shell.checked_at {
        rows.push((words.last_checked.clone(), checked_at_label(at)));
    }
    rows
}

/// The channel's name: the words the app says it in for the states it words
/// itself, and as Gentle Shell names it otherwise.
fn channel_label(channel: ShellChannel, managed: bool, words: &Words) -> String {
    match channel {
        _ if managed => words.channel_managed.clone(),
        ShellChannel::Release => words.channel_release.clone(),
        ShellChannel::Main => words.channel_main.clone(),
        ShellChannel::Bundled => words.channel_bundled.clone(),
        ShellChannel::GentleAiManaged => words.channel_managed.clone(),
        ShellChannel::Unknown => words.channel_unknown.clone(),
    }
}

fn up_to_date(current: Option<&str>, words: &Words) -> String {
    current.map_or_else(
        || words.up_to_date.clone(),
        |c| format!("{} ({c})", words.up_to_date),
    )
}

/// Why a state is `unknown`: never "up to date".
fn not_checked(offline: bool, checked_at: Option<&str>, words: &Words) -> String {
    if offline {
        words.offline.clone()
    } else if checked_at.is_none() {
        words.not_checked_yet.clone()
    } else {
        words.couldnt_check.clone()
    }
}

/// `2026-11-17T12:00:00.000Z` as `2026-11-17 12:00 UTC`; anything else as
/// Gentle Shell sent it.
fn checked_at_label(at: &str) -> String {
    match (at.get(..10), at.get(10..11), at.get(11..16)) {
        (Some(date), Some("T"), Some(time)) if at.ends_with('Z') => format!("{date} {time} UTC"),
        _ => at.to_string(),
    }
}

/// The chip beside a configured package: an update (with its version when
/// Gentle Shell names one), pinned, or not checked. Nothing for
/// `no_update_reported`: Pi's check lists only packages with updates, so
/// that is not "up to date" either.
pub fn package_chip(item: &PackageUpdate, words: &Words) -> Option<String> {
    match item.state {
        PackageUpdateState::UpdateAvailable => Some(item.latest.as_deref().map_or_else(
            || words.update.clone(),
            |l| format!("{} → {l}", words.update),
        )),
        _ if item.pinned == Some(true) => Some(words.pinned.clone()),
        PackageUpdateState::Skipped | PackageUpdateState::Unknown => {
            Some(words.not_checked.clone())
        }
        PackageUpdateState::NoUpdateReported => None,
    }
}

/// Gentle Shell's row for a package configured as `source` (`npm:name@v`,
/// `git:host/path@ref`, `https://host/path.git`, or a local path).
pub fn package_status<'a>(source: &str, items: &'a [PackageUpdate]) -> Option<&'a PackageUpdate> {
    let npm = crate::features::settings::npm_name(source);
    let git = {
        let rest = source.strip_prefix("git:").unwrap_or(source);
        let rest = rest
            .split_once("://")
            .map_or(rest, |(_, after)| after)
            .split('@')
            .next()
            .unwrap_or(rest);
        rest.strip_suffix(".git").unwrap_or(rest)
    };
    let local = std::path::Path::new(source)
        .file_name()
        .and_then(|n| n.to_str());
    items.iter().find(|item| match item.kind {
        PackageKind::Npm => npm == Some(item.name.as_str()),
        PackageKind::Git => git == item.name,
        PackageKind::Local => local == Some(item.name.as_str()),
        PackageKind::Unknown => false,
    })
}

/// The Packages line when none has an update: what Pi's check can tell,
/// without claiming the packages are up to date.
pub fn packages_note(status: &UpdateStatus, with_updates: usize, words: &Words) -> Option<String> {
    let packages = &status.packages;
    if !packages.available {
        Some(words.no_package_list.clone())
    } else if with_updates == 0 && !packages.items.is_empty() {
        Some(words.no_package_updates.clone())
    } else {
        None
    }
}

/// How many configured packages Pi's check says have a newer version.
pub fn packages_with_updates(status: &UpdateStatus) -> usize {
    status
        .packages
        .items
        .iter()
        .filter(|item| item.state == PackageUpdateState::UpdateAvailable)
        .count()
}

#[cfg(test)]
mod tests {
    use pi_rpc::desktop_rpc::{DesktopRecord, SCHEMA, UpdateState, UpdateStatus, decode_payload};

    use super::Updater::{self, App, GentleAi, Itself};
    use super::{
        Words, checked_at_label, main_update_target, offer_from_status, package_chip,
        package_status, packages_note, packages_with_updates, pi_update_available, status_rows,
    };

    fn status(data: serde_json::Value) -> UpdateStatus {
        let line = serde_json::json!({
            "schema": SCHEMA, "kind": "response", "requestId": "desktop-71", "ok": true, "data": data,
        })
        .to_string();
        match decode_payload(&line).unwrap() {
            DesktopRecord::Response(response) => response.update_status().unwrap(),
            other => panic!("expected a response, got {other:?}"),
        }
    }

    /// The spec's example, with `channel` and Pi's state adjustable.
    fn example(channel: &str, latest: &str, pi_state: &str) -> UpdateStatus {
        status(serde_json::json!({
            "refreshed": true,
            "offline": false,
            "gentleShell": { "current": "4.8.0", "latest": latest, "channel": channel, "state": "update_available", "command": "gentle-shell upgrade", "checkedAt": "2026-11-17T12:00:00.000Z" },
            "pi": { "current": "1.5.2", "latest": null, "state": pi_state, "command": "gentle-shell update", "checkedAt": null },
            "packages": {
                "available": true,
                "items": [
                    { "name": "pi-web-access", "kind": "npm", "scope": "user", "current": "1.4.0", "latest": null, "pinned": false, "state": "update_available" },
                    { "name": "github.com/user/repo", "kind": "git", "scope": "project", "current": null, "latest": null, "pinned": true, "state": "skipped" }
                ],
                "truncated": false,
                "command": "gentle-shell update --extensions",
                "checkedAt": "2026-11-17T12:00:00.000Z"
            }
        }))
    }

    #[test]
    fn a_release_update_is_offered_like_the_npm_path() {
        let status = example("release", "4.9.0", "unknown");
        let offer = offer_from_status(&status.gentle_shell, Itself, None).unwrap();
        assert_eq!(
            (offer.current.as_str(), offer.latest.as_str()),
            ("4.8.0", "4.9.0")
        );
        assert!(offer.notes_url.ends_with("/v4.9.0"));
        // Skipped, managed by gentle-ai (either way), or another channel: none.
        assert_eq!(
            offer_from_status(&status.gentle_shell, Itself, Some("4.9.0")),
            None
        );
        assert_eq!(
            offer_from_status(&status.gentle_shell, GentleAi, None),
            None
        );
        for channel in ["gentle-ai-managed", "main", "unknown"] {
            let other = example(channel, "4.9.0", "unknown");
            assert_eq!(
                offer_from_status(&other.gentle_shell, Itself, None),
                None,
                "{channel}"
            );
        }
        assert!(
            offer_from_status(
                &example("bundled", "4.9.0", "unknown").gentle_shell,
                Itself,
                None
            )
            .is_some()
        );
    }

    #[test]
    fn update_action_main_requires_a_new_commit_on_unmanaged_main() {
        let commit = "ce64a9a708e5";
        let mut main = example("main", commit, "unknown").gentle_shell;
        assert_eq!(main_update_target(&main, Itself), Some(commit));
        assert_eq!(main_update_target(&main, GentleAi), None);
        for state in [UpdateState::UpToDate, UpdateState::Unknown] {
            main.state = state;
            assert_eq!(main_update_target(&main, Itself), None, "{state:?}");
        }
        main.state = UpdateState::UpdateAvailable;
        main.latest = None;
        assert_eq!(main_update_target(&main, Itself), None);
        for channel in ["release", "bundled", "gentle-ai-managed", "unknown"] {
            let shell = example(channel, "4.9.0", "unknown").gentle_shell;
            assert_eq!(main_update_target(&shell, Itself), None, "{channel}");
        }
    }

    #[test]
    fn update_action_pi_requires_reported_availability_and_an_unmanaged_install() {
        let bundled = example("bundled", "4.9.0", "update_available");
        // Pi can report an available update without naming the new version.
        assert_eq!(bundled.pi.latest, None);
        assert_eq!(
            [
                pi_update_available(&bundled, Itself),
                pi_update_available(&bundled, GentleAi),
                pi_update_available(
                    &example("gentle-ai-managed", "4.9.0", "update_available"),
                    Itself,
                ),
                pi_update_available(&example("bundled", "4.9.0", "up_to_date"), Itself),
                pi_update_available(&example("bundled", "4.9.0", "unknown"), Itself),
            ],
            [true, false, false, false, false]
        );
    }

    fn rows(status: &UpdateStatus, managed: bool) -> Vec<(String, String)> {
        status_rows(status, Updater::of(managed, false), &Words::english())
    }

    fn owned(rows: &[(&str, &str)]) -> Vec<(String, String)> {
        rows.iter()
            .map(|(l, v)| (l.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn rows_always_name_the_channel_state_and_command() {
        let main = example("main", "0336985abcde", "update_available");
        assert_eq!(
            rows(&main, false),
            owned(&[
                ("Channel", "main"),
                ("Gentle Shell", "newer commit 0336985abcde on main"),
                ("Update command", "gentle-shell upgrade"),
                (
                    "Pi",
                    "a newer version is available (you have 1.5.2) · run `gentle-shell update`"
                ),
                ("Last checked", "2026-11-17 12:00 UTC"),
            ])
        );
        // Up to date on main still names the channel and its command.
        let current = status(serde_json::json!({
            "refreshed": true, "offline": false,
            "gentleShell": { "current": "4.9.0", "latest": "0336985abcde", "channel": "main", "state": "up_to_date", "command": "gentle-shell upgrade --channel main", "checkedAt": "2026-11-17T12:00:00.000Z" },
            "pi": { "current": "1.5.2", "latest": "1.5.2", "state": "up_to_date", "command": "gentle-shell update", "checkedAt": "2026-11-17T12:00:00.000Z" },
            "packages": { "available": true, "items": [], "truncated": false, "command": "gentle-shell update --extensions", "checkedAt": null }
        }));
        assert_eq!(
            rows(&current, false),
            owned(&[
                ("Channel", "main"),
                ("Gentle Shell", "up to date (4.9.0)"),
                ("Update command", "gentle-shell upgrade --channel main"),
                ("Pi", "up to date (1.5.2)"),
                ("Last checked", "2026-11-17 12:00 UTC"),
            ])
        );
    }

    #[test]
    fn unknown_is_never_up_to_date() {
        let offline = status(serde_json::json!({
            "refreshed": false, "offline": true,
            "gentleShell": { "current": "4.9.0", "latest": null, "channel": "release", "state": "unknown", "command": "gentle-shell upgrade", "checkedAt": null },
            "pi": { "current": "1.5.2", "latest": null, "state": "unknown", "command": "gentle-shell update", "checkedAt": null },
            "packages": { "available": false, "items": [], "truncated": false, "command": "gentle-shell update --extensions", "checkedAt": null }
        }));
        let off = "not checked: Gentle Shell is offline (PI_OFFLINE)";
        assert_eq!(
            rows(&offline, false),
            owned(&[
                ("Channel", "release"),
                ("Gentle Shell", off),
                ("Update command", "gentle-shell upgrade"),
                ("Pi", off),
            ])
        );
        assert_eq!(
            packages_note(&offline, 0, &Words::english()),
            Some(
                "Gentle Shell couldn't read Pi's package list, so updates weren't checked"
                    .to_string()
            )
        );
        // Online: never looked up, or looked up and failed.
        let unknown = example("unknown", "4.9.0", "unknown");
        let r = rows(&unknown, false);
        assert_eq!(r[0], ("Channel".to_string(), "unknown".to_string()));
        assert_eq!(
            r[3],
            (
                "Pi".to_string(),
                "not checked: Gentle Shell checks Pi only on bundled installs".to_string()
            )
        );
        let never = status(serde_json::json!({
            "refreshed": false, "offline": false,
            "gentleShell": { "current": "4.9.0", "latest": null, "channel": "release", "state": "unknown", "command": "gentle-shell upgrade", "checkedAt": null },
            "pi": { "current": "1.5.2", "latest": null, "state": "unknown", "command": "gentle-shell update", "checkedAt": null },
            "packages": { "available": true, "items": [], "truncated": false, "command": "gentle-shell update --extensions", "checkedAt": null }
        }));
        let r = rows(&never, false);
        assert_eq!(
            r[1],
            ("Gentle Shell".to_string(), "not checked yet".to_string())
        );
        assert_eq!(r[3], ("Pi".to_string(), "not checked yet".to_string()));
    }

    #[test]
    fn a_managed_install_says_gentle_ai_updates_it() {
        for (channel, managed) in [("gentle-ai-managed", false), ("release", true)] {
            let r = rows(&example(channel, "4.9.0", "unknown"), managed);
            assert_eq!(
                r[0],
                ("Channel".to_string(), "managed by gentle-ai".to_string())
            );
            assert_eq!(
                r[1],
                (
                    "Gentle Shell".to_string(),
                    "updated by gentle-ai".to_string()
                )
            );
        }
        // The Shell's own managed command shows; `gentle-shell upgrade` on a
        // launcher the app sees as managed does not.
        let shell_managed = rows(&example("gentle-ai-managed", "4.9.0", "unknown"), false);
        assert_eq!(
            shell_managed[2],
            (
                "Update command".to_string(),
                "gentle-shell upgrade".to_string()
            )
        );
        let app_managed = rows(&example("release", "4.9.0", "unknown"), true);
        assert!(
            app_managed
                .iter()
                .all(|(label, _)| label != "Update command")
        );
    }

    /// The launcher probe decides who updates the Shell; the app's own
    /// `shell/` wins over everything else.
    #[test]
    fn the_updater_comes_from_the_launcher_probe() {
        assert_eq!(Updater::of(false, false), Itself);
        assert_eq!(Updater::of(true, false), GentleAi);
        assert_eq!(Updater::of(false, true), App);
        assert_eq!(Updater::of(true, true), App);
    }

    /// S14: the Gentle Shell shipped in the app is never offered a release,
    /// main or Pi update, whatever channel it reports.
    #[test]
    fn the_embedded_shell_is_offered_no_update() {
        for channel in ["release", "bundled", "main", "gentle-ai-managed", "unknown"] {
            let status = example(channel, "4.9.0", "update_available");
            assert_eq!(
                offer_from_status(&status.gentle_shell, App, None),
                None,
                "{channel}"
            );
            assert_eq!(
                main_update_target(&status.gentle_shell, App),
                None,
                "{channel}"
            );
            assert!(!pi_update_available(&status, App), "{channel}");
        }
    }

    /// S14: its channel reads as updated with the app, with no update
    /// command and no Pi update to run.
    #[test]
    fn the_embedded_shell_reads_as_updated_with_the_app() {
        for channel in ["release", "bundled", "main", "gentle-ai-managed", "unknown"] {
            assert_eq!(
                status_rows(
                    &example(channel, "4.9.0", "update_available"),
                    App,
                    &Words::english()
                ),
                owned(&[
                    ("Channel", "updated with the app"),
                    ("Gentle Shell", "comes with the app (4.8.0)"),
                    ("Pi", "comes with the app (1.5.2)"),
                    ("Last checked", "2026-11-17 12:00 UTC"),
                ]),
                "{channel}"
            );
        }
    }

    #[test]
    fn checked_at_reads_as_utc_or_stays_as_sent() {
        assert_eq!(
            checked_at_label("2026-11-17T12:00:00.000Z"),
            "2026-11-17 12:00 UTC"
        );
        assert_eq!(checked_at_label("yesterday"), "yesterday");
    }

    #[test]
    fn package_chips_never_claim_up_to_date() {
        let status = status(serde_json::json!({
            "refreshed": true, "offline": false,
            "gentleShell": { "current": "4.9.0", "latest": "4.9.0", "channel": "release", "state": "up_to_date", "command": "gentle-shell upgrade", "checkedAt": null },
            "pi": { "current": null, "latest": null, "state": "unknown", "command": "gentle-shell update", "checkedAt": null },
            "packages": { "available": true, "truncated": false, "command": "gentle-shell update --extensions", "checkedAt": null, "items": [
                { "name": "a", "kind": "npm", "scope": "user", "current": "1.0.0", "latest": null, "pinned": false, "state": "update_available" },
                { "name": "b", "kind": "npm", "scope": "user", "current": "1.0.0", "latest": "2.0.0", "pinned": false, "state": "update_available" },
                { "name": "c", "kind": "npm", "scope": "user", "current": "1.0.0", "latest": null, "pinned": true, "state": "skipped" },
                { "name": "d", "kind": "git", "scope": "user", "current": null, "latest": null, "pinned": null, "state": "skipped" },
                { "name": "e", "kind": "npm", "scope": "user", "current": "1.0.0", "latest": null, "pinned": false, "state": "unknown" },
                { "name": "f", "kind": "npm", "scope": "user", "current": "1.0.0", "latest": null, "pinned": false, "state": "no_update_reported" }
            ] }
        }));
        let chips: Vec<Option<String>> = status
            .packages
            .items
            .iter()
            .map(|item| package_chip(item, &Words::english()))
            .collect();
        assert_eq!(
            chips,
            vec![
                Some("update".into()),
                Some("update → 2.0.0".into()),
                Some("pinned".into()),
                Some("not checked".into()),
                Some("not checked".into()),
                None,
            ]
        );
    }

    #[test]
    fn packages_match_their_configured_sources() {
        let status = example("release", "4.9.0", "unknown");
        let items = &status.packages.items;
        assert_eq!(
            package_status("npm:pi-web-access@1.4.0", items)
                .unwrap()
                .name,
            "pi-web-access"
        );
        assert_eq!(
            package_status("git:github.com/user/repo@v2", items)
                .unwrap()
                .name,
            "github.com/user/repo"
        );
        assert_eq!(
            package_status("https://github.com/user/repo.git", items)
                .unwrap()
                .name,
            "github.com/user/repo"
        );
        assert!(package_status("npm:other", items).is_none());
        assert_eq!(packages_with_updates(&status), 1);
        let words = Words::english();
        assert_eq!(packages_note(&status, 1, &words), None);
        assert_eq!(
            packages_note(&status, 0, &words),
            Some("Pi's check reported no package updates".to_string())
        );
    }
}
