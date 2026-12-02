//! Actions emitted by Configuration for the workspace to handle.
//!
//! This is the public integration contract. Keep it separate from how a page
//! renders or persists preferences.

use crate::features::workspaces::LayoutProfiles;

pub enum SettingsEvent {
    Close,
    OpenExternalAgent(crate::features::external_discovery::ExternalAgentRequest),
    /// Apply a presentation edit without changing the workspace's sessions.
    PresentationChanged(LayoutProfiles),
    /// Open the application's full profile-routing editor.
    OpenProfiles,
    /// Use the original extension selector when the persona store is unavailable.
    OpenPersonaPicker,
    /// Create (if missing) and open the user's `keymap.json`.
    OpenKeymap,
    /// Re-read `keymap.json` and rebind every shortcut.
    ReloadKeymap,
    /// Packages or sign-ins changed: tabs should reload their backend.
    Changed,
    /// Run this Gentle Shell slash command in the active agent pane and
    /// report back through [`super::SettingsView::shell_done`].
    ShellCommand(String),
    /// `gentle-shell upgrade` finished: agent tabs restart on the new version.
    BackendUpdated,
    /// gentle-stream was installed or removed: the title bar's ♪ follows.
    MusicChanged,
    /// Configuration → Devices' switches changed.
    DevicesChanged(crate::features::setup::devices::Prefs),
    /// An action from the Setup & requirements checklist (sign in, a
    /// terminal command, an install that finished) for the window to carry out.
    Setup(crate::features::onboarding::OnboardingEvent),
}
