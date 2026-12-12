//! Apps desktop-control input may never reach, granted or not: this app
//! itself, the system settings, login, authorization and password prompts,
//! and the known password managers. Ported from Gentle Dot's blocklist
//! (macOS and Windows), with a Linux list of its own.
//!
//! An app is matched by its id (macOS bundle id, Windows executable stem,
//! Linux executable name) or, without one, by its name. An id also blocks
//! its dotted children (`com.apple.Passwords` blocks
//! `com.apple.Passwords.MenuBarExtra`). An app that can't be identified (no
//! pid, or neither id nor name) is blocked.

/// The app input would reach: the owner of the window it is aimed at.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AppIdentity {
    pub pid: u32,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub name: String,
}

struct Entry {
    label: &'static str,
    ids: &'static [&'static str],
    names: &'static [&'static str],
}

/// What [`blocked_reason`] answers for an app it can't identify.
pub const UNIDENTIFIED: &str = "an app that can't be identified";

/// What [`blocked_reason`] answers for Gentle Shell itself.
pub const OWN_LABEL: &str = "Gentle Shell";

const MACOS: &[Entry] = &[
    Entry {
        label: OWN_LABEL,
        ids: &["io.github.ismaelosuna7824.gentle-shell-gpui"],
        names: &["Gentle Shell", "gentle-shell-gpui"],
    },
    Entry {
        label: "System Settings",
        ids: &["com.apple.systempreferences"],
        names: &["System Settings", "System Preferences"],
    },
    Entry {
        label: "SecurityAgent",
        ids: &["com.apple.SecurityAgent"],
        names: &["SecurityAgent"],
    },
    Entry {
        label: "loginwindow",
        ids: &["com.apple.loginwindow"],
        names: &["loginwindow"],
    },
    Entry {
        label: "UserNotificationCenter",
        ids: &["com.apple.UserNotificationCenter"],
        names: &["UserNotificationCenter"],
    },
    Entry {
        label: "LocalAuthentication",
        ids: &["com.apple.LocalAuthentication.UIAgent"],
        names: &["LocalAuthenticationUIAgent"],
    },
    Entry {
        label: "CoreServicesUIAgent",
        ids: &["com.apple.CoreServicesUIAgent"],
        names: &["CoreServicesUIAgent"],
    },
    Entry {
        label: "Keychain Access",
        ids: &["com.apple.keychainaccess"],
        names: &["Keychain Access"],
    },
    Entry {
        label: "1Password",
        ids: &["com.1password", "com.agilebits"],
        names: &["1Password", "1Password 7", "1Password 8"],
    },
    Entry {
        label: "Bitwarden",
        ids: &["com.bitwarden"],
        names: &["Bitwarden"],
    },
    Entry {
        label: "Dashlane",
        ids: &["com.dashlane"],
        names: &["Dashlane"],
    },
    Entry {
        label: "LastPass",
        ids: &["com.lastpass"],
        names: &["LastPass"],
    },
    Entry {
        label: "Passwords",
        ids: &["com.apple.Passwords"],
        names: &["Passwords"],
    },
    Entry {
        label: "KeePassXC",
        ids: &["org.keepassxc.keepassxc"],
        names: &["KeePassXC"],
    },
];

const WINDOWS: &[Entry] = &[
    Entry {
        label: OWN_LABEL,
        ids: &["gentle-shell-gpui"],
        names: &["Gentle Shell"],
    },
    Entry {
        label: "Settings",
        ids: &["systemsettings"],
        names: &["Settings", "Windows Settings"],
    },
    Entry {
        label: "Control Panel",
        ids: &["control"],
        names: &["Control Panel"],
    },
    Entry {
        label: "Windows Security",
        ids: &["sechealthui", "securityhealthsystray"],
        names: &["Windows Security"],
    },
    Entry {
        label: "User Account Control",
        ids: &["consent"],
        names: &["User Account Control"],
    },
    Entry {
        label: "CredentialUIBroker",
        ids: &["credentialuibroker"],
        names: &["CredentialUIBroker"],
    },
    Entry {
        label: "LogonUI",
        ids: &["logonui"],
        names: &["LogonUI"],
    },
    Entry {
        label: "LockApp",
        ids: &["lockapp"],
        names: &["LockApp"],
    },
    Entry {
        label: "Credential Manager",
        ids: &[],
        names: &["Credential Manager"],
    },
    Entry {
        label: "1Password",
        ids: &["1password"],
        names: &["1Password"],
    },
    Entry {
        label: "Bitwarden",
        ids: &["bitwarden"],
        names: &["Bitwarden"],
    },
    Entry {
        label: "Dashlane",
        ids: &["dashlane"],
        names: &["Dashlane"],
    },
    Entry {
        label: "LastPass",
        ids: &["lastpass"],
        names: &["LastPass"],
    },
    Entry {
        label: "KeePass",
        ids: &["keepass"],
        names: &["KeePass", "KeePass Password Safe"],
    },
    Entry {
        label: "KeePassXC",
        ids: &["keepassxc"],
        names: &["KeePassXC"],
    },
];

