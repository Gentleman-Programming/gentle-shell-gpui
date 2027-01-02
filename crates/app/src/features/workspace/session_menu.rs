//! The right-click menu of a session's row: one list of actions, so a row
//! kind can't miss one added to it. The builder is
//! `Workspace::tab_actions_menu`, in `tab_panel`.

use super::tab_panel::TabMenu;
use super::*;

/// Declares the actions and [`SessionRowAction::ALL`] from one list, so none
/// can be left out of the menu. Declaration order is menu order.
macro_rules! session_row_actions {
    ($($action:ident),+ $(,)?) => {
        /// An action of a session row's menu. Every row kind decides on each
        /// one in [`SessionRow::availability`]: no wildcard arm there.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub(super) enum SessionRowAction {
            $($action),+
        }

        impl SessionRowAction {
            const ALL: &[Self] = &[$(Self::$action),+];
        }
    };
}

session_row_actions!(Pin, Rename, MoveUp, MoveDown, LeaveRunning, Close);

impl SessionRowAction {
    /// Actions of the same group sit together; a separator parts groups.
    fn group(self) -> u8 {
        match self {
            Self::Pin | Self::Rename => 0,
            Self::MoveUp | Self::MoveDown => 1,
            Self::LeaveRunning | Self::Close => 2,
        }
    }
}

/// Whether a row's menu offers an action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Availability {
    Enabled,
    Disabled,
    Hidden,
}

impl Availability {
    fn enabled_if(enabled: bool) -> Self {
        if enabled {
            Self::Enabled
        } else {
            Self::Disabled
        }
    }
}

/// One line of the menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Entry {
    Separator,
    Item(SessionRowAction, bool),
}

/// The row a menu opened on.
#[derive(Clone, Copy)]
pub(super) enum SessionRow {
    /// A tab of a workspace.
    Tab(TabMenu),
}

impl SessionRow {
    fn availability(self, action: SessionRowAction) -> Availability {
        use Availability::{Enabled, Hidden};
        use SessionRowAction as A;
        match self {
            Self::Tab(tab) => match action {
                A::Pin => Enabled,
                // Renaming needs a live session, which an unbuilt tab doesn't
                // have (and building it just to rename isn't worth it).
                A::Rename => Availability::enabled_if(tab.can_rename),
                // Horizontal tabs are dragged instead.
                A::MoveUp | A::MoveDown if tab.compact => Hidden,
                A::MoveUp => Availability::enabled_if(tab.can_up),
                A::MoveDown => Availability::enabled_if(tab.can_down),
                A::LeaveRunning if !tab.on_server => Hidden,
                A::LeaveRunning => Enabled,
                A::Close => Enabled,
            },
        }
    }

    /// The menu's lines, in order.
    pub(super) fn entries(self) -> Vec<Entry> {
        let mut entries = Vec::new();
        let mut group = None;
        for &action in SessionRowAction::ALL {
            let availability = self.availability(action);
            if availability == Availability::Hidden {
                continue;
            }
            if group.is_some_and(|group| group != action.group()) {
                entries.push(Entry::Separator);
            }
            group = Some(action.group());
            entries.push(Entry::Item(action, availability == Availability::Enabled));
        }
        entries
    }
}

impl Workspace {
    /// Do what `action` of `row`'s menu says.
    pub(super) fn run_session_action(
        &mut self,
        row: SessionRow,
        action: SessionRowAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use SessionRowAction as A;
        match row {
            SessionRow::Tab(TabMenu { space, id, .. }) => match action {
                A::Pin => self.toggle_tab_pin(space, id, cx),
                A::Rename => {
                    if let Some(i) = self
                        .space()
                        .and_then(|s| s.tabs.iter().position(|t| t.id == id))
                    {
                        self.start_tab_rename(i, window, cx);
                    }
                }
                A::MoveUp => self.move_tab_by(space, id, -1, cx),
                A::MoveDown => self.move_tab_by(space, id, 1, cx),
                A::LeaveRunning => self.leave_tab_running(space, id, window, cx),
                A::Close => self.close_tab_by_id(id, window, cx),
            },
        }
    }
}
