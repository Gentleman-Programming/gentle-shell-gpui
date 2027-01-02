//! Keyboard section for Configuration → Keyboard: Vim keys, the keymap file,
//! and every action with its keys, changed through `keymap.json`.

use crate::shared::button::ActionButton;
use gentle_core::keymap::{self as core_keymap, ActionRow, Edit, Source};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Icon, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::layout::{Tone, actions, note, row, section, section_described, setting, switch};
use super::{SettingsEvent, SettingsView};
use crate::shared::{command_key, keymap, language, ui, vim_keys};
use gentle_core::command_key::{CommandKey, Desktop};

/// The shortcuts list: its search, the key capture and the last save's
/// error.
pub(super) struct KeymapUi {
    search: Entity<InputState>,
    query: String,
    capture: Option<Capture>,
    /// Why the last change wasn't saved (a file that can't be parsed, a
    /// write that failed).
    error: Option<String>,
    _search_subscription: Subscription,
}

/// "Change" waiting for the new keys of one action.
struct Capture {
    action: String,
    label: String,
    /// The context the entry is written in.
    context: Option<String>,
    keys: Option<String>,
    /// What those keys run now, when something else does.
    conflict: Option<String>,
    /// The leader key itself, not an action: one keystroke, written as the
    /// file's `leader`.
    leader: bool,
    /// The action's shortcuts as they will be saved: the ones it had when the
    /// change began, less the chips removed, plus each chord captured.
    shortcuts: Vec<String>,
}

impl KeymapUi {
    pub(super) fn new(window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        let search = cx.new(|cx| {
            InputState::new(window, cx).placeholder(language::text(cx, "settings.keyboard.search"))
        });
        let search_subscription = cx.subscribe(&search, |this, input, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                this.keymap.query = input.read(cx).value().to_string();
                cx.notify();
            }
        });
        Self {
            search,
            query: String::new(),
            capture: None,
            error: None,
            _search_subscription: search_subscription,
        }
    }

    /// A language chosen later: the shortcuts search keeps the prompt it was
    /// made with until it is given the new one.
    pub(super) fn refresh_placeholder(
        &mut self,
        window: &mut Window,
        cx: &mut Context<SettingsView>,
    ) {
        let search = language::text(cx, "settings.keyboard.search");
        self.search
            .update(cx, |state, cx| state.set_placeholder(search, window, cx));
    }

    /// Leaving the page stops waiting for keys.
    pub(super) fn cancel_capture(&mut self) {
        self.capture = None;
    }
}

