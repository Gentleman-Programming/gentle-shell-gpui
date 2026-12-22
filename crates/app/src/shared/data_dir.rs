//! The app's own folder: `<data dir>/gentle-shell-gpui/` (workspaces,
//! settings, the single-instance record, the toolchain it installs).
//!
//! `GENTLE_SHELL_GPUI_DATA_DIR` replaces it. A build started with it is a
//! separate app next to the installed one (its own window, workspaces and
//! settings) while Gentle Shell, its homes and sign-ins stay the real ones,
//! which is how a pull request is tried without setting providers up again
//! (docs/development.md, Isolated testing).
//!
//! With the Gentle Shell shipped inside the app (`shell/`), its homes live
//! in `<this folder>/shell`: `pi_rpc` finds this folder with the same
//! function ([`pi_rpc::data_dir`]), and the `gentle-shell-server` this app
//! starts inherits the variable, so an isolated copy gets a Gentle Shell
//! home of its own (docs/integrations.md, Homes).
//!
//! Unit tests have no app folder unless they set it: the user's settings
//! (an interface size, a font) would change what the tests draw, and what
//! a test saved would reach the user's app.

use std::path::PathBuf;

/// Whether this build runs as an isolated copy (`GENTLE_SHELL_GPUI_DATA_DIR`).
pub fn overridden() -> bool {
    pi_rpc::data_dir::overridden()
}

/// The app's folder; `None` when the system has no data directory, and in
/// unit tests that set none.
pub fn app() -> Option<PathBuf> {
    match overridden() {
        false if cfg!(test) => None,
        _ => pi_rpc::data_dir::app(),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    /// Set in the copies of [`the_app_folder_is_the_one_it_always_was`]
    /// it runs without `HOME`.
    const CHILD: &str = "GENTLE_SHELL_GPUI_DATA_DIR_TEST_CHILD";

    /// What the app's folder was before `pi_rpc` found it: the override,
    /// else `dirs::data_dir()`'s `gentle-shell-gpui`. A relative override
    /// (`profile`) is now anchored where the process started (CR 868), which
    /// in a test run is still the current folder.
    fn previous() -> Option<PathBuf> {
        match std::env::var_os(pi_rpc::data_dir::OVERRIDE) {
            Some(dir) if !dir.is_empty() => {
                let dir = PathBuf::from(dir);
                match dir.is_absolute() {
                    true => Some(dir),
                    false => Some(std::env::current_dir().ok()?.join(dir)),
                }
            }
            _ => dirs::data_dir().map(|dir| dir.join("gentle-shell-gpui")),
        }
    }

    /// S24: one way to find the app's folder, the one the app always had
    /// (`dirs`), also with `HOME` unset or empty (then the user database).
    #[test]
    fn the_app_folder_is_the_one_it_always_was() {
        assert_eq!(pi_rpc::data_dir::app(), previous());
        // A unit test that sets no folder has none (the user's is never
        // read or written).
        if !super::overridden() {
            assert_eq!(super::app(), None);
        }
        assert_eq!(pi_rpc::data_dir::system_data_dir(), dirs::data_dir());
        if !cfg!(unix) || std::env::var_os(CHILD).is_some() {
            return;
        }
        for home in [None, Some("")] {
            let mut command = std::process::Command::new(std::env::current_exe().unwrap());
            command
                .args([
                    "--exact",
                    "shared::data_dir::tests::the_app_folder_is_the_one_it_always_was",
                    "--test-threads=1",
                ])
                .env(CHILD, "1");
            // Neither may skip the home lookup the copy is there to check
            // (an absolute XDG folder would), and the copy compares the
            // default folder even when this run has an override.
            for key in ["XDG_DATA_HOME", pi_rpc::data_dir::OVERRIDE] {
                std::process::Command::env_remove(&mut command, key);
            }
            match home {
                Some(home) => {
                    command.env("HOME", home);
                }
                None => {
                    std::process::Command::env_remove(&mut command, "HOME");
                }
            }
            let out = command.output().unwrap();
            let stdout = String::from_utf8_lossy(&out.stdout);
            assert!(
                out.status.success() && stdout.contains("1 passed"),
                "HOME={home:?}: {stdout}{}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }
}
