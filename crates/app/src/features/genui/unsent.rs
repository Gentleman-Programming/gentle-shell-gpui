//! The edits not sent to the agent yet, kept in the app's data folder by
//! session file and surface (`store.rs`) for when the app opens again. They
//! come back as edits still to be sent: nothing here sends them.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use gentle_core::transcript::Item;
use gpui_kit::{App, Entity};
use serde_json::{Map, Value};

use super::{GenUi, PanelView, Surface, store};

/// What is kept for one conversation, and what the file lacks of it.
#[derive(Default)]
pub(super) struct Unsent {
    /// The session file it is kept by; `None` until the tab has one.
    session: Option<PathBuf>,
    /// Each surface's entry ([`PanelView::kept`]), as the file has it once
    /// written.
    kept: Map<String, Value>,
    /// Surfaces just made, or that show another version: their entry goes
    /// back in them.
    owed: HashSet<String>,
    /// Surfaces the user changed since, whose entry is out of date.
    edited: HashSet<String>,
    /// `kept` differs from the file.
    unwritten: bool,
    /// A write is on its way.
    scheduled: bool,
}

impl Unsent {
    /// The surface `id` was made, or shows another version: it gets the
    /// edits kept for it.
    pub fn owe(&mut self, id: &str) {
        self.owed.insert(id.to_string());
    }

    /// The agent closed `id`.
    pub fn forget(&mut self, id: &str) {
        self.edited.remove(id);
        self.unwritten |= self.kept.remove(id).is_some();
    }
}

impl GenUi {
    /// The user edited, undid or discarded in the surface `id`, or the
    /// agent answered what was sent.
    pub fn edited(&mut self, id: String) {
        self.unsent.edited.insert(id);
    }

    /// Bring the entries of the surfaces edited since up to date.
    pub(super) fn note_edits(&mut self, cx: &App) {
        for id in std::mem::take(&mut self.unsent.edited) {
            let Some(surface) = self.surfaces.get(&id) else {
                continue;
            };
            let now = match surface {
                Surface::Panel(view) => view.read(cx).kept(),
                _ => None,
            };
            if self.unsent.kept.get(&id) != now.as_ref() {
                match now {
                    Some(entry) => self.unsent.kept.insert(id, entry),
                    None => self.unsent.kept.remove(&id),
                };
                self.unsent.unwritten = true;
            }
        }
    }

    /// The conversation is saved at `session`: read the edits kept for it.
    /// Another conversation's are written and leave the surfaces; those made
    /// before it had a file, or under another path to the same file (a WSL
    /// launch; a session file's name is unique), stay and move to this one.
    pub fn keep_edits_for(&mut self, session: Option<&Path>, items: &[Item], cx: &mut App) {
        let Some(session) = session else { return };
        if self.unsent.session.as_deref() == Some(session) {
            return;
        }
        let mut before = self.unsent.session.take();
        if before
            .as_deref()
            .is_some_and(|before| before.file_name() != session.file_name())
        {
            self.unsent.session = before.take();
            self.save_edits(cx);
            for view in self.edit_panels() {
                view.update(cx, |view, cx| view.drop_edits(cx));
            }
            self.unsent = Unsent {
                scheduled: self.unsent.scheduled,
                ..Unsent::default()
            };
        }
        self.note_edits(cx);
        self.unsent.session = Some(session.to_path_buf());
        let Some(dir) = store::dir(cx) else { return };
        let renamed = before.filter(|_| self.unsent.unwritten || !self.unsent.kept.is_empty());
        for (id, entry) in store::edits(&dir, session) {
            if self.unsent.kept.insert(id.clone(), entry).is_none() {
                self.unsent.owed.insert(id);
            } else {
                // Those made meanwhile go on top of the ones kept here.
                self.put_back(&id, items, true, cx);
                self.unsent.edited.insert(id);
            }
        }
        if let Some(before) = renamed {
            self.unsent.unwritten = true;
            self.save_edits(cx);
            if !self.unsent.unwritten
                && let Err(error) = store::set_edits(&dir, &before, &Map::new())
            {
                eprintln!("gentle-shell-gpui: could not move unsent edits: {error}");
            }
        }
    }

    fn edit_panels(&self) -> Vec<Entity<PanelView>> {
        (self.surfaces.values())
            .filter_map(|surface| match surface {
                Surface::Panel(view) => Some(view.clone()),
                _ => None,
            })
            .collect()
    }

    /// Put the kept edits back in the surfaces that are owed them. `items`
    /// tell what the agent did since.
    pub fn restore_edits(&mut self, items: &[Item], cx: &mut App) {
        for id in std::mem::take(&mut self.unsent.owed) {
            self.put_back(&id, items, false, cx);
        }
    }

    /// Put the entry of the surface `id` back in it ([`PanelView::restore`]),
    /// and keep what is left of it.
    fn put_back(&mut self, id: &str, items: &[Item], under: bool, cx: &mut App) {
        let (Some(Surface::Panel(view)), Some(entry)) =
            (self.surfaces.get(id), self.unsent.kept.get(id))
        else {
            return;
        };
        let left = view.update(cx, |view, cx| view.restore(entry, items, under, cx));
        if left != *entry {
            if left.is_null() {
                self.unsent.kept.remove(id);
            } else {
                self.unsent.kept.insert(id.to_string(), left);
            }
            self.unsent.unwritten = true;
        }
    }

    /// Whether the caller has to write the edits a moment from now
    /// ([`Self::save_edits`]): something changed, and no write is waiting.
    pub fn schedule_edits(&mut self) -> bool {
        let unsent = &mut self.unsent;
        let due = unsent.session.is_some() && (unsent.unwritten || !unsent.edited.is_empty());
        due && !std::mem::replace(&mut unsent.scheduled, true)
    }

    /// Write the edits that changed since the last write that went well.
    pub fn save_edits(&mut self, cx: &App) {
        self.unsent.scheduled = false;
        self.note_edits(cx);
        let (Some(dir), Some(session)) = (store::dir(cx), &self.unsent.session) else {
            return;
        };
        if !self.unsent.unwritten {
            return;
        }
        match store::set_edits(&dir, session, &self.unsent.kept) {
            Ok(()) => self.unsent.unwritten = false,
            Err(error) => eprintln!("gentle-shell-gpui: could not save unsent edits: {error}"),
        }
    }
}