/// `cmd-shift-b ctrl-space f` as the platform shows keys (`⌘⇧B ⌃Space F`).
fn display_keys(keys: &str) -> String {
    let os = if cfg!(target_os = "macos") {
        OperatingSystem::Mac
    } else if cfg!(target_os = "windows") {
        OperatingSystem::Windows
    } else {
        OperatingSystem::Linux
    };
    keys.split_whitespace()
        .map(|stroke| {
            Keystroke::parse_with_os(stroke, os)
                .map(|k| k.display(os).to_string())
                .unwrap_or_else(|_| stroke.to_string())
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// An action's name in the interface language; the id stays as it is.
fn action_title(row: &ActionRow, cx: &App) -> String {
    language::text_or(cx, &core_keymap::action_text_key(&row.action), &row.label)
}

/// Configuration › Keyboard's command key: Ctrl or Super for the app's
/// shortcuts, and the Super chords this desktop keeps for itself.
fn command_key_setting(cx: &mut Context<SettingsView>) -> Div {
    let (chosen, desktop) = command_key::current(cx);
    let labels = [
        language::text(cx, "settings.keyboard.command_key.ctrl"),
        language::text(cx, "settings.keyboard.command_key.super"),
    ];
    let reserved = match desktop {
        Desktop::Gnome => "settings.keyboard.command_key.reserved.gnome",
        Desktop::Kde => "settings.keyboard.command_key.reserved.kde",
        Desktop::Linux | Desktop::Mac | Desktop::Windows => {
            "settings.keyboard.command_key.reserved.linux"
        }
    };
    v_flex()
        .child(setting(
            language::text(cx, "settings.keyboard.command_key"),
            Some(language::text(cx, "settings.keyboard.command_key.hint").into()),
            ui::segmented(
                "command-key",
                language::text(cx, "settings.keyboard.command_key"),
                &labels,
                CommandKey::ALL.iter().position(|key| *key == chosen),
                cx.listener(|_, index: &usize, _, cx| {
                    command_key::set(CommandKey::ALL[*index], cx);
                    cx.notify();
                }),
            ),
        ))
        .child(
            div()
                .pb_3()
                .child(note(Tone::Info, language::text(cx, reserved))),
        )
}

impl SettingsView {
    /// One keystroke while "Change" waits: Esc cancels, a modifier alone
    /// waits for its key, anything else becomes the new keys. Returns
    /// whether the keystroke was taken.
    pub(super) fn capture_key(&mut self, keystroke: &Keystroke, cx: &mut Context<Self>) -> bool {
        if self.keymap.capture.is_none() {
            return false;
        }
        if keystroke.is_modifier_key() {
            return true;
        }
        if keystroke.key == "escape" && !keystroke.modifiers.modified() {
            self.keymap.capture = None;
            cx.notify();
            return true;
        }
        // `cmd-` names the platform key on every system.
        let stroke = keystroke.unparse(OperatingSystem::Mac);
        let leader = crate::app::leader(cx);
        let live = crate::app::live_keymap(cx);
        if let Some(capture) = self.keymap.capture.as_mut() {
            let bound: Vec<_> = live
                .defaults
                .iter()
                .cloned()
                .chain(live.user.iter().filter_map(|u| {
                    Some(core_keymap::DefaultKey {
                        keys: u.keys.clone(),
                        action: u.action.clone()?,
                        context: u.context.clone(),
                    })
                }))
                .collect();
            if capture.leader {
                capture.conflict =
                    core_keymap::leader_warning(&stroke, &bound).map(|i| i.describe());
                capture.keys = Some(stroke);
            } else {
                let keys =
                    core_keymap::capture_next(capture.keys.as_deref(), &stroke, leader.as_deref());
                capture.conflict = core_keymap::conflict(
                    &capture.action,
                    &keys,
                    capture.context.as_deref(),
                    &live.defaults,
                    &live.user,
                );
                capture.keys = Some(keys.clone());
                // A whole chord joins the list (once); the leader alone still
                // waits for its key.
                let lone_leader = leader.as_deref().is_some_and(|leader| {
                    keys.split_whitespace().count() == 1 && core_keymap::same_keys(&keys, leader)
                });
                if !lone_leader
                    && !capture
                        .shortcuts
                        .iter()
                        .any(|listed| core_keymap::same_keys(listed, &keys))
                {
                    capture.shortcuts.push(keys);
                }
            }
        }
        cx.notify();
        true
    }

    fn start_capture(&mut self, row: &ActionRow, cx: &mut Context<Self>) {
        self.keymap.error = None;
        self.keymap.capture = Some(Capture {
            action: row.action.clone(),
            label: action_title(row, cx),
            context: row.context.clone(),
            keys: None,
            conflict: None,
            leader: false,
            shortcuts: row.keys.iter().map(|key| key.keys.clone()).collect(),
        });
        cx.notify();
    }

    /// "Change" waiting for the new leader key.
    fn start_leader_capture(&mut self, cx: &mut Context<SettingsView>) {
        self.keymap.error = None;
        self.keymap.capture = Some(Capture {
            action: String::new(),
            label: language::text(cx, "settings.keyboard.shortcuts.leader_key"),
            context: None,
            keys: None,
            conflict: None,
            leader: true,
            shortcuts: Vec::new(),
        });
        cx.notify();
    }

    /// Writes `leader` as the file's leader key and reloads the keymap.
    fn save_leader(&mut self, leader: &str, cx: &mut Context<Self>) {
        let current = crate::app::leader(cx);
        let saved = keymap::edit(
            || crate::app::keymap_template(&current, cx),
            |text| core_keymap::edit_leader(text, leader),
        );
        self.finish_edit(saved, cx);
    }

    /// A save's outcome: a reload when it worked, the reason when not.
    fn finish_edit(&mut self, saved: Result<(), String>, cx: &mut Context<Self>) {
        match saved {
            Ok(()) => {
                self.keymap.error = None;
                self.keymap.capture = None;
                cx.emit(SettingsEvent::ReloadKeymap);
            }
            Err(e) => self.keymap.error = Some(e),
        }
        cx.notify();
    }

    /// Writes the change into `keymap.json` (created from the template when
    /// missing) and reloads the keymap; a file that can't be parsed is left
    /// alone and the reason shown.
    fn save_keymap_edit(&mut self, action: &str, edit: Edit, cx: &mut Context<Self>) {
        let leader = crate::app::leader(cx);
        let live = crate::app::live_keymap(cx);
        let saved = keymap::edit(
            || crate::app::keymap_template(&leader, cx),
            |text| core_keymap::edit(text, action, &edit, &live.defaults),
        );
        self.finish_edit(saved, cx);
    }

    pub(super) fn keyboard_section(&self, cx: &mut Context<Self>) -> Div {
        let enabled = vim_keys::enabled(cx);
        let path = keymap::path()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| language::text(cx, "settings.keyboard.no_data_folder"));
        section(
            IconName::Keyboard,
            language::text(cx, "settings.keyboard.section"),
        )
        // Linux only: ⌘ on a Mac, and Windows keeps Win with any letter or
        // digit for itself, so there the app's shortcuts stay on Ctrl.
        .when(
            command_key::current(cx).1.chooses_command_key(),
            |section| section.child(command_key_setting(cx)),
        )
        .child(setting(
            language::text(cx, "settings.keyboard.vim_keys"),
            Some(language::text(cx, "settings.keyboard.vim_hint").into()),
            switch(
                "vim-keys",
                enabled,
                cx.listener(|_, on: &bool, _, cx| vim_keys::set_enabled(*on, cx)),
            ),
        ))
        .child(row(
            language::text(cx, "settings.keyboard.keymap_file"),
            path,
        ))
        .child(
            actions()
                .child(
                    ActionButton::new("settings-reload-keymap")
                        .secondary()
                        .small()
                        .icon(Icon::new(IconName::RefreshCw))
                        .label(language::text(cx, "settings.keyboard.reload_keymap"))
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(SettingsEvent::ReloadKeymap))),
                )
                .child(
                    ActionButton::new("settings-open-keymap")
                        .primary()
                        .small()
                        .icon(Icon::new(IconName::ExternalLink))
                        .label(language::text(cx, "settings.keyboard.open_keymap"))
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(SettingsEvent::OpenKeymap))),
                ),
        )
    }

    /// Every action a shortcut can run, with its keys now: the app's
    /// defaults, and what the user's `keymap.json` changed.
    pub(super) fn shortcuts_section(&self, cx: &mut Context<Self>) -> Div {
        let live = crate::app::live_keymap(cx);
        let rows: Vec<ActionRow> = core_keymap::rows(&live.actions, &live.defaults, &live.user)
            .into_iter()
            .filter(|row| {
                // The English name matches too, in any interface language.
                row.matches(&self.keymap.query)
                    || ActionRow {
                        label: action_title(row, cx),
                        ..row.clone()
                    }
                    .matches(&self.keymap.query)
            })
            .collect();
        let mut body = section_described(
            IconName::Command,
            language::text(cx, "settings.keyboard.shortcuts.section"),
            language::text(cx, "settings.keyboard.shortcuts.note"),
        )
        .child(
            div().pt_2().child(
                ui::field()
                    .child(Icon::new(IconName::Search).small().text_color(ui::faint()))
                    .child(Input::new(&self.keymap.search).appearance(false).small()),
            ),
        );
        if let Some(error) = &self.keymap.error {
            body = body.child(
                v_flex()
                    .pt_2()
                    .child(note(Tone::Danger, error.clone()))
                    .child(
                        actions().mt_2().child(
                            ActionButton::new("shortcuts-open-keymap")
                                .secondary()
                                .small()
                                .label(language::text(cx, "settings.keyboard.open_keymap"))
                                .on_click(
                                    cx.listener(|_, _, _, cx| cx.emit(SettingsEvent::OpenKeymap)),
                                ),
                        ),
                    ),
            );
        }
        // The box that waits for keys opens under the row being changed; a
        // search that hides that row leaves it above the list.
        let capture = self.keymap.capture.as_ref();
        let in_list = capture.is_some_and(|c| rows.iter().any(|row| row.action == c.action));
        if let Some(capture) = capture.filter(|_| !in_list) {
            body = body.child(self.capture_panel(capture, cx));
        }
        if rows.is_empty() {
            return body.child(div().pt_2().child(note(
                Tone::Info,
                language::text(cx, "settings.keyboard.no_match"),
            )));
        }
        let mut list = v_flex().pt_2().child(self.leader_row(cx));
        for row in rows {
            let under = capture.filter(|c| c.action == row.action);
            list = list.child(self.shortcut_row(row, cx));
            if let Some(capture) = under {
                list = list.child(div().px_3().pb_2().child(self.capture_panel(capture, cx)));
            }
        }
        body.child(list)
    }

    fn capture_panel(&self, capture: &Capture, cx: &mut Context<Self>) -> Div {
        let keys = capture.keys.clone();
        let action = capture.action.clone();
        let capture_leader = capture.leader;
        let shortcuts = capture.shortcuts.clone();
        v_flex()
            .debug_selector(|| "shortcut-capture".into())
            .mt_2()
            .p_3()
            .gap_2()
            .rounded_lg()
            .bg(ui::well())
            .child(div().text_sm().text_color(ui::fg()).child(format!(
                "{} {}",
                language::text(cx, "settings.keyboard.shortcuts.press_keys"),
                capture.label
            )))
            .child(
                h_flex().gap_2().items_center().child(match &keys {
                    Some(keys) => ui::kbd(display_keys(keys)).into_any_element(),
                    None => div()
                        .text_xs()
                        .text_color(ui::faint())
                        .child(language::text(cx, "settings.keyboard.shortcuts.waiting"))
                        .into_any_element(),
                }),
            )
            .when(!capture_leader, |panel| {
                let live = crate::app::live_keymap(cx);
                let mut chips: Vec<AnyElement> = Vec::new();
                for (index, keys) in shortcuts.iter().enumerate() {
                    let (in_use, duplicate) =
                        self.chip_notes(capture, &shortcuts, index, keys, &live, cx);
                    chips.push(
                        self.shortcut_chip(&action, index, keys, in_use, duplicate, cx)
                            .into_any_element(),
                    );
                }
                panel.child(h_flex().flex_wrap().gap_1().items_center().children(chips))
            })
            .when_some(capture.conflict.clone(), |panel, conflict| {
                panel.child(note(Tone::Warning, conflict))
            })
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        ui::key_button("shortcut-capture-esc", "esc")
                            .debug_selector(|| "shortcut-capture-cancel".into())
                            .aria_label(language::text(cx, "settings.keyboard.shortcuts.cancel"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.keymap.capture = None;
                                cx.notify();
                            }))
                            .test_support(),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(ui::muted())
                            .child(language::text(cx, "settings.keyboard.shortcuts.cancel")),
                    )
                    .child(div().flex_1())
                    .child(
                        ActionButton::new("shortcut-capture-save")
                            .debug_selector(|| "shortcut-capture-save".into())
                            .primary()
                            .small()
                            .label(language::text(cx, "settings.keyboard.shortcuts.save"))
                            .disabled(capture_leader && keys.is_none())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if capture_leader {
                                    if let Some(keys) = keys.clone() {
                                        this.save_leader(&keys, cx);
                                    }
                                } else {
                                    this.save_keymap_edit(
                                        &action,
                                        Edit::Set(shortcuts.clone()),
                                        cx,
                                    );
                                }
                            })),
                    ),
            )
    }

    /// What the chip at `index` says under its keys: the other actions that
    /// run them where the change applies (the context too when it differs
    /// from the change's), in the words the rows name them; and whether an
    /// earlier chip presses the same keys. `None` for either when not.
    fn chip_notes(
        &self,
        capture: &Capture,
        shortcuts: &[String],
        index: usize,
        keys: &str,
        live: &crate::app::LiveKeymap,
        cx: &App,
    ) -> (Option<String>, Option<String>) {
        let mut names: Vec<String> = Vec::new();
        for (holder, _) in core_keymap::page_holders(
            keys,
            capture.context.as_deref(),
            &capture.action,
            &live.defaults,
            &live.user,
        ) {
            let title = language::text_or(
                cx,
                &core_keymap::action_text_key(&holder.action),
                &core_keymap::action_label(&holder.action),
            );
            let name = match &holder.context {
                Some(context) if Some(context) != capture.context.as_ref() => format!(
                    "{title} ({} {context})",
                    language::text(cx, "settings.keyboard.shortcuts.in_context")
                ),
                _ => title,
            };
            if !names.contains(&name) {
                names.push(name);
            }
        }
        let in_use = (!names.is_empty()).then(|| {
            language::text(cx, "settings.keyboard.shortcuts.in_use_by")
                .replace("{actions}", &names.join(", "))
        });
        // Every chip of a group that presses the same keys, the first too.
        let duplicate = shortcuts
            .iter()
            .enumerate()
            .any(|(other, listed)| other != index && core_keymap::same_keys(listed, keys))
            .then(|| language::text(cx, "settings.keyboard.shortcuts.duplicated"));
        (in_use, duplicate)
    }

    /// One shortcut of the action while it is changed: its keys in a cap
    /// with an x that takes it out of the list to save, and under it what
    /// else runs those keys and a mark when an earlier chip repeats them.
    fn shortcut_chip(
        &self,
        action: &str,
        index: usize,
        keys: &str,
        in_use: Option<String>,
        duplicate: Option<String>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let action = action.to_string();
        let named = action.clone();
        let chip_action = action.clone();
        // Edged as in use when another action runs the keys too, or when the
        // chip repeats another one.
        let taken = in_use.is_some() || duplicate.is_some();
        let id = |what: &str| ElementId::Name(format!("shortcut-{what}-{action}-{index}").into());
        let note_line = |what: &'static str, warning: bool| {
            let named = named.clone();
            h_flex()
                .debug_selector(move || format!("shortcut-{what}-{named}-{index}"))
                .gap_1()
                .items_center()
                .text_xs()
                .text_color(ui::muted())
                .when(warning, |line| {
                    line.child(
                        Icon::new(IconName::TriangleAlert)
                            .xsmall()
                            .text_color(ui::warning()),
                    )
                })
        };
        v_flex()
            .gap_0p5()
            .child(
                h_flex()
                    .id(id("chip"))
                    .debug_selector(move || {
                        format!(
                            "shortcut-chip-{}-{chip_action}-{index}",
                            if taken { "in-use" } else { "free" }
                        )
                    })
                    .items_center()
                    .gap_0p5()
                    .pl_1p5()
                    .rounded_md()
                    .border_1()
                    .border_color(if taken {
                        ui::danger()
                    } else {
                        ui::border_strong()
                    })
                    .bg(ui::surface())
                    .font_family(ui::mono())
                    .text_size(ui::code_rems(10.5))
                    .text_color(ui::fg())
                    .child(display_keys(keys))
                    .child(
                        ActionButton::new(id("remove"))
                            .debug_selector(move || format!("shortcut-remove-{action}-{index}"))
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::X))
                            .tooltip(language::text(cx, "settings.keyboard.shortcuts.remove"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(capture) = this.keymap.capture.as_mut() {
                                    capture.shortcuts.remove(index);
                                }
                                cx.notify();
                            })),
                    ),
            )
            .when_some(in_use, |chip, text| {
                chip.child(note_line("in-use", false).child(text))
            })
            .when_some(duplicate, |chip, text| {
                chip.child(note_line("duplicate", true).child(text))
            })
    }

    /// The leader key above the shortcuts: what it is now, a change that
    /// waits for one keystroke, and the way back to the default.
    fn leader_row(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let leader = crate::app::leader(cx);
        let default = leader.as_deref() == Some(core_keymap::DEFAULT_LEADER);
        h_flex()
            .id("shortcut-leader-row")
            .role(Role::Button)
            .aria_label(language::text(cx, "settings.keyboard.shortcuts.leader_key"))
            .debug_selector(|| "shortcut-row-leader".into())
            .px_3()
            .py_2()
            .gap_4()
            .items_center()
            .rounded_lg()
            .border_1()
            .border_color(gpui_kit::transparent_black())
            .cursor_pointer()
            .hover(|s| s.bg(ui::surface_hover()))
            .on_click(cx.listener(|this, _, _, cx| this.start_leader_capture(cx)))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .text_color(ui::fg())
                            .child(language::text(cx, "settings.keyboard.shortcuts.leader_key")),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(ui::muted())
                            .child(language::text(
                                cx,
                                "settings.keyboard.shortcuts.leader_hint",
                            )),
                    ),
            )
            .child(
                h_flex()
                    .flex_none()
                    .justify_end()
                    .child(ui::kbd(display_keys(leader.as_deref().unwrap_or("")))),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap_0p5()
                    .child(
                        ActionButton::new("shortcut-leader-change")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::Pencil))
                            .tooltip(language::text(cx, "settings.keyboard.shortcuts.change"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.start_leader_capture(cx);
                            })),
                    )
                    .child(
                        ActionButton::new("shortcut-leader-reset")
                            .debug_selector(|| "shortcut-leader-reset".into())
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::Undo2))
                            .disabled(default)
                            .tooltip(language::text(
                                cx,
                                "settings.keyboard.shortcuts.leader_reset",
                            ))
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.save_leader(core_keymap::DEFAULT_LEADER, cx);
                            })),
                    ),
            )
            .test_support()
    }

    fn shortcut_row(&self, row: ActionRow, cx: &mut Context<Self>) -> impl IntoElement {
        let action = row.action.clone();
        let id = move |what: &str| ElementId::Name(format!("shortcut-{what}-{action}").into());
        let capturing = self
            .keymap
            .capture
            .as_ref()
            .is_some_and(|c| c.action == row.action);
        let mut name = row.action.clone();
        if let Some(context) = &row.context {
            name.push_str(&format!(
                " · {} {context}",
                language::text(cx, "settings.keyboard.shortcuts.in_context")
            ));
        }
        let keys = if row.keys.is_empty() {
            vec![
                div()
                    .text_xs()
                    .text_color(ui::faint())
                    .child(language::text(cx, "settings.keyboard.shortcuts.no_keys"))
                    .into_any_element(),
            ]
        } else {
            let live = crate::app::live_keymap(cx);
            row.keys
                .iter()
                .enumerate()
                .map(|(index, key)| {
                    // Edged as in use when another action (never the text field's
                    // own) runs these keys in any context, or, for a user's key, when
                    // its entry took over another action's default.
                    let in_use = !core_keymap::page_holders(
                        &key.keys,
                        None,
                        &row.action,
                        &live.defaults,
                        &live.user,
                    )
                    .is_empty()
                        || (key.source == Source::User
                            && !core_keymap::displaced_defaults(
                                &key.keys,
                                key.context.as_deref(),
                                &row.action,
                                &live.defaults,
                            )
                            .is_empty());
                    let cap = ui::kbd(display_keys(&key.keys)).debug_selector({
                        let action = row.action.clone();
                        move || {
                            format!(
                                "shortcut-key-{}-{action}-{index}",
                                if in_use { "in-use" } else { "free" }
                            )
                        }
                    });
                    match key.source {
                        Source::Default if in_use => cap.border_color(ui::danger()),
                        Source::Default => cap,
                        Source::User if in_use => {
                            cap.border_color(ui::danger()).text_color(ui::fg())
                        }
                        Source::User => cap.border_color(ui::champagne()).text_color(ui::fg()),
                    }
                    .into_any_element()
                })
                .collect()
        };
        let reset_row = row.clone();
        let unbind_row = row.clone();
        let change_row = row.clone();
        let customized = row.customized;
        // Reset also wakes when another action's entry sits on this action's
        // default keys: it is the way back to them.
        let resettable = customized || {
            let live = crate::app::live_keymap(cx);
            core_keymap::reset_removes(&row.action, &live.defaults, &live.user)
        };
        let bound = !row.keys.is_empty();
        // One line per action: its name (and the id under it), its keys, and
        // its tools as quiet icons; the row lights up under the mouse, and
        // a click anywhere on it (as on the pencil) waits for new keys, edged
        // with the accent while it does.
        h_flex()
            .id(id("row"))
            .role(Role::Button)
            .aria_label(action_title(&row, cx))
            .debug_selector({
                let action = row.action.clone();
                move || format!("shortcut-row-{action}")
            })
            .px_3()
            .py_2()
            .gap_4()
            .items_center()
            .rounded_lg()
            .border_1()
            .cursor_pointer()
            .on_click(cx.listener({
                let row = row.clone();
                move |this, _, _, cx| this.start_capture(&row, cx)
            }))
            .map(|r| {
                if capturing {
                    r.bg(ui::accent().opacity(0.08))
                        .border_color(ui::accent().opacity(0.45))
                } else {
                    r.border_color(gpui_kit::transparent_black())
                        .hover(|s| s.bg(ui::surface_hover()))
                }
            })
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        h_flex()
                            .gap_2()
                            .min_w_0()
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_sm()
                                    .text_color(ui::fg())
                                    .child(action_title(&row, cx)),
                            )
                            .when(customized, |r| {
                                r.child(
                                    ui::chip(
                                        language::text(cx, "settings.keyboard.shortcuts.custom"),
                                        ui::accent(),
                                    )
                                    .flex_none(),
                                )
                            }),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_family(ui::mono())
                            .text_size(ui::code_rems(10.5))
                            .text_color(ui::faint())
                            .child(name),
                    )
                    .when(row.action == "gentle::ToggleFloatingTerminal", |column| {
                        column.child(
                            div()
                                .text_xs()
                                .text_color(ui::muted())
                                .child(language::text(
                                    cx,
                                    "settings.keyboard.shortcuts.floating_terminal",
                                )),
                        )
                    }),
            )
            .child(
                h_flex()
                    .flex_none()
                    .max_w(relative(0.45))
                    .flex_wrap()
                    .justify_end()
                    .gap_1()
                    .children(keys),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap_0p5()
                    .child(
                        ActionButton::new(id("change"))
                            .ghost()
                            .xsmall()
                            .selected(capturing)
                            .icon(Icon::new(IconName::Pencil))
                            .tooltip(language::text(cx, "settings.keyboard.shortcuts.change"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.start_capture(&change_row, cx);
                            })),
                    )
                    .child(
                        ActionButton::new(id("reset"))
                            .debug_selector({
                                let action = row.action.clone();
                                move || format!("shortcut-reset-{action}")
                            })
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::Undo2))
                            .disabled(!resettable)
                            .tooltip(format!(
                                "{}: {}",
                                language::text(cx, "settings.keyboard.shortcuts.reset"),
                                language::text(cx, "settings.keyboard.shortcuts.reset_tooltip")
                            ))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.save_keymap_edit(&reset_row.action, Edit::Reset, cx);
                            })),
                    )
                    .child(
                        ActionButton::new(id("unbind"))
                            .debug_selector({
                                let action = row.action.clone();
                                move || format!("shortcut-unbind-{action}")
                            })
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::Unlink))
                            .disabled(!bound)
                            .tooltip(format!(
                                "{}: {}",
                                language::text(cx, "settings.keyboard.shortcuts.unbind"),
                                language::text(cx, "settings.keyboard.shortcuts.unbind_tooltip")
                            ))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.save_keymap_edit(&unbind_row.action, Edit::Unbind, cx);
                            })),
                    ),
            )
            .test_support()
    }
}