/// Linux: settings managers of the common desktops, polkit authentication
/// agents, pinentry and keyring prompts, screen lockers, and password managers.
const LINUX: &[Entry] = &[
    Entry {
        label: OWN_LABEL,
        ids: &["gentle-shell-gpui", "dev.gentle-shell.gpui"],
        names: &["Gentle Shell"],
    },
    Entry {
        label: "Settings",
        ids: &[
            "xfce4-settings-manager",
            "gnome-control-center",
            "systemsettings",
            "cinnamon-settings",
            "mate-control-center",
        ],
        names: &["Settings", "Settings Manager", "System Settings"],
    },
    Entry {
        label: "Authentication agent",
        ids: &[
            "polkit-gnome-authentication-agent-1",
            "polkit-kde-authentication-agent-1",
            "polkit-mate-authentication-agent-1",
            "xfce-polkit",
            "lxpolkit",
            "lxqt-policykit-agent",
            "hyprpolkitagent",
            "pkexec",
        ],
        names: &["Authenticate", "Authentication Required"],
    },
    Entry {
        label: "pinentry",
        ids: &[
            "pinentry",
            "pinentry-gtk",
            "pinentry-gtk-2",
            "pinentry-gnome3",
            "pinentry-qt",
            "pinentry-qt5",
            "pinentry-fltk",
        ],
        names: &["pinentry"],
    },
    Entry {
        label: "Passwords and Keys",
        ids: &["seahorse", "org.gnome.seahorse"],
        names: &["Passwords and Keys", "Seahorse"],
    },
    Entry {
        label: "Keyring prompt",
        ids: &["gcr-prompter", "gnome-keyring-daemon"],
        names: &[],
    },
    Entry {
        label: "KWallet",
        ids: &[
            "kwalletmanager5",
            "kwalletmanager",
            "ksecretd",
            "kwalletd5",
            "kwalletd6",
        ],
        names: &["KWalletManager"],
    },
    Entry {
        label: "Screen locker",
        ids: &[
            "xfce4-screensaver-dialog",
            "light-locker",
            "xscreensaver",
            "i3lock",
            "swaylock",
            "hyprlock",
            "slock",
        ],
        names: &[],
    },
    Entry {
        label: "1Password",
        ids: &["1password"],
        names: &["1Password"],
    },
    Entry {
        label: "Bitwarden",
        ids: &["bitwarden", "com.bitwarden.desktop"],
        names: &["Bitwarden"],
    },
    Entry {
        label: "KeePassXC",
        ids: &["keepassxc", "org.keepassxc.keepassxc"],
        names: &["KeePassXC"],
    },
    Entry {
        label: "KeePass",
        ids: &["keepass", "keepass2"],
        names: &["KeePass"],
    },
    Entry {
        label: "Proton Pass",
        ids: &["proton-pass"],
        names: &["Proton Pass"],
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(test), allow(dead_code))]
enum Platform {
    MacOs,
    Windows,
    Linux,
}

#[cfg(target_os = "macos")]
const PLATFORM: Platform = Platform::MacOs;
#[cfg(windows)]
const PLATFORM: Platform = Platform::Windows;
#[cfg(not(any(target_os = "macos", windows)))]
const PLATFORM: Platform = Platform::Linux;

fn entries(platform: Platform) -> &'static [Entry] {
    match platform {
        Platform::MacOs => MACOS,
        Platform::Windows => WINDOWS,
        Platform::Linux => LINUX,
    }
}

/// An id given as an executable path or name (`C:\...\consent.exe`,
/// `/usr/bin/keepassxc`) reduced to the stem the lists hold.
fn file_stem(id: &str) -> &str {
    let id = id.trim().trim_end_matches(['/', '\\']);
    let id = id.rsplit(['/', '\\']).next().unwrap_or(id);
    match id.len().checked_sub(4) {
        Some(at) if id.is_char_boundary(at) && id[at..].eq_ignore_ascii_case(".exe") => &id[..at],
        _ => id,
    }
}

