//! Category navigation for Configuration. Existing settings retain their own
//! state and persistence; this module owns only navigation and search metadata.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::SettingsView;
use crate::shared::ui;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum SettingsPage {
    #[default]
    General,
    Appearance,
    Keyboard,
    Agents,
    Models,
    Devices,
    Integrations,
    RemoteAccess,
    Notifications,
    Extensions,
    Updates,
    About,
}

impl SettingsPage {
    pub const ALL: [Self; 12] = [
        Self::General,
        Self::Appearance,
        Self::Keyboard,
        Self::Agents,
        Self::Models,
        Self::Devices,
        Self::Integrations,
        Self::RemoteAccess,
        Self::Notifications,
        Self::Extensions,
        Self::Updates,
        Self::About,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::General => "settings-nav-general",
            Self::Appearance => "settings-nav-appearance",
            Self::Keyboard => "settings-nav-keyboard",
            Self::Agents => "settings-nav-agents",
            Self::Models => "settings-nav-models",
            Self::Devices => "settings-nav-devices",
            Self::Integrations => "settings-nav-integrations",
            Self::RemoteAccess => "settings-nav-remote-access",
            Self::Notifications => "settings-nav-notifications",
            Self::Updates => "settings-nav-updates",
            Self::Extensions => "settings-nav-extensions",
            Self::About => "settings-nav-about",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Appearance => "Appearance",
            Self::Keyboard => "Keyboard",
            Self::Agents => "Agents",
            Self::Models => "Models",
            Self::Devices => "Devices",
            Self::Integrations => "Integrations",
            Self::RemoteAccess => "Remote access",
            Self::Notifications => "Notifications",
            Self::Updates => "Updates",
            Self::Extensions => "Extensions",
            Self::About => "About",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::General => "Environment and setup",
            Self::Appearance => "Theme and window appearance",
            Self::Keyboard => "Shortcuts, leader key and Vim keys",
            Self::Agents => "Agent behavior and background work",
            Self::Models => "Model and profile defaults",
            Self::Devices => "Development devices and the browser",
            Self::Integrations => "Companions and external tools",
            Self::RemoteAccess => "This machine as a host other machines reach",
            Self::Notifications => "Alerts and notification preferences",
            Self::Updates => "Application and tool updates",
            Self::Extensions => "Packages and extension management",
            Self::About => "Version, license and credits",
        }
    }

    pub fn icon(self) -> IconName {
        match self {
            Self::General => IconName::Settings,
            Self::Appearance => IconName::Sparkles,
            Self::Keyboard => IconName::Keyboard,
            Self::Agents => IconName::ShieldCheck,
            Self::Models => IconName::Cpu,
            Self::Devices => IconName::Smartphone,
            Self::Integrations => IconName::Bot,
            Self::RemoteAccess => IconName::Globe,
            Self::Notifications => IconName::Bell,
            Self::Updates => IconName::RefreshCw,
            Self::Extensions => IconName::Layers,
            Self::About => IconName::Info,
        }
    }

    /// Search covers the visible category and commonly used setting names.
    /// It only locates a page; it never changes a setting or its storage.
    fn keywords(self) -> &'static str {
        match self {
            Self::General => {
                "home setup requirements agent directory configuration launcher path environment initial diagnostics performance cpu memory slow record recording report bug feedback backend wsl linux distro remote vm orbstack lima docker container where agents run status doctor dev binary assets routing workspace workspaces close closing last tab keep ask"
            }
            Self::Appearance => {
                "theme color dark light import share transparency window opacity blur glass contrast readable readability accessibility interface zoom size font fonts family typeface nerd monospace code scene motion background picture animated library terminal banner rose text layout presets minimal expanded custom tools title bar reorder tabs vertical horizontal placement sidebar panels icon rail files expand compact hidden show hide visibility typing kisses hearts particles panel borders border outline edge lines composer input style card bar prompt pill soft task tasks todo todos list checklist plan island chip line panel card corner drawer progress ring tab notices toasts"
            }
            Self::Keyboard => {
                "keyboard shortcuts shortcut keys keymap keybindings key bindings hotkeys commands leader ctrl space reload vim keys navigation lists changes change rebind unbind reset actions"
            }
            Self::Agents => {
                "background subagents gentle ai persona permissions helpers agent ui generative proactive when asked"
            }
            Self::Models => {
                "model models provider providers thinking effort profile profiles routing default scoped sign-ins authentication claude bridge pro max code manage"
            }
            Self::Devices => {
                "devices device discovery phone android emulator ios simulator switches node ffmpeg sdk agent access browser browsers web page pages link links url open external default system safari chrome chromium canary arc dia firefox zen librewolf brave edge opera vivaldi orion inside app"
            }
            Self::Integrations => {
                "mcp servers maestro ui testing music gentle stream player instruments soundfont external tools integrations"
            }
            Self::RemoteAccess => {
                "remote access host hosting listen listening address port reach reachable pair pairing code qr link phone paired devices revoke connections network lan vpn tailscale"
            }
            Self::Notifications => {
                "notification notifications sounds alert alerts toggle status turn ended needs you context threshold water hydration reminder frequency preview"
            }
            Self::Updates => {
                "update upgrade versions app gentle shell engram release install notes changelog history what's new check github restart desktop rpc"
            }
            Self::Extensions => {
                "package packages extension extensions install remove npm git local updates version management advanced"
            }
            Self::About => {
                "about credits authors contributors thanks people license licenses mit third-party third party open source repository repo github issues bug feedback"
            }
        }
    }

    pub fn matches_query(self, query: &str) -> bool {
        let searchable = format!(
            "{} {} {}",
            self.label(),
            self.description(),
            self.keywords()
        )
        .to_lowercase();

        query
            .split_whitespace()
            .all(|word| searchable.contains(&word.to_lowercase()))
    }
}