#[cfg(all(test, unix))]
mod capture_tests {
    use super::core_keymap;
    use gpui_kit::{Modifiers, TestAppContext, VisualTestContext, px, size};

    /// Changing the leader from the Shortcuts page writes it to keymap.json
    /// only on Save, and every place that shows the leader follows: the row
    /// above the shortcuts, a leader-prefixed shortcut's keys, the app's
    /// leader.
    #[gpui::test]
    fn changing_the_leader_key_reaches_every_shortcut(cx: &mut TestAppContext) {
        use crate::features::workspace::{isolated_with_shell, settings_capture_window};
        const NAME: &str = "features::settings::keyboard::capture_tests::changing_the_leader_key_reaches_every_shortcut";
        if isolated_with_shell(NAME, false) {
            return;
        }
        let path = crate::shared::keymap::path().unwrap();
        assert!(!path.exists(), "an isolated copy starts without a keymap");
        let (settings, mut cx) = settings_capture_window(cx);
        let shown = |cx: &VisualTestContext| {
            settings.read_with(cx, |s, _| {
                s.keymap.capture.as_ref().and_then(|c| c.keys.clone())
            })
        };
        let compact_sidebar_keys = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let live = crate::app::live_keymap(cx);
                core_keymap::rows(&live.actions, &live.defaults, &live.user)
                    .into_iter()
                    .find(|row| row.action == "gentle::ToggleCompactSidebar")
                    .unwrap()
                    .keys
                    .into_iter()
                    .map(|key| key.keys)
                    .collect::<Vec<String>>()
            })
        };
        cx.update(|window, cx| {
            settings.update(cx, |this, cx| {
                this.show_hotkeys(cx);
                this.start_leader_capture(cx); // Keyboard → Shortcuts → the leader's Change
            });
            let _ = window.draw(cx);
        });
        assert!(
            compact_sidebar_keys(&mut cx)
                .iter()
                .any(|k| k.starts_with("ctrl-space")),
            "the default leader"
        );
        cx.simulate_keystrokes("ctrl-tab");
        assert_eq!(shown(&cx).as_deref(), Some("ctrl-tab"));
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(!path.exists(), "no leader saved without Save");
        let save = cx.debug_bounds("shortcut-capture-save").unwrap().center();
        cx.simulate_click(save, Modifiers::none());
        cx.run_until_parked();
        let file = std::fs::read_to_string(&path).unwrap();
        assert!(file.contains("\"leader\": \"ctrl-tab\""), "{file}");
        assert_eq!(
            cx.update(|_, cx| crate::app::leader(cx)).as_deref(),
            Some("ctrl-tab")
        );
        let keys = compact_sidebar_keys(&mut cx);
        assert!(
            keys.iter().any(|k| k.starts_with("ctrl-tab")),
            "the shortcuts list follows: {keys:?}"
        );
        assert!(keys.iter().all(|k| !k.starts_with("ctrl-space")));

        // The way back.
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let reset = cx.debug_bounds("shortcut-leader-reset").unwrap().center();
        cx.simulate_click(reset, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| crate::app::leader(cx)).as_deref(),
            Some(core_keymap::DEFAULT_LEADER)
        );
        assert!(
            compact_sidebar_keys(&mut cx)
                .iter()
                .any(|k| k.starts_with("ctrl-space"))
        );
    }

    #[gpui::test]
    fn floating_terminal_keys_do_not_change_a_pending_shortcut(cx: &mut TestAppContext) {
        use crate::features::workspace::{isolated_with_shell, settings_capture_window};
        if isolated_with_shell(
            "features::settings::keyboard::capture_tests::floating_terminal_keys_do_not_change_a_pending_shortcut",
            true,
        ) {
            return;
        }
        let (settings, mut cx) = settings_capture_window(cx);
        cx.update(|window, cx| {
            settings.update(cx, |this, cx| {
                this.show_hotkeys(cx);
                let live = crate::app::live_keymap(cx);
                let row = core_keymap::rows(&live.actions, &live.defaults, &live.user)
                    .into_iter()
                    .find(|row| row.action == "gentle::ToggleFloatingTerminal")
                    .unwrap();
                this.start_capture(&row, cx); // Keyboard → Shortcuts → Change
            });
            let _ = window.draw(cx);
        });
        let button = cx.debug_bounds("title-floating-terminal").unwrap().center();
        let captured = |cx: &VisualTestContext| {
            settings.read_with(cx, |s, _| s.keymap.capture.as_ref().unwrap().keys.clone())
        };
        cx.simulate_keystrokes("f7");
        assert_eq!(captured(&cx).as_deref(), Some("f7"));
        // The title bar takes no click under a screen (#1179): its shortcut's
        // action opens the floating terminal over Configuration.
        cx.dispatch_action(crate::features::workspace::ToggleFloatingTerminal);
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(cx.debug_bounds("floating-terminal").is_some());
        cx.simulate_click(button, Modifiers::none()); // the modal backdrop covers this exact button
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            cx.debug_bounds("floating-terminal").is_some(),
            "click passed through the backdrop"
        );

        // Keystrokes, not simulate_input alone: both OS key dispatch and PTY
        // output must work while the pending shortcut remains intact.
        cx.simulate_keystrokes("p r i n t f space o k");
        cx.simulate_input(" > \"$TMPDIR/capture-result\"");
        cx.simulate_keystrokes("enter");
        assert_eq!(
            captured(&cx).as_deref(),
            Some("f7"),
            "shell key changed the pending shortcut"
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::fs::read_to_string(std::env::temp_dir().join("capture-result"))
            .as_deref()
            .ok()
            != Some("ok")
        {
            assert!(
                std::time::Instant::now() < deadline,
                "typed command did not reach the shell"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        cx.simulate_keystrokes("ctrl-`");
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(cx.debug_bounds("floating-terminal").is_none());
        cx.simulate_keystrokes("f8");
        assert_eq!(
            captured(&cx).as_deref(),
            Some("f8"),
            "Settings resumed its capture"
        );
        assert!(
            !crate::shared::keymap::path().unwrap().exists(),
            "no binding saved without Save"
        );
        cx.dispatch_action(crate::features::workspace::ToggleFloatingTerminal);
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            cx.debug_bounds("floating-terminal").is_some(),
            "the floating terminal opens again"
        );
        for (width, height) in [(720., 480.), (1280., 820.)] {
            for scale in [0.8, 1., 1.5] {
                // The workspace root reapplies the theme's font size each draw.
                cx.update(|_, cx| {
                    gpui_kit::component::Theme::global_mut(cx).font_size = px(16. * scale)
                });
                cx.simulate_resize(size(px(width), px(height)));
                cx.update(|window, cx| {
                    let _ = window.draw(cx);
                    assert_eq!(window.rem_size(), px(16. * scale));
                });
                let panel = cx.debug_bounds("floating-terminal").unwrap();
                let input = cx.debug_bounds("terminal-input").unwrap();
                let hide = cx.debug_bounds("floating-terminal-hide").unwrap();
                let expected = (44_f32 * 16. * scale).min(width - 24. * scale);
                assert!(
                    (f32::from(panel.size.width) - expected).abs() <= 2.,
                    "{width} @ {scale}: {panel:?}"
                );
                assert!(
                    panel.top() >= px(0.)
                        && panel.bottom() <= px(height)
                        && panel.left() >= px(0.)
                        && panel.right() <= px(width)
                );
                for control in [input, hide] {
                    assert!(control.size.width > px(0.) && control.size.height > px(0.));
                    assert!(
                        panel.contains(&control.origin)
                            && control.right() <= panel.right()
                            && control.bottom() <= panel.bottom()
                    );
                }
                assert!(
                    input.right() <= hide.left(),
                    "input obscured by hide control: {width} @ {scale}"
                );
            }
        }
        let hide = cx.debug_bounds("floating-terminal-hide").unwrap().center();
        cx.simulate_click(hide, Modifiers::none());
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(cx.debug_bounds("floating-terminal").is_none());
    }

    /// Keyboard → Shortcuts → Change on the Focus files row, as its row's
    /// click does; the search narrows the list to it first.
    fn start_change(settings: &gpui_kit::Entity<super::SettingsView>, cx: &mut VisualTestContext) {
        start_change_of(settings, cx, "gentle::FocusFiles");
    }

    /// The same for any row: its label narrows the list to it, so it and its
    /// box are in view.
    fn start_change_of(
        settings: &gpui_kit::Entity<super::SettingsView>,
        cx: &mut VisualTestContext,
        action: &str,
    ) {
        cx.update(|window, cx| {
            settings.update(cx, |this, cx| {
                let live = crate::app::live_keymap(cx);
                let row = core_keymap::rows(&live.actions, &live.defaults, &live.user)
                    .into_iter()
                    .find(|row| row.action == action)
                    .unwrap();
                this.keymap.query = row.label.clone();
                this.start_capture(&row, cx);
            });
            let _ = window.draw(cx);
        });
    }

    /// Whether the element with that test selector is on screen.
    fn shown(cx: &mut VisualTestContext, selector: String) -> bool {
        cx.debug_bounds(Box::leak(selector.into_boxed_str()))
            .is_some()
    }
    /// Puts `keys` among the chips as a pressed chord would, redraws, and
    /// says where it sits.
    fn add_chip(
        settings: &gpui_kit::Entity<super::SettingsView>,
        cx: &mut VisualTestContext,
        keys: &str,
    ) -> usize {
        cx.update(|window, cx| {
            settings.update(cx, |this, cx| {
                this.keymap
                    .capture
                    .as_mut()
                    .expect("a change in progress")
                    .shortcuts
                    .push(keys.to_string());
                cx.notify();
            });
            let _ = window.draw(cx);
        });
        settings.read_with(cx, |s, _| {
            s.keymap.capture.as_ref().unwrap().shortcuts.len() - 1
        })
    }

    /// What the chip at `index` says under its keys: the other actions that
    /// run them, and whether it repeats an earlier chip.
    fn chip_notes(
        settings: &gpui_kit::Entity<super::SettingsView>,
        cx: &VisualTestContext,
        keys: &str,
        index: usize,
    ) -> (Option<String>, Option<String>) {
        settings.read_with(cx, |s, cx| {
            let capture = s.keymap.capture.as_ref().unwrap();
            s.chip_notes(
                capture,
                &capture.shortcuts,
                index,
                keys,
                &crate::app::live_keymap(cx),
                cx,
            )
        })
    }

    /// Every chip of the change says which other action runs its keys where
    /// the change applies (the context too when it differs); a chip whose
    /// keys are free there says nothing.
    #[gpui::test]
    fn shortcut_chips_say_what_else_runs_their_keys(cx: &mut TestAppContext) {
        use crate::features::workspace::{isolated_with_shell, settings_capture_window};
        use crate::shared::language;
        const NAME: &str = "features::settings::keyboard::capture_tests::shortcut_chips_say_what_else_runs_their_keys";
        if isolated_with_shell(NAME, false) {
            return;
        }
        let (settings, mut cx) = settings_capture_window(cx);
        const ACTION: &str = "gentle::FocusFiles";
        let (keys, holder, context) = a_chord_the_focus_files_change_takes_over(&mut cx);
        cx.update(|window, cx| {
            settings.update(cx, |this, cx| this.show_hotkeys(cx));
            let _ = window.draw(cx);
        });
        start_change(&settings, &mut cx); // Keyboard → Shortcuts → the row's Change
        // A chip of the action's own keys, which nothing else runs.
        let own = settings.read_with(&cx, |s, _| {
            s.keymap.capture.as_ref().unwrap().shortcuts[0].clone()
        });
        assert_eq!(chip_notes(&settings, &cx, &own, 0).0, None);
        assert!(
            !shown(&mut cx, format!("shortcut-in-use-{ACTION}-0")),
            "a free chip says nothing"
        );

        let index = add_chip(&settings, &mut cx, &keys);
        let expected = cx.update(|_, cx| {
            let title = language::text_or(
                cx,
                &core_keymap::action_text_key(&holder),
                &core_keymap::action_label(&holder),
            );
            let named = match &context {
                Some(context) => format!(
                    "{title} ({} {context})",
                    language::text(cx, "settings.keyboard.shortcuts.in_context")
                ),
                None => title,
            };
            language::text(cx, "settings.keyboard.shortcuts.in_use_by").replace("{actions}", &named)
        });
        assert_eq!(
            chip_notes(&settings, &cx, &keys, index).0.as_deref(),
            Some(expected.as_str())
        );
        assert!(
            shown(&mut cx, format!("shortcut-in-use-{ACTION}-{index}")),
            "the chip says what else runs its keys: {expected}"
        );

        // A chord two user entries run too names both (no two defaults share
        // a chord where a change applies): two entries on a chord of the
        // defaults, taken from the live keymap so no key is spelled here.
        const OTHERS: [&str; 2] = ["gentle::OpenPalette", "gentle::ToggleCompactSidebar"];
        let (many, titles) = cx.update(|_, cx| {
            let live = crate::app::live_keymap(cx);
            let chord = live
                .defaults
                .iter()
                .find(|d| d.context.is_none() && !d.keys.contains(' '))
                .expect("a window-wide chord of the defaults")
                .keys
                .clone();
            let file = OTHERS
                .iter()
                .map(|action| format!("{{\"keys\": {chord:?}, \"action\": {action:?}}}"))
                .collect::<Vec<_>>()
                .join(", ");
            crate::app::bind_keys_from(
                core_keymap::parse(&format!("{{\"bindings\": [{file}]}}")),
                cx,
            );
            let live = crate::app::live_keymap(cx);
            // Where the change applies: the chord's holders are counted there.
            let change = core_keymap::rows(&live.actions, &live.defaults, &live.user)
                .into_iter()
                .find(|row| row.action == ACTION)
                .unwrap()
                .context;
            let (keys, held): (String, Vec<_>) = live
                .defaults
                .iter()
                .filter(|d| d.action != ACTION && !d.keys.contains(' '))
                .map(|d| {
                    (
                        d.keys.clone(),
                        core_keymap::page_holders(
                            &d.keys,
                            change.as_deref(),
                            ACTION,
                            &live.defaults,
                            &live.user,
                        ),
                    )
                })
                .max_by_key(|(_, held)| held.len())
                .expect("a default of another action");
            let titles = held
                .iter()
                .map(|(k, _)| {
                    language::text_or(
                        cx,
                        &core_keymap::action_text_key(&k.action),
                        &core_keymap::action_label(&k.action),
                    )
                })
                .collect::<Vec<_>>();
            (keys, titles)
        });
        assert!(titles.len() > 1, "a chord with several holders: {titles:?}");
        let index = add_chip(&settings, &mut cx, &many);
        let text = chip_notes(&settings, &cx, &many, index).0.unwrap();
        let prefix = cx.update(|_, cx| {
            language::text(cx, "settings.keyboard.shortcuts.in_use_by").replace("{actions}", "")
        });
        assert!(text.starts_with(&prefix), "{text}");
        for title in &titles {
            assert!(text.contains(title.as_str()), "{text} lacks {title}");
        }
        assert!(shown(&mut cx, format!("shortcut-in-use-{ACTION}-{index}")));
    }

    /// A default of exactly one other action that a change to Focus files
    /// takes over (taken from the live keymap, so no key is spelled here),
    /// in a context when the app has one: its keys, the action and its
    /// context.
    fn a_chord_the_focus_files_change_takes_over(
        cx: &mut VisualTestContext,
    ) -> (String, String, Option<String>) {
        const ACTION: &str = "gentle::FocusFiles";
        cx.update(|_, cx| {
            let live = crate::app::live_keymap(cx);
            let edit = core_keymap::rows(&live.actions, &live.defaults, &live.user)
                .into_iter()
                .find(|row| row.action == ACTION)
                .unwrap()
                .context;
            let mut one: Vec<core_keymap::DefaultKey> = live
                .defaults
                .iter()
                .filter(|d| d.action != ACTION && !d.keys.contains(' '))
                .filter_map(|d| {
                    let held = core_keymap::page_holders(
                        &d.keys,
                        edit.as_deref(),
                        ACTION,
                        &live.defaults,
                        &live.user,
                    );
                    (held.len() == 1).then(|| held.into_iter().next().unwrap().0)
                })
                .collect();
            one.sort_by_key(|k| k.context.is_none());
            let k = one
                .into_iter()
                .next()
                .expect("a chord of one other action that a change to Focus files takes over");
            (k.keys.clone(), k.action.clone(), k.context)
        })
    }

    /// Narrows the list to the row of `action` (its label) and redraws, so
    /// the row and its chips are in view; no change is started.
    fn show_row(
        settings: &gpui_kit::Entity<super::SettingsView>,
        cx: &mut VisualTestContext,
        action: &str,
    ) {
        cx.update(|window, cx| {
            settings.update(cx, |this, cx| {
                let live = crate::app::live_keymap(cx);
                let label = core_keymap::rows(&live.actions, &live.defaults, &live.user)
                    .into_iter()
                    .find(|row| row.action == action)
                    .unwrap()
                    .label;
                this.keymap.query = label;
                cx.notify();
            });
            let _ = window.draw(cx);
        });
    }

    /// A chip of the change whose keys another action also runs is edged
    /// with the danger color (marked `in-use` for tests); a chip of free
    /// keys keeps the usual edge (`free`).
    #[gpui::test]
    fn an_in_use_chip_of_the_change_has_the_danger_edge(cx: &mut TestAppContext) {
        use crate::features::workspace::{isolated_with_shell, settings_capture_window};
        const NAME: &str = "features::settings::keyboard::capture_tests::an_in_use_chip_of_the_change_has_the_danger_edge";
        if isolated_with_shell(NAME, false) {
            return;
        }
        let (settings, mut cx) = settings_capture_window(cx);
        const ACTION: &str = "gentle::FocusFiles";
        let (keys, _, _) = a_chord_the_focus_files_change_takes_over(&mut cx);
        cx.update(|window, cx| {
            settings.update(cx, |this, cx| this.show_hotkeys(cx));
            let _ = window.draw(cx);
        });
        start_change(&settings, &mut cx); // Keyboard → Shortcuts → the row's Change
        assert!(
            shown(&mut cx, format!("shortcut-chip-free-{ACTION}-0")),
            "the action's own chip, which nothing else runs, keeps the usual edge"
        );
        assert!(
            !shown(&mut cx, format!("shortcut-chip-in-use-{ACTION}-0")),
            "a free chip is not edged as in use"
        );
        let index = add_chip(&settings, &mut cx, &keys);
        assert!(
            shown(&mut cx, format!("shortcut-chip-in-use-{ACTION}-{index}")),
            "a chip another action's keys are edged as in use"
        );
        assert!(
            !shown(&mut cx, format!("shortcut-chip-free-{ACTION}-{index}")),
            "an in-use chip is not marked free"
        );
    }

    /// Outside a change, a row's key that another action also runs is edged
    /// with the danger color (marked `in-use` for tests); a free key keeps
    /// its usual look (`free`).
    #[gpui::test]
    fn an_in_use_key_of_a_row_has_the_danger_edge(cx: &mut TestAppContext) {
        use crate::features::workspace::{isolated_with_shell, settings_capture_window};
        const NAME: &str = "features::settings::keyboard::capture_tests::an_in_use_key_of_a_row_has_the_danger_edge";
        if isolated_with_shell(NAME, false) {
            return;
        }
        let (settings, mut cx) = settings_capture_window(cx);
        cx.update(|window, cx| {
            settings.update(cx, |this, cx| this.show_hotkeys(cx));
            let _ = window.draw(cx);
        });
        // A row and the position of one of its keys that another action
        // runs too (taken from the live keymap, so no key is spelled here).
        let (held, position) = cx.update(|_, cx| {
            let live = crate::app::live_keymap(cx);
            core_keymap::rows(&live.actions, &live.defaults, &live.user)
                .into_iter()
                .find_map(|row| {
                    row.keys
                        .iter()
                        .enumerate()
                        .find(|(_, key)| {
                            !core_keymap::page_holders(
                                &key.keys,
                                None,
                                &row.action,
                                &live.defaults,
                                &live.user,
                            )
                            .is_empty()
                        })
                        .map(|(position, _)| (row.action, position))
                })
                .expect("a row key that another action runs too")
        });
        const FREE: &str = "gentle::FocusFiles";
        show_row(&settings, &mut cx, FREE);
        assert!(
            shown(&mut cx, format!("shortcut-key-free-{FREE}-0")),
            "a key nothing else runs keeps its usual look"
        );
        assert!(!shown(&mut cx, format!("shortcut-key-in-use-{FREE}-0")));
        assert!(
            settings.read_with(&cx, |s, _| s.keymap.capture.is_none()),
            "no change is in progress"
        );
        show_row(&settings, &mut cx, &held);
        assert!(
            shown(&mut cx, format!("shortcut-key-in-use-{held}-{position}")),
            "a key another action runs too is edged as in use"
        );
        assert!(!shown(
            &mut cx,
            format!("shortcut-key-free-{held}-{position}")
        ));
    }

    /// A chord another action holds only in a different context says
    /// nothing: there it doesn't run over this change.
    #[gpui::test]
    fn a_chord_held_only_in_another_context_says_nothing(cx: &mut TestAppContext) {
        use crate::features::workspace::{isolated_with_shell, settings_capture_window};
        const NAME: &str = "features::settings::keyboard::capture_tests::a_chord_held_only_in_another_context_says_nothing";
        if isolated_with_shell(NAME, false) {
            return;
        }
        let (settings, mut cx) = settings_capture_window(cx);
        // An action changed in a context, and a chord of another action bound
        // in a different one (taken from the live keymap, so no key is
        // spelled here).
        let (action, keys) = cx.update(|_, cx| {
            let live = crate::app::live_keymap(cx);
            let row = core_keymap::rows(&live.actions, &live.defaults, &live.user)
                .into_iter()
                .find(|row| row.context.is_some())
                .expect("an action changed in a context");
            let held = |d: &core_keymap::DefaultKey, context: Option<&str>| {
                !core_keymap::page_holders(
                    &d.keys,
                    context,
                    &row.action,
                    &live.defaults,
                    &live.user,
                )
                .is_empty()
            };
            let d = live
                .defaults
                .iter()
                .filter(|d| d.action != row.action)
                // A chord held in a context of its own, not the row's: the
                // row's change (in its context) doesn't meet it.
                .find(|d| {
                    d.context.is_some()
                        && d.context != row.context
                        && !held(d, row.context.as_deref())
                        && held(d, d.context.as_deref())
                })
                .expect("a chord another action holds only in another context");
            (row.action.clone(), d.keys.clone())
        });
        cx.update(|window, cx| {
            settings.update(cx, |this, cx| this.show_hotkeys(cx));
            let _ = window.draw(cx);
        });
        start_change_of(&settings, &mut cx, &action);
        let index = add_chip(&settings, &mut cx, &keys);
        assert_eq!(chip_notes(&settings, &cx, &keys, index).0, None);
        assert!(
            !shown(&mut cx, format!("shortcut-in-use-{action}-{index}")),
            "a chord held only elsewhere says nothing"
        );
    }

    /// A chip pressing the same keys as another chip of the change is
    /// marked, and so is that other one: the first of the list while it is
    /// alone is not.
    #[gpui::test]
    fn a_repeated_chip_is_marked(cx: &mut TestAppContext) {
        use crate::features::workspace::{isolated_with_shell, settings_capture_window};
        use crate::shared::language;
        const NAME: &str = "features::settings::keyboard::capture_tests::a_repeated_chip_is_marked";
        if isolated_with_shell(NAME, false) {
            return;
        }
        let (settings, mut cx) = settings_capture_window(cx);
        const ACTION: &str = "gentle::FocusFiles";
        cx.update(|window, cx| {
            settings.update(cx, |this, cx| this.show_hotkeys(cx));
            let _ = window.draw(cx);
        });
        start_change(&settings, &mut cx); // Keyboard → Shortcuts → the row's Change
        let first = settings.read_with(&cx, |s, _| {
            s.keymap.capture.as_ref().unwrap().shortcuts[0].clone()
        });
        assert_eq!(chip_notes(&settings, &cx, &first, 0).1, None);
        let index = add_chip(&settings, &mut cx, &first);
        let expected =
            cx.update(|_, cx| language::text(cx, "settings.keyboard.shortcuts.duplicated"));
        assert_eq!(chip_notes(&settings, &cx, &first, index).1, Some(expected));
        assert!(
            shown(&mut cx, format!("shortcut-duplicate-{ACTION}-{index}")),
            "the repeated chip is marked"
        );
        assert!(
            shown(&mut cx, format!("shortcut-duplicate-{ACTION}-0")),
            "the chip it repeats is marked too"
        );
    }

    /// A key that only the text field's own binding also runs is free in its
    /// row: the page never counts `input::…`. Pinned on the pane chords,
    /// which the text field indents with.
    #[gpui::test]
    fn a_key_the_text_field_also_runs_is_free_in_its_row(cx: &mut TestAppContext) {
        use crate::features::workspace::{isolated_with_shell, settings_capture_window};
        const NAME: &str = "features::settings::keyboard::capture_tests::a_key_the_text_field_also_runs_is_free_in_its_row";
        if isolated_with_shell(NAME, false) {
            return;
        }
        let (settings, mut cx) = settings_capture_window(cx);
        cx.update(|window, cx| {
            settings.update(cx, |this, cx| this.show_hotkeys(cx));
            let _ = window.draw(cx);
        });
        for action in ["gentle::FocusNextPane", "gentle::FocusPrevPane"] {
            cx.update(|_, cx| {
                let live = crate::app::live_keymap(cx);
                let key = &core_keymap::rows(&live.actions, &live.defaults, &live.user)
                    .into_iter()
                    .find(|row| row.action == action)
                    .unwrap()
                    .keys[0];
                let any = core_keymap::holders(&key.keys, None, action, &live.defaults, &live.user);
                assert!(
                    !any.is_empty() && any.iter().all(|(h, _)| h.action.starts_with("input::")),
                    "{action}: the text field alone also runs its chord: {any:?}"
                );
                assert!(
                    core_keymap::page_holders(&key.keys, None, action, &live.defaults, &live.user)
                        .is_empty(),
                    "{action}: the page counts no holder"
                );
            });
            show_row(&settings, &mut cx, action);
            assert!(
                shown(&mut cx, format!("shortcut-key-free-{action}-0")),
                "{action}: a key only the text field also runs keeps its usual look"
            );
            assert!(
                !shown(&mut cx, format!("shortcut-key-in-use-{action}-0")),
                "{action}: not edged as in use"
            );
        }
    }
    /// A user's key that took over another action's default is edged as in
    /// use: pinned on ctrl-t for New tab over the session's thinking toggle,
    /// a default that ran in a context.
    #[gpui::test]
    fn a_user_key_that_took_over_a_default_has_the_danger_edge(cx: &mut TestAppContext) {
        use crate::features::workspace::{isolated_with_shell, settings_capture_window};
        const NAME: &str = "features::settings::keyboard::capture_tests::a_user_key_that_took_over_a_default_has_the_danger_edge";
        if isolated_with_shell(NAME, false) {
            return;
        }
        let (settings, mut cx) = settings_capture_window(cx);
        const ACTION: &str = "gentle::NewTab";
        const USER: &str = r#"{"bindings": [{"keys": "ctrl-t", "action": "gentle::NewTab"}]}"#;
        let position = cx.update(|_, cx| {
            let live = crate::app::live_keymap(cx);
            assert!(
                live.defaults
                    .iter()
                    .any(|d| d.action != ACTION && core_keymap::same_keys(&d.keys, "ctrl-t")),
                "ctrl-t is another action's default on this platform"
            );
            crate::app::bind_keys_from(core_keymap::parse(USER), cx);
            let live = crate::app::live_keymap(cx);
            core_keymap::rows(&live.actions, &live.defaults, &live.user)
                .into_iter()
                .find(|row| row.action == ACTION)
                .unwrap()
                .keys
                .iter()
                .enumerate()
                .find_map(|(position, key)| {
                    (key.source == core_keymap::Source::User
                        && core_keymap::same_keys(&key.keys, "ctrl-t"))
                    .then_some(position)
                })
                .expect("the user's ctrl-t shows in the row")
        });
        cx.update(|window, cx| {
            settings.update(cx, |this, cx| this.show_hotkeys(cx));
            let _ = window.draw(cx);
        });
        show_row(&settings, &mut cx, ACTION);
        assert!(
            shown(&mut cx, format!("shortcut-key-in-use-{ACTION}-{position}")),
            "a user key that took over another action's default is edged as in use"
        );
        assert!(
            !shown(&mut cx, format!("shortcut-key-free-{ACTION}-{position}")),
            "not marked free"
        );
    }

    /// Conflicts are symmetric and cross contexts: two actions that show the
    /// same chord, one window-wide and one in a context (the tile pane and
    /// the canvas duplicate chords), are both edged as in use.
    #[gpui::test]
    fn every_row_sharing_a_chord_is_edged_as_in_use(cx: &mut TestAppContext) {
        use crate::features::workspace::{isolated_with_shell, settings_capture_window};
        const NAME: &str = "features::settings::keyboard::capture_tests::every_row_sharing_a_chord_is_edged_as_in_use";
        if isolated_with_shell(NAME, false) {
            return;
        }
        let (settings, mut cx) = settings_capture_window(cx);
        cx.update(|window, cx| {
            settings.update(cx, |this, cx| this.show_hotkeys(cx));
            let _ = window.draw(cx);
        });
        // Two rows showing one chord in different contexts (taken from the
        // live keymap, so no key is spelled here), and where each shows it.
        let (first, first_at, second, second_at) = cx.update(|_, cx| {
            let live = crate::app::live_keymap(cx);
            let rows = core_keymap::rows(&live.actions, &live.defaults, &live.user);
            let shown = |action: &str| {
                rows.iter()
                    .find(|row| row.action == action)
                    .map(|row| row.keys.clone())
                    .unwrap_or_default()
            };
            let pair = live
                .defaults
                .iter()
                .filter(|d| d.context.is_none() && !d.keys.contains(' '))
                .find_map(|wide| {
                    let contextual = live.defaults.iter().find(|d| {
                        d.context.is_some()
                            && d.action != wide.action
                            && core_keymap::same_keys(&d.keys, &wide.keys)
                            && !d.action.starts_with("input::")
                            && !wide.action.starts_with("input::")
                    })?;
                    let first = shown(&wide.action);
                    let second = shown(&contextual.action);
                    Some((
                        wide.action.clone(),
                        first
                            .iter()
                            .position(|k| core_keymap::same_keys(&k.keys, &wide.keys))?,
                        contextual.action.clone(),
                        second
                            .iter()
                            .position(|k| core_keymap::same_keys(&k.keys, &wide.keys))?,
                    ))
                })
                .expect("two actions showing one chord, window-wide and in a context");
            assert!(
                (pair.0 == "gentle::TilePane" && pair.2 == "canvas::Duplicate")
                    || (pair.0 == "canvas::Duplicate" && pair.2 == "gentle::TilePane"),
                "the pinned pair is the tile pane and the canvas duplicate: {pair:?}"
            );
            pair
        });
        for (action, position) in [(first, first_at), (second, second_at)] {
            show_row(&settings, &mut cx, &action);
            assert!(
                shown(&mut cx, format!("shortcut-key-in-use-{action}-{position}")),
                "{action}: a chord another action shows too is edged as in use"
            );
            assert!(!shown(
                &mut cx,
                format!("shortcut-key-free-{action}-{position}")
            ));
        }
    }
    /// Every chip of a repeated group is edged with the danger color and
    /// marked, the first one too; a chip of other keys keeps the usual edge.
    #[gpui::test]
    fn every_chip_of_a_repeated_group_has_the_danger_edge(cx: &mut TestAppContext) {
        use crate::features::workspace::{isolated_with_shell, settings_capture_window};
        const NAME: &str = "features::settings::keyboard::capture_tests::every_chip_of_a_repeated_group_has_the_danger_edge";
        if isolated_with_shell(NAME, false) {
            return;
        }
        let (settings, mut cx) = settings_capture_window(cx);
        const ACTION: &str = "gentle::FocusFiles";
        cx.update(|window, cx| {
            settings.update(cx, |this, cx| this.show_hotkeys(cx));
            let _ = window.draw(cx);
        });
        start_change(&settings, &mut cx); // Keyboard → Shortcuts → the row's Change
        // The list [X, Y, X, X]: X is the action's own chord, which nothing
        // else runs; Y presses it twice, which nothing runs either.
        let x = settings.read_with(&cx, |s, _| {
            s.keymap.capture.as_ref().unwrap().shortcuts[0].clone()
        });
        assert_eq!(chip_notes(&settings, &cx, &x, 0).0, None, "X is free");
        let y = format!("{x} {x}");
        let y_at = add_chip(&settings, &mut cx, &y);
        let x_again = add_chip(&settings, &mut cx, &x);
        let x_again_more = add_chip(&settings, &mut cx, &x);
        for index in [0, x_again, x_again_more] {
            assert!(
                shown(&mut cx, format!("shortcut-chip-in-use-{ACTION}-{index}")),
                "chip {index}: every chip of a repeated group has the danger edge"
            );
            assert!(!shown(
                &mut cx,
                format!("shortcut-chip-free-{ACTION}-{index}")
            ));
            assert!(
                shown(&mut cx, format!("shortcut-duplicate-{ACTION}-{index}")),
                "chip {index}: every chip of a repeated group is marked"
            );
        }
        assert!(
            shown(&mut cx, format!("shortcut-chip-free-{ACTION}-{y_at}")),
            "a chip of other keys keeps the usual edge"
        );
        assert!(!shown(
            &mut cx,
            format!("shortcut-chip-in-use-{ACTION}-{y_at}")
        ));
        assert!(!shown(
            &mut cx,
            format!("shortcut-duplicate-{ACTION}-{y_at}")
        ));
    }

    /// While a change waits for keys, pressing a chord that is already
    /// among the chips adds nothing (it is there once) and runs no action:
    /// pinned on ctrl-t for the session's thinking toggle, whose default
    /// it is, which elsewhere opens a tab.
    #[gpui::test]
    fn pressing_a_chip_already_listed_adds_nothing_and_runs_nothing(cx: &mut TestAppContext) {
        use crate::features::workspace::{isolated_with_shell, settings_capture_window};
        const NAME: &str = "features::settings::keyboard::capture_tests::pressing_a_chip_already_listed_adds_nothing_and_runs_nothing";
        if isolated_with_shell(NAME, false) {
            return;
        }
        let (settings, mut cx) = settings_capture_window(cx);
        const ACTION: &str = "session::ToggleThinking";
        let dispatched = std::rc::Rc::new(std::cell::Cell::new(false));
        let opened = dispatched.clone();
        cx.update(|_, cx| {
            let live = crate::app::live_keymap(cx);
            assert!(
                live.defaults
                    .iter()
                    .any(|d| d.action == ACTION && core_keymap::same_keys(&d.keys, "ctrl-t")),
                "ctrl-t is the thinking toggle's default on this platform"
            );
            cx.on_action(move |_: &crate::features::workspace::NewTab, _| opened.set(true));
        });
        cx.update(|window, cx| {
            settings.update(cx, |this, cx| this.show_hotkeys(cx));
            let _ = window.draw(cx);
        });
        start_change_of(&settings, &mut cx, ACTION);
        let ctrl_t_chips = |cx: &VisualTestContext| {
            settings
                .read_with(cx, |s, _| {
                    s.keymap.capture.as_ref().unwrap().shortcuts.clone()
                })
                .into_iter()
                .filter(|listed| core_keymap::same_keys(listed, "ctrl-t"))
                .count()
        };
        let before = settings.read_with(&cx, |s, _| {
            s.keymap.capture.as_ref().unwrap().shortcuts.len()
        });
        assert_eq!(ctrl_t_chips(&cx), 1, "the row's default seeds the list");
        cx.simulate_keystrokes("ctrl-t");
        cx.run_until_parked();
        let after = settings.read_with(&cx, |s, _| {
            s.keymap.capture.as_ref().unwrap().shortcuts.len()
        });
        assert_eq!(
            after, before,
            "a chord already among the chips is not added twice"
        );
        assert_eq!(ctrl_t_chips(&cx), 1);
        assert!(
            settings.read_with(&cx, |s, _| s.keymap.capture.is_some()),
            "the change still waits"
        );
        assert!(
            !dispatched.get(),
            "the chord ran no action while it was captured"
        );
    }
    /// The chips of a shortcut being changed: each one has an x that takes
    /// it out, a chord pressed joins them, nothing is written before Save,
    /// and Save writes the whole list to keymap.json.
    #[gpui::test]
    fn shortcut_chips_remove_add_and_save_the_whole_list(cx: &mut TestAppContext) {
        use crate::features::workspace::{isolated_with_shell, settings_capture_window};
        const NAME: &str = "features::settings::keyboard::capture_tests::shortcut_chips_remove_add_and_save_the_whole_list";
        if isolated_with_shell(NAME, false) {
            return;
        }
        let path = crate::shared::keymap::path().unwrap();
        assert!(!path.exists(), "an isolated copy starts without a keymap");
        let (settings, mut cx) = settings_capture_window(cx);
        let shown_keys = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let live = crate::app::live_keymap(cx);
                core_keymap::rows(&live.actions, &live.defaults, &live.user)
                    .into_iter()
                    .find(|row| row.action == "gentle::FocusFiles")
                    .unwrap()
                    .keys
                    .into_iter()
                    .map(|key| key.keys)
                    .collect::<Vec<String>>()
            })
        };
        let draw = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            })
        };
        let remove = |cx: &mut VisualTestContext, selector: &'static str| {
            draw(cx);
            cx.debug_bounds(selector)
        };
        let click = |cx: &mut VisualTestContext, selector: &'static str| {
            draw(cx);
            let at = cx.debug_bounds(selector).expect(selector).center();
            cx.simulate_click(at, Modifiers::none());
            cx.run_until_parked();
        };
        let defaults = shown_keys(&mut cx);
        assert_eq!(defaults.len(), 2, "Focus files has two default keys");
        cx.update(|window, cx| {
            settings.update(cx, |this, cx| this.show_hotkeys(cx));
            let _ = window.draw(cx);
        });
        start_change(&settings, &mut cx); // Keyboard → Shortcuts → the row's Change
        assert!(
            remove(&mut cx, "shortcut-remove-gentle::FocusFiles-0").is_some(),
            "one chip per current shortcut"
        );
        assert!(remove(&mut cx, "shortcut-remove-gentle::FocusFiles-1").is_some());
        assert!(remove(&mut cx, "shortcut-remove-gentle::FocusFiles-2").is_none());

        // The x of a chip takes that shortcut out.
        let second = remove(&mut cx, "shortcut-remove-gentle::FocusFiles-1")
            .unwrap()
            .center();
        cx.simulate_click(second, Modifiers::none());
        assert!(
            remove(&mut cx, "shortcut-remove-gentle::FocusFiles-1").is_none(),
            "the chip is gone"
        );
        assert!(remove(&mut cx, "shortcut-remove-gentle::FocusFiles-0").is_some());
        assert!(!path.exists(), "nothing is written while editing");

        // A chord pressed joins the list as a chip; the same chord again
        // adds nothing.
        cx.simulate_keystrokes("cmd-e");
        assert!(
            remove(&mut cx, "shortcut-remove-gentle::FocusFiles-1").is_some(),
            "the new chord is a chip"
        );
        cx.simulate_keystrokes("cmd-e");
        assert!(
            remove(&mut cx, "shortcut-remove-gentle::FocusFiles-2").is_none(),
            "not twice"
        );
        assert!(!path.exists(), "still nothing before Save");

        click(&mut cx, "shortcut-capture-save");
        let file = std::fs::read_to_string(&path).unwrap();
        let parsed = core_keymap::parse(&file);
        assert!(parsed.errors.is_empty(), "{file}");
        let entries: Vec<_> = parsed
            .bindings
            .iter()
            .map(|b| (b.keys.as_str(), b.action.as_deref()))
            .collect();
        let mut expected = vec![("cmd-e", Some("gentle::FocusFiles"))];
        if let Some(removed) = defaults.get(1) {
            expected.insert(0, (removed.as_str(), None));
        }
        assert_eq!(entries, expected, "{file}");
        let mut saved = shown_keys(&mut cx);
        let kept = defaults[0].clone();
        assert!(saved.contains(&kept), "the default still listed: {saved:?}");
        saved.retain(|k| *k != kept);
        assert_eq!(saved, ["cmd-e"]);
        assert!(
            settings.read_with(&cx, |s, _| s.keymap.capture.is_none()),
            "Save leaves the change"
        );
    }

    /// Save writes the chips of any action, the session's thinking toggle
    /// too: its default kept and a new chord added, then read back.
    #[gpui::test]
    fn the_thinking_toggle_saves_its_chips(cx: &mut TestAppContext) {
        use crate::features::workspace::{isolated_with_shell, settings_capture_window};
        const NAME: &str =
            "features::settings::keyboard::capture_tests::the_thinking_toggle_saves_its_chips";
        if isolated_with_shell(NAME, false) {
            return;
        }
        let path = crate::shared::keymap::path().unwrap();
        assert!(!path.exists(), "an isolated copy starts without a keymap");
        let (settings, mut cx) = settings_capture_window(cx);
        const ACTION: &str = "session::ToggleThinking";
        // A default of the action, and a chord of another action's window-wide
        // default to add (taken from the live keymap, so no key is spelled).
        let (kept, added) = cx.update(|_, cx| {
            let live = crate::app::live_keymap(cx);
            let own: Vec<String> = live
                .defaults
                .iter()
                .filter(|d| d.action == ACTION && !d.keys.contains(' '))
                .map(|d| d.keys.clone())
                .collect();
            assert!(!own.is_empty(), "the thinking toggle has a default chord");
            let added = live
                .defaults
                .iter()
                .find(|d| {
                    d.action != ACTION
                        && d.context.is_none()
                        && !d.keys.contains(' ')
                        && !own.iter().any(|k| core_keymap::same_keys(k, &d.keys))
                })
                .expect("a window-wide chord of another action")
                .keys
                .clone();
            (own[0].clone(), added)
        });
        cx.update(|window, cx| {
            settings.update(cx, |this, cx| this.show_hotkeys(cx));
            let _ = window.draw(cx);
        });
        start_change_of(&settings, &mut cx, ACTION);
        cx.simulate_keystrokes(&added);
        cx.run_until_parked();
        let chips = settings.read_with(&cx, |s, _| {
            s.keymap.capture.as_ref().unwrap().shortcuts.clone()
        });
        assert_eq!(
            chips,
            [kept.clone(), added.clone()],
            "the pressed chord is a chip"
        );
        assert!(!path.exists(), "nothing is written before Save");
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let save = cx.debug_bounds("shortcut-capture-save").unwrap().center();
        cx.simulate_click(save, Modifiers::none());
        cx.run_until_parked();
        let error = settings.read_with(&cx, |s, _| s.keymap.error.clone());
        assert!(
            path.exists(),
            "Save writes the file; error shown: {error:?}"
        );
        let file = std::fs::read_to_string(&path).unwrap();
        let parsed = core_keymap::parse(&file);
        assert!(parsed.errors.is_empty(), "{file}");
        let written: Vec<(String, Option<String>)> = parsed
            .bindings
            .iter()
            .map(|b| (b.keys.clone(), b.action.clone()))
            .collect();
        assert!(
            written.contains(&(added.clone(), Some(ACTION.to_string()))),
            "the new chord is written for the action: {file}"
        );
        // The default chord listed stays a default: no entry of its own and
        // no null on it.
        assert!(
            written.iter().all(|(keys, _)| keys != &kept),
            "the default chord is neither written nor nulled: {written:?}"
        );
        let shown: Vec<String> = cx.update(|_, cx| {
            let live = crate::app::live_keymap(cx);
            core_keymap::rows(&live.actions, &live.defaults, &live.user)
                .into_iter()
                .find(|row| row.action == ACTION)
                .unwrap()
                .keys
                .into_iter()
                .map(|key| key.keys)
                .collect()
        });
        assert!(shown.contains(&kept), "the default kept: {shown:?}");
        assert!(shown.contains(&added), "the new chord runs it: {shown:?}");
        assert!(
            settings.read_with(&cx, |s, _| s.keymap.capture.is_none()),
            "Save leaves the change"
        );
    }

    /// Saving a list that names a chord another of the user's entries also
    /// runs saves both: the other entry stays, the action's is written, no
    /// error, and both rows keep the chord. Pinned on the thinking toggle's
    /// ctrl-t, shared with a New tab entry (the file the manual test had on
    /// macOS).
    #[gpui::test]
    fn saving_a_chord_another_user_entry_runs_saves_both(cx: &mut TestAppContext) {
        use crate::features::workspace::{isolated_with_shell, settings_capture_window};
        const NAME: &str = "features::settings::keyboard::capture_tests::saving_a_chord_another_user_entry_runs_saves_both";
        if isolated_with_shell(NAME, false) {
            return;
        }
        let path = crate::shared::keymap::path().unwrap();
        assert!(!path.exists(), "an isolated copy starts without a keymap");
        const ACTION: &str = "session::ToggleThinking";
        const OTHER: &str = "gentle::NewTab";
        let (settings, mut cx) = settings_capture_window(cx);
        // The user's entry on the action's default chord (taken from the live
        // keymap, so no key is spelled here), written and loaded.
        let kept = cx.update(|_, cx| {
            let live = crate::app::live_keymap(cx);
            assert!(
                live.actions.iter().any(|a| a == OTHER),
                "the other action can be named by an entry"
            );
            live.defaults
                .iter()
                .find(|d| d.action == ACTION && !d.keys.contains(' '))
                .expect("the thinking toggle's default chord")
                .keys
                .clone()
        });
        let file = format!(r#"{{"bindings": [{{"keys": "{kept}", "action": "{OTHER}"}}]}}"#);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &file).unwrap();
        cx.update(|_, cx| crate::app::bind_keys(cx));
        let keys_of = |cx: &mut VisualTestContext, action: &str| {
            cx.update(|_, cx| {
                let live = crate::app::live_keymap(cx);
                core_keymap::rows(&live.actions, &live.defaults, &live.user)
                    .into_iter()
                    .find(|row| row.action == action)
                    .unwrap()
                    .keys
                    .into_iter()
                    .map(|key| key.keys.clone())
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(
            keys_of(&mut cx, ACTION),
            vec![kept.clone()],
            "the other entry on that chord hides nothing: the default stays listed"
        );
        cx.update(|window, cx| {
            settings.update(cx, |this, cx| this.show_hotkeys(cx));
            let _ = window.draw(cx);
        });
        start_change_of(&settings, &mut cx, ACTION);
        cx.simulate_keystrokes(&kept);
        cx.run_until_parked();
        let chips = settings.read_with(&cx, |s, _| {
            s.keymap.capture.as_ref().unwrap().shortcuts.clone()
        });
        assert_eq!(
            chips.as_slice(),
            [kept.as_str()],
            "the pressed chord is the only chip"
        );
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let save = cx.debug_bounds("shortcut-capture-save").unwrap().center();
        cx.simulate_click(save, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            settings.read_with(&cx, |s, _| s.keymap.error.clone()),
            None,
            "a shared chord saves"
        );
        let saved = std::fs::read_to_string(&path).unwrap();
        let entries: Vec<(String, Option<String>)> = core_keymap::parse(&saved)
            .bindings
            .into_iter()
            .map(|b| (b.keys, b.action))
            .collect();
        assert_eq!(
            entries,
            [
                (kept.clone(), Some(OTHER.into())),
                (kept.clone(), Some(ACTION.into()))
            ],
            "the other entry stays and the saved one follows it: {saved}"
        );
        for action in [ACTION, OTHER] {
            assert!(
                keys_of(&mut cx, action).contains(&kept),
                "{action} keeps the chord: {:?}",
                keys_of(&mut cx, action)
            );
        }
        assert!(
            settings.read_with(&cx, |s, _| s.keymap.capture.is_none()),
            "the change is saved and closed"
        );
        // Reset brings the toggle back to its default ctrl-t: the saved entry
        // and the other action's on that chord go, the default is shown as
        // such, and nothing else is left of the user's.
        show_row(&settings, &mut cx, ACTION);
        let reset = cx
            .debug_bounds("shortcut-reset-session::ToggleThinking")
            .expect("the row's Reset")
            .center();
        cx.simulate_click(reset, Modifiers::none());
        cx.run_until_parked();
        let after = std::fs::read_to_string(&path).unwrap();
        let entries: Vec<(String, Option<String>)> = core_keymap::parse(&after)
            .bindings
            .into_iter()
            .map(|b| (b.keys, b.action))
            .collect();
        assert_eq!(entries, [], "Reset takes both back: {after}");
        assert!(
            keys_of(&mut cx, ACTION).contains(&kept),
            "the default chord is back: {:?}",
            keys_of(&mut cx, ACTION)
        );
        assert!(
            shown(&mut cx, format!("shortcut-key-free-{ACTION}-0")),
            "as the default, free again"
        );
    }

    /// Every action of the shortcut catalog saves: setting its current keys
    /// gives a file that parses, adding a free chord writes it for the
    /// action, and Reset brings its defaults back. The failures, if any, are
    /// listed in the assertion.
    #[gpui::test]
    fn every_action_of_the_catalog_saves_its_chips(cx: &mut TestAppContext) {
        use crate::features::workspace::{isolated_with_shell, settings_capture_window};
        const NAME: &str = "features::settings::keyboard::capture_tests::every_action_of_the_catalog_saves_its_chips";
        if isolated_with_shell(NAME, false) {
            return;
        }
        let (settings, mut cx) = settings_capture_window(cx);
        cx.update(|window, cx| {
            settings.update(cx, |this, cx| this.show_hotkeys(cx));
            let _ = window.draw(cx);
        });
        let audit = cx.update(|_, cx| {
            let live = crate::app::live_keymap(cx);
            let template = crate::app::keymap_template(&crate::app::leader(cx), cx);
            let mut actions: Vec<String> = Vec::new();
            for d in &live.defaults {
                let name = d.action.clone();
                if !actions.contains(&name) {
                    actions.push(name);
                }
            }
            // A chord nothing runs (verified against every binding) and that
            // the keymap accepts.
            let extra = [
                "ctrl-alt-shift-f12",
                "ctrl-alt-shift-f11",
                "ctrl-alt-shift-f10",
            ]
            .into_iter()
            .find(|keys| {
                core_keymap::validate_keys(keys).is_ok()
                    && live
                        .defaults
                        .iter()
                        .all(|d| !core_keymap::same_keys(&d.keys, keys))
                    && live
                        .user
                        .iter()
                        .all(|u| !core_keymap::same_keys(&u.keys, keys))
            })
            .expect("a chord no action runs");
            let keys_of = |bindings: &[core_keymap::Binding], action: &str| {
                core_keymap::rows(&live.actions, &live.defaults, bindings)
                    .into_iter()
                    .find(|row| row.action == action)
                    .map(|row| row.keys.into_iter().map(|k| k.keys).collect::<Vec<_>>())
            };
            let mut failures: Vec<String> = Vec::new();
            let mut lines: Vec<String> = Vec::new();
            for action in &actions {
                let mut outcome = "ok".to_string();
                let current: Vec<String> = live
                    .defaults
                    .iter()
                    .filter(|d| &d.action == action)
                    .map(|d| d.keys.clone())
                    .collect();
                let mut step =
                    |what: &str,
                     out: &Result<String, String>,
                     check: &dyn Fn(&str) -> Result<(), String>| {
                        match out {
                            Err(error) => outcome = format!("{what}: {error}"),
                            Ok(out) => {
                                if let Err(error) = check(out) {
                                    outcome = format!("{what}: {error}");
                                }
                            }
                        }
                    };
                let parses = |out: &str| match core_keymap::parse(out).errors {
                    errors if errors.is_empty() => Ok(()),
                    errors => Err(format!(
                        "the file has errors: {:?}",
                        errors.iter().map(|e| e.describe()).collect::<Vec<_>>()
                    )),
                };
                // a) Its current keys.
                step(
                    "set current keys",
                    &core_keymap::edit(
                        &template,
                        action,
                        &core_keymap::Edit::Set(current.clone()),
                        &live.defaults,
                    ),
                    &|out: &str| parses(out),
                );
                // b) One more, free chord.
                let with_extra = core_keymap::edit(
                    &template,
                    action,
                    &core_keymap::Edit::Set(
                        current.iter().cloned().chain([extra.to_string()]).collect(),
                    ),
                    &live.defaults,
                );
                let written = match &with_extra {
                    Ok(out) => core_keymap::parse(out).bindings.iter().any(|b| {
                        b.action.as_deref() == Some(action)
                            && core_keymap::same_keys(&b.keys, extra)
                    }),
                    Err(_) => false,
                };
                step(
                    "set current keys and a free chord",
                    &with_extra,
                    &|out: &str| {
                        parses(out)?;
                        if written {
                            Ok(())
                        } else {
                            Err(format!(
                                "the free chord is not written for the action: {out}"
                            ))
                        }
                    },
                );
                // c) Reset brings the defaults back (when the action has a row).
                if let Ok(out) = &with_extra {
                    let reset =
                        core_keymap::edit(out, action, &core_keymap::Edit::Reset, &live.defaults);
                    let defaults = keys_of(&[], action).unwrap_or_default();
                    step("reset", &reset, &|out: &str| {
                        parses(out)?;
                        let after =
                            keys_of(&core_keymap::parse(out).bindings, action).unwrap_or_default();
                        if after == defaults {
                            Ok(())
                        } else {
                            Err(format!("after reset {after:?}, the defaults {defaults:?}"))
                        }
                    });
                }
                lines.push(format!("{action} ({current:?}) -> {outcome}"));
                if outcome != "ok" {
                    failures.push(lines.last().cloned().unwrap_or_default());
                }
            }
            (lines, failures)
        });
        for line in &audit.0 {
            eprintln!("AUDIT {line}");
        }
        assert!(
            audit.1.is_empty(),
            "{} of {} actions fail to save:\n{}",
            audit.1.len(),
            audit.0.len(),
            audit.1.join("\n")
        );
        assert!(
            audit.0.len() > 10,
            "the catalog was walked: {} actions",
            audit.0.len()
        );
    }

    /// A null the user left on one of an action's default chords belongs to
    /// that action: Reset is the way back (it removes the null, and the chord
    /// is the action's default again), and Unbind works on the chord it
    /// still shows. Pinned on the thinking toggle's ctrl-t.
    #[gpui::test]
    fn a_null_on_a_default_is_the_actions_to_reset(cx: &mut TestAppContext) {
        use crate::features::workspace::{isolated_with_shell, settings_capture_window};
        const NAME: &str = "features::settings::keyboard::capture_tests::a_null_on_a_default_is_the_actions_to_reset";
        if isolated_with_shell(NAME, false) {
            return;
        }
        let path = crate::shared::keymap::path().unwrap();
        assert!(!path.exists(), "an isolated copy starts without a keymap");
        const ACTION: &str = "session::ToggleThinking";
        let (settings, mut cx) = settings_capture_window(cx);
        // The action's default chord (taken from the live keymap, so no key
        // is spelled here), nulled by the user, written and loaded.
        let kept = cx.update(|_, cx| {
            let live = crate::app::live_keymap(cx);
            live.defaults
                .iter()
                .find(|d| d.action == ACTION && !d.keys.contains(' '))
                .expect("the thinking toggle's default chord")
                .keys
                .clone()
        });
        let nulled = format!(r#"{{"bindings": [{{"keys": "{kept}", "action": null}}]}}"#);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &nulled).unwrap();
        cx.update(|_, cx| crate::app::bind_keys(cx));
        let row_state = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let live = crate::app::live_keymap(cx);
                core_keymap::rows(&live.actions, &live.defaults, &live.user)
                    .into_iter()
                    .find(|row| row.action == ACTION)
                    .map(|row| (row.keys.len(), row.customized))
                    .expect("the action has a row")
            })
        };
        let entries = || {
            core_keymap::parse(&std::fs::read_to_string(&path).unwrap())
                .bindings
                .into_iter()
                .map(|b| (b.keys, b.action, b.context))
                .collect::<Vec<_>>()
        };
        let click = |cx: &mut VisualTestContext, selector: &'static str| {
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            let at = cx.debug_bounds(selector).expect(selector).center();
            cx.simulate_click(at, Modifiers::none());
            cx.run_until_parked();
        };
        cx.update(|window, cx| {
            settings.update(cx, |this, cx| this.show_hotkeys(cx));
            let _ = window.draw(cx);
        });
        show_row(&settings, &mut cx, ACTION);
        assert!(
            row_state(&mut cx).0 > 0,
            "a null written everywhere never unbinds a conversation chord: the row shows it"
        );
        assert!(
            row_state(&mut cx).1,
            "the null is the action's own entry: Reset is its way back"
        );
        assert!(
            shown(&mut cx, format!("shortcut-key-free-{ACTION}-0")),
            "the default chord is back in the row, as a default"
        );
        click(&mut cx, "shortcut-reset-session::ToggleThinking");
        assert!(
            entries().is_empty(),
            "Reset removes the null: {:?}",
            entries()
        );
        assert!(
            !row_state(&mut cx).1,
            "nothing left of the user's: Reset rests"
        );
        click(&mut cx, "shortcut-unbind-session::ToggleThinking");
        let unbound = entries();
        assert!(
            unbound
                .iter()
                .any(|(keys, action, _)| keys == &kept && action.is_none()),
            "Unbind, enabled while the action shows a chord, nulls it: {unbound:?}"
        );
        assert_eq!(row_state(&mut cx).0, 0, "no keys left");
        click(&mut cx, "shortcut-reset-session::ToggleThinking");
        assert!(
            entries().is_empty(),
            "Reset brings the default back: {:?}",
            entries()
        );
        assert!(row_state(&mut cx).0 > 0);
    }
    /// Cancel (Esc and its control) discards the chips edited: nothing is
    /// written and the action keeps its keys.
    #[gpui::test]
    fn cancelling_the_shortcut_chips_writes_nothing(cx: &mut TestAppContext) {
        use crate::features::workspace::{isolated_with_shell, settings_capture_window};
        const NAME: &str = "features::settings::keyboard::capture_tests::cancelling_the_shortcut_chips_writes_nothing";
        if isolated_with_shell(NAME, false) {
            return;
        }
        let path = crate::shared::keymap::path().unwrap();
        assert!(!path.exists());
        let (settings, mut cx) = settings_capture_window(cx);
        let keys = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let live = crate::app::live_keymap(cx);
                core_keymap::rows(&live.actions, &live.defaults, &live.user)
                    .into_iter()
                    .find(|row| row.action == "gentle::FocusFiles")
                    .unwrap()
                    .keys
                    .len()
            })
        };
        let before = keys(&mut cx);
        cx.update(|window, cx| {
            settings.update(cx, |this, cx| this.show_hotkeys(cx));
            let _ = window.draw(cx);
        });
        start_change(&settings, &mut cx);
        cx.update(|window, cx| {
            let _ = window.draw(cx);
            assert_eq!(
                settings.read_with(cx, |s, _| s
                    .keymap
                    .capture
                    .as_ref()
                    .unwrap()
                    .shortcuts
                    .len()),
                before
            );
        });
        let x = cx
            .debug_bounds("shortcut-remove-gentle::FocusFiles-0")
            .unwrap()
            .center();
        cx.simulate_click(x, Modifiers::none());
        cx.simulate_keystrokes("cmd-e");
        cx.update(|window, cx| {
            let _ = window.draw(cx);
            assert_eq!(
                settings.read_with(cx, |s, _| s
                    .keymap
                    .capture
                    .as_ref()
                    .unwrap()
                    .shortcuts
                    .len()),
                before,
                "one removed, one added"
            );
        });

        // The cancel control.
        let esc = cx.debug_bounds("shortcut-capture-cancel").unwrap().center();
        cx.simulate_click(esc, Modifiers::none());
        assert!(
            settings.read_with(&cx, |s, _| s.keymap.capture.is_none()),
            "cancel leaves the change"
        );
        assert!(!path.exists(), "cancel writes nothing");
        assert_eq!(keys(&mut cx), before, "the keys stay");

        // Esc the same way.
        start_change(&settings, &mut cx);
        cx.simulate_keystrokes("escape");
        assert!(settings.read_with(&cx, |s, _| s.keymap.capture.is_none()));
        assert!(!path.exists());
    }

    /// Reset and Unbind keep working as before beside the chips: Reset
    /// removes the action's entries after a save, Unbind nulls its defaults.
    #[gpui::test]
    fn reset_and_unbind_keep_working_beside_the_chips(cx: &mut TestAppContext) {
        use crate::features::workspace::{isolated_with_shell, settings_capture_window};
        const NAME: &str = "features::settings::keyboard::capture_tests::reset_and_unbind_keep_working_beside_the_chips";
        if isolated_with_shell(NAME, false) {
            return;
        }
        let path = crate::shared::keymap::path().unwrap();
        let (settings, mut cx) = settings_capture_window(cx);
        let entries = || {
            std::fs::read_to_string(&path)
                .map(|text| {
                    core_keymap::parse(&text)
                        .bindings
                        .into_iter()
                        .map(|b| (b.keys, b.action))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        };
        let click = |cx: &mut VisualTestContext, selector: &'static str| {
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            let at = cx.debug_bounds(selector).expect(selector).center();
            cx.simulate_click(at, Modifiers::none());
            cx.run_until_parked();
        };
        cx.update(|window, cx| {
            settings.update(cx, |this, cx| this.show_hotkeys(cx));
            let _ = window.draw(cx);
        });
        start_change(&settings, &mut cx);
        assert!(
            settings.read_with(&cx, |s, _| s.keymap.capture.is_some()),
            "the row's change starts"
        );
        cx.simulate_keystrokes("cmd-e");
        click(&mut cx, "shortcut-capture-save");
        let saved = entries();
        assert_eq!(
            saved,
            [("cmd-e".to_string(), Some("gentle::FocusFiles".to_string()))],
            "both defaults are still listed: they stay, nothing is nulled"
        );

        click(&mut cx, "shortcut-reset-gentle::FocusFiles");
        assert!(
            entries()
                .iter()
                .all(|(_, action)| action.is_none()
                    || action.as_deref() != Some("gentle::FocusFiles")),
            "{}",
            std::fs::read_to_string(&path).unwrap()
        );
        click(&mut cx, "shortcut-unbind-gentle::FocusFiles");
        let unbound = entries();
        // Spelled as this platform binds them (a command chord is Ctrl off macOS).
        let defaults: Vec<String> = cx
            .update(|_, cx| crate::app::live_keymap(cx).defaults)
            .into_iter()
            .filter(|d| d.action == "gentle::FocusFiles")
            .map(|d| d.keys)
            .collect();
        assert!(!defaults.is_empty(), "the action has defaults");
        assert_eq!(
            unbound,
            defaults
                .into_iter()
                .map(|keys| (keys, None))
                .collect::<Vec<_>>(),
            "every default key of the action is nulled, once"
        );
    }
}
