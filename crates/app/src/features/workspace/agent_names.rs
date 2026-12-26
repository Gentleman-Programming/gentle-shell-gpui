//! What agents' tabs are called ([`AgentNames`], `agentNames` in the app's
//! `settings.json`): after their conversation, or after the folder they
//! started in unless a person named the tab.

use gentle_core::workspaces::AgentNames;
use gpui_kit::{App, Global};

use crate::shared::themes;

/// The naming in force.
pub(crate) struct Choice(pub(crate) AgentNames);

impl Global for Choice {}

/// Read the saved naming.
pub fn init(cx: &mut App) {
    let saved = themes::store_path()
        .and_then(|path| themes::read_key(&path, AgentNames::SETTINGS_KEY))
        .map(|value| AgentNames::from_json(&value))
        .unwrap_or_default();
    cx.set_global(Choice(saved));
}

pub fn choice(cx: &App) -> AgentNames {
    cx.try_global::<Choice>()
        .map_or_else(AgentNames::default, |choice| choice.0)
}

/// Choose and save, written at once like the other choices.
pub fn set_choice(choice: AgentNames, cx: &mut App) {
    cx.set_global(Choice(choice));
    let Some(path) = themes::store_path() else {
        return;
    };
    if let Err(err) = themes::write_key(&path, AgentNames::SETTINGS_KEY, choice.to_json()) {
        eprintln!("gentle-shell-gpui: could not save the agent names: {err}");
    }
}
