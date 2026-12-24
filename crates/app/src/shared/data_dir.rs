//! The app's own folder: `<data dir>/gentle-shell-gpui/` (workspaces,
//! settings, the single-instance record, the toolchain it installs).
//!
//! `GENTLE_SHELL_GPUI_DATA_DIR` replaces it. A build started with it is a
//! separate app next to the installed one (its own window, workspaces and
//! settings) while Gentle Shell, its homes and sign-ins stay the real ones,
//! which is how a pull request is tried without setting providers up again
//! (docs/development.md, Isolated testing).
//!
//! The rule itself lives in `gentle_core::data_dir`, which the headless
//! server shares when it reads the host's theme choice.
//!
//! Unit tests have no app folder unless they set it: the user's settings
//! (an interface size, a font) would change what the tests draw, and what
//! a test saved would reach the user's app.

use std::path::PathBuf;

/// Whether this build runs as an isolated copy (`GENTLE_SHELL_GPUI_DATA_DIR`).
pub fn overridden() -> bool {
    gentle_core::data_dir::is_override(std::env::var_os(gentle_core::data_dir::OVERRIDE).as_deref())
}

/// The app's folder; `None` when the system has no data directory, and in
/// unit tests that set none.
pub fn app() -> Option<PathBuf> {
    if cfg!(test) && !overridden() {
        return None;
    }
    gentle_core::data_dir::resolve(
        std::env::var_os(gentle_core::data_dir::OVERRIDE).as_deref(),
        dirs::data_dir(),
    )
}