fn id_matches(id: &str, blocked: &str) -> bool {
    let (id, blocked) = (id.to_lowercase(), blocked.to_lowercase());
    id == blocked
        || id
            .strip_prefix(&blocked)
            .is_some_and(|rest| rest.starts_with('.'))
}

/// Why input may not reach `app`, or `None` when it may. `own_pid` catches
/// this app even when it runs as an unbundled development build.
pub fn blocked_reason(app: &AppIdentity, own_pid: u32) -> Option<&'static str> {
    blocked_reason_on(PLATFORM, app, own_pid)
}

fn blocked_reason_on(platform: Platform, app: &AppIdentity, own_pid: u32) -> Option<&'static str> {
    if app.pid == own_pid {
        return Some(OWN_LABEL);
    }
    let id = app.id.as_deref().map(file_stem).filter(|id| !id.is_empty());
    let name = app.name.trim();
    if app.pid == 0 || (id.is_none() && name.is_empty()) {
        return Some(UNIDENTIFIED);
    }
    let blocked = entries(platform);
    let by_id = id.and_then(|id| {
        blocked
            .iter()
            .find(|e| e.ids.iter().any(|b| id_matches(id, b)))
            .map(|e| e.label)
    });
    by_id.or_else(|| {
        blocked
            .iter()
            .find(|e| e.names.iter().any(|n| n.eq_ignore_ascii_case(name)))
            .map(|e| e.label)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWN_PID: u32 = 4242;

    fn app(id: Option<&str>, name: &str) -> AppIdentity {
        AppIdentity {
            pid: 100,
            id: id.map(str::to_string),
            name: name.into(),
        }
    }

    fn reason(platform: Platform, id: Option<&str>, name: &str) -> Option<&'static str> {
        blocked_reason_on(platform, &app(id, name), OWN_PID)
    }

    #[test]
    fn this_app_is_blocked_by_pid_on_every_platform() {
        for platform in [Platform::MacOs, Platform::Windows, Platform::Linux] {
            let me = AppIdentity {
                pid: OWN_PID,
                id: Some("whatever".into()),
                name: "dev build".into(),
            };
            assert_eq!(blocked_reason_on(platform, &me, OWN_PID), Some(OWN_LABEL));
        }
    }

    #[test]
    fn this_app_is_blocked_by_its_id() {
        assert_eq!(
            reason(
                Platform::MacOs,
                Some("io.github.ismaelosuna7824.gentle-shell-gpui"),
                "x"
            ),
            Some(OWN_LABEL)
        );
        assert_eq!(
            reason(Platform::Windows, Some("gentle-shell-gpui"), "x"),
            Some(OWN_LABEL)
        );
        assert_eq!(
            reason(Platform::Linux, Some("gentle-shell-gpui"), "x"),
            Some(OWN_LABEL)
        );
    }

    #[test]
    fn macos_settings_prompts_and_password_managers_are_blocked() {
        let cases = [
            ("com.apple.systempreferences", "System Settings"),
            ("com.apple.SecurityAgent", "SecurityAgent"),
            ("com.apple.loginwindow", "loginwindow"),
            ("com.apple.keychainaccess", "Keychain Access"),
            ("com.1password.1password", "1Password"),
            ("com.agilebits.onepassword7", "1Password"),
            ("com.bitwarden.desktop", "Bitwarden"),
            ("com.apple.Passwords", "Passwords"),
            (
                "com.apple.LocalAuthentication.UIAgent",
                "LocalAuthentication",
            ),
        ];
        for (id, label) in cases {
            assert_eq!(reason(Platform::MacOs, Some(id), "x"), Some(label), "{id}");
        }
    }

    #[test]
    fn a_blocked_id_blocks_its_dotted_children_only() {
        assert_eq!(
            reason(
                Platform::MacOs,
                Some("com.apple.Passwords.MenuBarExtra"),
                "x"
            ),
            Some("Passwords")
        );
        assert_eq!(
            reason(Platform::MacOs, Some("com.apple.PasswordsLike"), "x"),
            None
        );
    }

    #[test]
    fn ids_and_names_compare_case_insensitively() {
        assert_eq!(
            reason(Platform::MacOs, Some("COM.APPLE.KEYCHAINACCESS"), "x"),
            Some("Keychain Access")
        );
        assert_eq!(
            reason(Platform::Windows, Some("BitWarden"), "x"),
            Some("Bitwarden")
        );
        assert_eq!(
            reason(Platform::Linux, None, "keepassxc"),
            Some("KeePassXC")
        );
    }

    #[test]
    fn windows_settings_prompts_and_password_managers_are_blocked() {
        let cases = [
            ("systemsettings", "Settings"),
            ("consent", "User Account Control"),
            ("credentialuibroker", "CredentialUIBroker"),
            ("logonui", "LogonUI"),
            ("keepassxc", "KeePassXC"),
        ];
        for (id, label) in cases {
            assert_eq!(
                reason(Platform::Windows, Some(id), "x"),
                Some(label),
                "{id}"
            );
        }
        assert_eq!(
            reason(Platform::Windows, None, "Credential Manager"),
            Some("Credential Manager")
        );
    }

    #[test]
    fn linux_settings_prompts_lockers_and_password_managers_are_blocked() {
        let cases = [
            ("xfce4-settings-manager", "Settings"),
            ("gnome-control-center", "Settings"),
            (
                "polkit-gnome-authentication-agent-1",
                "Authentication agent",
            ),
            ("xfce-polkit", "Authentication agent"),
            ("pinentry-gtk-2", "pinentry"),
            ("seahorse", "Passwords and Keys"),
            ("gcr-prompter", "Keyring prompt"),
            ("kwalletd6", "KWallet"),
            ("light-locker", "Screen locker"),
            ("keepassxc", "KeePassXC"),
            ("org.keepassxc.KeePassXC", "KeePassXC"),
            ("bitwarden", "Bitwarden"),
        ];
        for (id, label) in cases {
            assert_eq!(reason(Platform::Linux, Some(id), "x"), Some(label), "{id}");
        }
    }

    #[test]
    fn the_host_platform_list_is_the_one_in_use() {
        let me = AppIdentity {
            pid: OWN_PID,
            id: None,
            name: "x".into(),
        };
        assert_eq!(blocked_reason(&me, OWN_PID), Some(OWN_LABEL));
        let own_id = if cfg!(target_os = "macos") {
            "io.github.ismaelosuna7824.gentle-shell-gpui"
        } else {
            "gentle-shell-gpui"
        };
        assert_eq!(
            blocked_reason(&app(Some(own_id), "x"), OWN_PID),
            Some(OWN_LABEL)
        );
        let host = if cfg!(target_os = "macos") {
            ("com.apple.keychainaccess", "Keychain Access")
        } else if cfg!(windows) {
            ("consent", "User Account Control")
        } else {
            ("gcr-prompter", "Keyring prompt")
        };
        assert_eq!(
            blocked_reason(&app(Some(host.0), "x"), OWN_PID),
            Some(host.1)
        );
    }

    #[test]
    fn a_windows_image_path_or_exe_name_matches_its_stem() {
        for id in [
            "consent.exe",
            "Consent.EXE",
            r"C:\Windows\System32\consent.exe",
        ] {
            assert_eq!(
                reason(Platform::Windows, Some(id), "x"),
                Some("User Account Control"),
                "{id}"
            );
        }
        assert_eq!(
            reason(Platform::Linux, Some("/usr/bin/keepassxc"), "x"),
            Some("KeePassXC")
        );
    }

    #[test]
    fn ordinary_apps_are_not_blocked() {
        assert_eq!(
            reason(Platform::MacOs, Some("com.apple.Safari"), "Safari"),
            None
        );
        assert_eq!(reason(Platform::Windows, Some("notepad"), "Notepad"), None);
        assert_eq!(reason(Platform::Linux, Some("firefox"), "Firefox"), None);
        assert_eq!(reason(Platform::Linux, Some("mousepad"), "Mousepad"), None);
    }

    #[test]
    fn an_app_without_an_id_is_matched_by_name() {
        assert_eq!(
            reason(Platform::MacOs, None, "Keychain Access"),
            Some("Keychain Access")
        );
        assert_eq!(reason(Platform::Linux, None, "Firefox"), None);
    }

    #[test]
    fn an_app_that_cant_be_identified_is_blocked() {
        let no_pid = AppIdentity {
            pid: 0,
            id: Some("firefox".into()),
            name: "Firefox".into(),
        };
        assert_eq!(
            blocked_reason_on(Platform::Linux, &no_pid, OWN_PID),
            Some(UNIDENTIFIED)
        );
        assert_eq!(reason(Platform::Linux, None, "  "), Some(UNIDENTIFIED));
        assert_eq!(reason(Platform::Windows, Some(""), ""), Some(UNIDENTIFIED));
    }
}