fn search_field(filter: &Entity<InputState>, query: &str, cx: &mut Context<SettingsView>) -> Div {
    ui::field()
        .w_full()
        .child(Icon::new(IconName::Search).small().text_color(ui::faint()))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(Input::new(filter).appearance(false).small()),
        )
        .when(!query.is_empty(), |field| {
            field.child(
                Button::new("settings-search-clear")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::X))
                    .tooltip("Clear settings search")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.settings_search.update(cx, |state, cx| {
                            state.set_value("", window, cx);
                        });
                        cx.notify();
                    })),
            )
        })
}

fn navigation_items(selected: SettingsPage, query: &str, cx: &mut Context<SettingsView>) -> Div {
    let matches: Vec<_> = SettingsPage::ALL
        .into_iter()
        .filter(|page| page.matches_query(query))
        .collect();

    v_flex()
        .gap_1()
        .when(matches.is_empty(), |list| {
            list.child(
                div()
                    .p_3()
                    .text_xs()
                    .text_color(ui::muted())
                    .child("No matching settings. Try another term."),
            )
        })
        .children(matches.into_iter().map(|page| {
            let active = page == selected;
            div()
                .id(page.id())
                .w_full()
                .rounded_md()
                .cursor_pointer()
                .hover(|row| row.bg(ui::surface_hover()))
                .when(active, |row| row.bg(ui::accent().opacity(0.12)))
                .on_click(cx.listener(move |this, _, _, cx| this.navigate_to(page, cx)))
                .child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .py_2()
                        .child(
                            div()
                                .w(rems(3. / 16.))
                                .h(rems(20. / 16.))
                                .rounded_full()
                                .bg(if active {
                                    ui::accent()
                                } else {
                                    gpui_kit::transparent_black()
                                }),
                        )
                        .child(Icon::new(page.icon()).small().text_color(if active {
                            ui::accent()
                        } else {
                            ui::muted()
                        }))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_sm()
                                .text_color(if active { ui::fg() } else { ui::muted() })
                                .when(active, |title| title.font_weight(FontWeight::SEMIBOLD))
                                .child(page.label()),
                        ),
                )
        }))
}

/// Persistent desktop navigation with inline search.
pub(super) fn sidebar(
    selected: SettingsPage,
    filter: &Entity<InputState>,
    cx: &mut Context<SettingsView>,
) -> impl IntoElement {
    let query = filter.read(cx).value().to_string();

    v_flex()
        .id("settings-navigation")
        .w(rems(220. / 16.))
        .h_full()
        .flex_shrink_0()
        .min_h_0()
        .bg(ui::surface())
        .child(
            v_flex()
                .px_3()
                .pt_4()
                .pb_3()
                .gap_2()
                .child(ui::section_label("Categories"))
                .child(search_field(filter, &query, cx)),
        )
        .child(
            v_flex()
                .id("settings-navigation-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px_2()
                .pb_2()
                .child(navigation_items(selected, &query, cx)),
        )
}

/// When the window is narrow, replace the left rail with an inline selector.
/// The same search field and navigation actions are reused in both layouts.
pub(super) fn compact(
    selected: SettingsPage,
    filter: &Entity<InputState>,
    expanded: bool,
    cx: &mut Context<SettingsView>,
) -> Div {
    let query = filter.read(cx).value().to_string();

    v_flex()
        .gap_2()
        .px_3()
        .pt_3()
        .pb_2()
        .child(
            Button::new("settings-compact-picker")
                .ghost()
                .small()
                .icon(Icon::new(IconName::ChevronDown))
                .label(format!("Category: {}", selected.label()))
                .tooltip("Choose a configuration category")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.compact_categories_open = !this.compact_categories_open;
                    cx.notify();
                })),
        )
        .when(expanded, |panel| {
            panel.child(search_field(filter, &query, cx)).child(
                div()
                    .id("settings-compact-scroll")
                    .max_h(rems(260. / 16.))
                    .overflow_y_scroll()
                    .child(navigation_items(selected, &query, cx)),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::SettingsPage;

    #[test]
    fn categories_have_unique_ids_and_user_facing_labels() {
        let mut ids = std::collections::HashSet::new();

        for page in SettingsPage::ALL {
            assert!(ids.insert(page.id()), "duplicate settings page id");
            assert!(!page.label().is_empty(), "settings page without label");
            assert!(
                !page.description().is_empty(),
                "settings page without description"
            );
        }
        assert_eq!(ids.len(), 12);
        assert_eq!(SettingsPage::ALL[2], SettingsPage::Keyboard);
        assert_eq!(SettingsPage::ALL[7], SettingsPage::RemoteAccess);
        assert_eq!(SettingsPage::ALL[9], SettingsPage::Extensions);
        assert_eq!(SettingsPage::ALL[10], SettingsPage::Updates);
        assert_eq!(SettingsPage::ALL[11], SettingsPage::About);
        assert!(SettingsPage::Keyboard.matches_query("hotkeys"));
    }

    #[test]
    fn searching_for_credits_or_licenses_lands_on_about() {
        for query in ["about", "credits", "contributors", "license", "third-party"] {
            let first = SettingsPage::ALL
                .into_iter()
                .find(|page| page.matches_query(query));
            assert_eq!(first, Some(SettingsPage::About), "{query:?}");
        }
    }

    #[test]
    fn every_category_can_be_found_by_its_display_name() {
        for page in SettingsPage::ALL {
            assert!(
                page.matches_query(page.label()),
                "{} must remain discoverable",
                page.label()
            );
            assert!(
                page.matches_query(&page.label().to_ascii_uppercase()),
                "{} must match case-insensitively",
                page.label()
            );
        }
    }

    #[test]
    fn search_requires_all_terms_and_ignores_whitespace_and_case() {
        assert!(SettingsPage::Appearance.matches_query("  ThEmE   WINDOW  "));
        assert!(SettingsPage::Notifications.matches_query("HYDRATION water"));
        assert!(SettingsPage::Models.matches_query("thinking provider"));
        assert!(!SettingsPage::Appearance.matches_query("theme no-such-option"));
        assert!(!SettingsPage::Extensions.matches_query("theme"));
        assert!(!SettingsPage::Appearance.matches_query("vim keys"));
        assert!(!SettingsPage::Appearance.matches_query("keymap"));
        assert!(!SettingsPage::General.matches_query("this-setting-does-not-exist"));

        // Empty search returns all categories, so clearing it restores the rail.
        for page in SettingsPage::ALL {
            assert!(page.matches_query(""));
            assert!(page.matches_query("  \t "));
        }
    }

    #[test]
    fn moved_settings_are_discoverable_in_their_new_categories() {
        let locations = [
            ("water reminder", SettingsPage::Notifications),
            ("hydration", SettingsPage::Notifications),
            ("claude bridge", SettingsPage::Models),
            ("profiles", SettingsPage::Models),
            ("manage profiles", SettingsPage::Models),
            ("mcp servers", SettingsPage::Integrations),
            ("maestro", SettingsPage::Integrations),
            ("terminal theme", SettingsPage::Appearance),
            ("banner", SettingsPage::Appearance),
            ("scene motion", SettingsPage::Appearance),
            ("ffmpeg", SettingsPage::Devices),
            ("agent ui", SettingsPage::Agents),
            ("packages npm", SettingsPage::Extensions),
            ("engram", SettingsPage::Updates),
            ("vim keys", SettingsPage::Keyboard),
            ("keymap", SettingsPage::Keyboard),
            ("leader", SettingsPage::Keyboard),
        ];
        for (query, owner) in locations {
            assert!(
                owner.matches_query(query),
                "{query:?} must locate {}",
                owner.label()
            );
        }
        assert!(!SettingsPage::Agents.matches_query("hydration"));
        assert!(!SettingsPage::Integrations.matches_query("claude bridge"));
        assert!(!SettingsPage::Extensions.matches_query("theme"));
    }

    #[test]
    fn search_finds_options_by_category_and_setting_name() {
        for term in ["tabs", "vertical", "horizontal", "placement"] {
            assert!(SettingsPage::Appearance.matches_query(term));
        }
        for term in ["panels", "sidebar", "files", "icon rail", "compact"] {
            assert!(SettingsPage::Appearance.matches_query(term));
        }
        assert!(SettingsPage::Appearance.matches_query("window transparency"));
        for term in ["blur", "opacity", "contrast"] {
            assert!(SettingsPage::Appearance.matches_query(term));
        }
        assert!(SettingsPage::Appearance.matches_query("THEME"));
        assert!(SettingsPage::Models.matches_query("claude bridge"));
        assert!(SettingsPage::Extensions.matches_query("install npm"));
        assert!(SettingsPage::Updates.matches_query("engram version"));
        assert!(SettingsPage::General.matches_query("setup"));
        assert!(!SettingsPage::Devices.matches_query("theme"));
        assert!(
            SettingsPage::ALL
                .iter()
                .all(|page| page.matches_query("  "))
        );
    }

    #[test]
    fn searching_for_remote_access_lands_on_its_page() {
        for query in [
            "remote access",
            "host",
            "pairing",
            "qr code",
            "paired devices",
            "revoke",
            "listen port",
        ] {
            let first = SettingsPage::ALL
                .into_iter()
                .find(|page| page.matches_query(query));
            assert_eq!(first, Some(SettingsPage::RemoteAccess), "{query:?}");
        }
    }

    #[test]
    fn where_agents_run_and_devices_keep_their_first_matches() {
        for (query, owner) in [
            ("remote vm", SettingsPage::General),
            ("wsl", SettingsPage::General),
            ("where agents run", SettingsPage::General),
            ("devices", SettingsPage::Devices),
            ("phone", SettingsPage::Devices),
            ("mcp servers", SettingsPage::Integrations),
            ("notifications", SettingsPage::Notifications),
        ] {
            let first = SettingsPage::ALL
                .into_iter()
                .find(|page| page.matches_query(query));
            assert_eq!(first, Some(owner), "{query:?}");
        }
    }

    #[test]
    fn the_browser_choice_is_found_under_devices_first() {
        for query in ["browser", "open pages", "firefox", "inside app", "safari"] {
            let first = SettingsPage::ALL
                .into_iter()
                .find(|page| page.matches_query(query));
            assert_eq!(first, Some(SettingsPage::Devices), "{query:?}");
        }
    }
}
