//! Extension notices under the core's policy (ADR 0005, spike S7): the
//! same extension and id replace the earlier notice where it stands; one
//! center notice shows at a time and three corner notices, the rest wait in
//! order. The host draws [`NoticeQueue::center`] and
//! [`NoticeQueue::corners`] and starts a notice's timeout when a call
//! returns it as shown; emitting `dismissed` when the person closes one
//! without an action is the host's.

use std::collections::{HashSet, VecDeque};
use std::time::Duration;

use serde_json::{Map, Value};

use super::timers::TIMER_MAX;
use super::{ID_RULE, is_valid_id, truncate};

/// Longer text is cut with `…`: text often comes from data the author
/// doesn't control, and a cut notice is better than none.
pub const TITLE_MAX: usize = 120;
pub const BODY_MAX: usize = 1_000;
pub const ACTION_LABEL_MAX: usize = 40;
/// More actions reject the notice: dropping one would silently remove
/// something the author meant the person to be able to do.
pub const ACTIONS_MAX: usize = 3;
pub const CENTER_VISIBLE: usize = 1;
pub const CORNER_VISIBLE: usize = 3;
/// Waiting notices one extension may have, both placements together; a
/// further one drops that extension's oldest waiting notice, so no
/// extension can grow the queue without bound.
pub const WAITING_PER_EXTENSION: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Placement {
    Center,
    Corner,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoticeAction {
    pub id: String,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub title: String,
    pub body: String,
    pub actions: Vec<NoticeAction>,
    pub placement: Placement,
    /// Closes by itself this long after it shows; `None` stays until closed.
    pub timeout: Option<Duration>,
}

impl Notice {
    /// The argument of `notify`: `{ id, title, body?, actions?: [{ id,
    /// label }], placement?: "center" | "corner" (default corner),
    /// timeoutMs? }`, as the notice id and the notice. Over-long text is cut
    /// (see the limits); a missing id or title, a bad id, more than three
    /// actions or a wrong type rejects it with every problem, joined by `; `.
    pub fn from_json(value: &Value) -> Result<(String, Notice), String> {
        let Some(obj) = value.as_object() else {
            return Err("notice: must be an object".to_string());
        };
        let mut errors = Vec::new();
        let id = notice_id(obj, "id", "id", &mut errors);
        let title = text(obj, "title", "title", TITLE_MAX, true, &mut errors);
        let body = text(obj, "body", "body", BODY_MAX, false, &mut errors);
        let actions = match obj.get("actions") {
            None => Vec::new(),
            Some(Value::Array(items)) if items.len() > ACTIONS_MAX => {
                errors.push(format!("actions: at most {ACTIONS_MAX}"));
                Vec::new()
            }
            Some(Value::Array(items)) => items
                .iter()
                .enumerate()
                .filter_map(|(i, item)| {
                    let Some(action) = item.as_object() else {
                        errors.push(format!("actions[{i}]: must be an object"));
                        return None;
                    };
                    Some(NoticeAction {
                        id: notice_id(action, "id", &format!("actions[{i}].id"), &mut errors),
                        label: text(
                            action,
                            "label",
                            &format!("actions[{i}].label"),
                            ACTION_LABEL_MAX,
                            true,
                            &mut errors,
                        ),
                    })
                })
                .collect(),
            Some(_) => {
                errors.push("actions: must be a list".to_string());
                Vec::new()
            }
        };
        let mut seen = HashSet::new();
        for action in &actions {
            if !seen.insert(action.id.as_str()) {
                errors.push(format!("actions: duplicate id \"{}\"", action.id));
            }
        }
        let placement = match obj.get("placement").map(Value::as_str) {
            None | Some(Some("corner")) => Placement::Corner,
            Some(Some("center")) => Placement::Center,
            Some(_) => {
                errors.push("placement: must be \"center\" or \"corner\"".to_string());
                Placement::Corner
            }
        };
        let timeout = match obj.get("timeoutMs") {
            None => None,
            // Checked as a float, so a number past `u64` is clamped too.
            Some(v) => match v
                .as_f64()
                .filter(|ms| *ms > 0. && ms.is_finite() && ms.fract() == 0.)
            {
                Some(ms) => Some(Duration::from_millis(
                    ms.min(TIMER_MAX.as_millis() as f64) as u64
                )),
                None => {
                    errors.push("timeoutMs: must be a positive whole number".to_string());
                    None
                }
            },
        };
        if errors.is_empty() {
            Ok((
                id,
                Notice {
                    title,
                    body,
                    actions,
                    placement,
                    timeout,
                },
            ))
        } else {
            Err(errors.join("; "))
        }
    }
}

/// `key` of `obj`, following the id rule; `path` names it in errors.
fn notice_id(obj: &Map<String, Value>, key: &str, path: &str, errors: &mut Vec<String>) -> String {
    match obj.get(key) {
        Some(Value::String(id)) if is_valid_id(id) => id.clone(),
        Some(Value::String(_)) => {
            errors.push(format!("{path}: {ID_RULE}"));
            String::new()
        }
        Some(_) => {
            errors.push(format!("{path}: must be a string"));
            String::new()
        }
        None => {
            errors.push(format!("{path}: missing"));
            String::new()
        }
    }
}

/// A text field cut to `max`; `required` ones must not be blank.
fn text(
    obj: &Map<String, Value>,
    key: &str,
    path: &str,
    max: usize,
    required: bool,
    errors: &mut Vec<String>,
) -> String {
    match obj.get(key) {
        Some(Value::String(t)) if required && t.trim().is_empty() => {
            errors.push(format!("{path}: must not be empty"));
            String::new()
        }
        Some(Value::String(t)) => truncate(t, max),
        Some(_) => {
            errors.push(format!("{path}: must be a string"));
            String::new()
        }
        None if required => {
            errors.push(format!("{path}: missing"));
            String::new()
        }
        None => String::new(),
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct NoticeKey {
    pub extension: String,
    pub id: String,
}

impl NoticeKey {
    pub fn new(extension: &str, id: &str) -> Self {
        Self {
            extension: extension.to_string(),
            id: id.to_string(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub key: NoticeKey,
    pub notice: Notice,
    /// Which publication of the id this is, as the caller of
    /// [`NoticeQueue::post`] numbered it: events about the notice carry it.
    pub revision: u64,
    /// Posting order: finds an extension's oldest. A replacement with the
    /// same placement keeps it; moving to another placement counts as a
    /// new posting.
    seq: u64,
}

/// What [`NoticeQueue::close`] took out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Closed {
    pub entry: Entry,
    /// Whether the person could see it (only then may it emit `dismissed`).
    pub was_visible: bool,
    /// Waiting notices that took its place.
    pub shown: Vec<NoticeKey>,
}

#[derive(Clone, Debug)]
struct Lane {
    slots: usize,
    visible: Vec<Entry>,
    waiting: VecDeque<Entry>,
}

impl Lane {
    fn new(slots: usize) -> Self {
        Self {
            slots,
            visible: Vec::new(),
            waiting: VecDeque::new(),
        }
    }

    fn find_mut(&mut self, key: &NoticeKey) -> Option<(&mut Entry, bool)> {
        if let Some(e) = self.visible.iter_mut().find(|e| e.key == *key) {
            return Some((e, true));
        }
        self.waiting
            .iter_mut()
            .find(|e| e.key == *key)
            .map(|e| (e, false))
    }

    fn take(&mut self, key: &NoticeKey) -> Option<(Entry, bool)> {
        if let Some(i) = self.visible.iter().position(|e| e.key == *key) {
            return Some((self.visible.remove(i), true));
        }
        let i = self.waiting.iter().position(|e| e.key == *key)?;
        self.waiting.remove(i).map(|e| (e, false))
    }

    /// Fill free slots from the waiting line. The next is the earliest
    /// waiting notice of the extension showing the fewest, here and in
    /// `elsewhere` (the other placement's visible notices), so one
    /// extension's backlog doesn't keep another's notices waiting.
    fn promote(&mut self, elsewhere: &[Entry]) -> Vec<NoticeKey> {
        let mut shown = Vec::new();
        while self.visible.len() < self.slots {
            let held = |ext: &str| {
                self.visible
                    .iter()
                    .chain(elsewhere)
                    .filter(|e| e.key.extension == ext)
                    .count()
            };
            let Some(next) =
                (0..self.waiting.len()).min_by_key(|&i| held(&self.waiting[i].key.extension))
            else {
                break;
            };
            let entry = self
                .waiting
                .remove(next)
                .expect("index from the waiting line");
            shown.push(entry.key.clone());
            self.visible.push(entry);
        }
        shown
    }
}

#[derive(Clone, Debug)]
pub struct NoticeQueue {
    center: Lane,
    corner: Lane,
    next_seq: u64,
}

impl Default for NoticeQueue {
    fn default() -> Self {
        Self {
            center: Lane::new(CENTER_VISIBLE),
            corner: Lane::new(CORNER_VISIBLE),
            next_seq: 0,
        }
    }
}

impl NoticeQueue {
    /// Post `notice` as publication `revision` of `extension`'s `id`. An existing notice with that
    /// key and placement is replaced where it stands (visible or waiting);
    /// with another placement it moves. Returns the notices that became
    /// visible, a replaced visible one included (its timeout restarts).
    pub fn post(
        &mut self,
        extension: &str,
        id: &str,
        revision: u64,
        notice: Notice,
    ) -> Vec<NoticeKey> {
        let key = NoticeKey::new(extension, id);
        let mut moved_from = None;
        for placement in [Placement::Center, Placement::Corner] {
            let lane = self.lane_mut(placement);
            let Some((entry, visible)) = lane.find_mut(&key) else {
                continue;
            };
            if entry.notice.placement == notice.placement {
                entry.notice = notice;
                entry.revision = revision;
                return if visible { vec![key] } else { Vec::new() };
            }
            lane.take(&key);
            moved_from = Some(placement);
            break;
        }
        self.next_seq += 1;
        let entry = Entry {
            key: key.clone(),
            notice,
            revision,
            seq: self.next_seq,
        };
        let lane = self.lane_mut(entry.notice.placement);
        let placed = lane.visible.len() < lane.slots;
        if placed {
            lane.visible.push(entry);
        } else {
            lane.waiting.push_back(entry);
        }
        // A moved notice counts in its new placement before its old one
        // promotes, and before the waiting cap (as when it promoted first).
        let mut shown = moved_from.map_or_else(Vec::new, |from| self.promote(from));
        if placed {
            shown.push(key);
        } else {
            self.cap_waiting(extension);
        }
        shown
    }

    /// Close `extension`'s `id`; the next waiting notice takes a freed slot.
    pub fn close(&mut self, extension: &str, id: &str) -> Option<Closed> {
        let key = NoticeKey::new(extension, id);
        for placement in [Placement::Center, Placement::Corner] {
            if let Some((entry, was_visible)) = self.lane_mut(placement).take(&key) {
                let shown = if was_visible {
                    self.promote(placement)
                } else {
                    Vec::new()
                };
                return Some(Closed {
                    entry,
                    was_visible,
                    shown,
                });
            }
        }
        None
    }

    /// Drop every notice of `extension` (it was disabled); returns the
    /// notices of others that became visible.
    pub fn remove_extension(&mut self, extension: &str) -> Vec<NoticeKey> {
        let mut shown = Vec::new();
        for placement in [Placement::Center, Placement::Corner] {
            let lane = self.lane_mut(placement);
            lane.visible.retain(|e| e.key.extension != extension);
            lane.waiting.retain(|e| e.key.extension != extension);
            shown.extend(self.promote(placement));
        }
        shown
    }

    /// The revision of `key`'s notice, visible or waiting.
    pub fn revision(&self, key: &NoticeKey) -> Option<u64> {
        [&self.center, &self.corner]
            .into_iter()
            .flat_map(|lane| lane.visible.iter().chain(&lane.waiting))
            .find(|e| e.key == *key)
            .map(|e| e.revision)
    }

    pub fn center(&self) -> Option<&Entry> {
        self.center.visible.first()
    }

    /// Visible corner notices, oldest first.
    pub fn corners(&self) -> &[Entry] {
        &self.corner.visible
    }

    /// Notices waiting for a `placement` slot, next first (before the
    /// fairness rule of promotion picks among them).
    pub fn waiting(&self, placement: Placement) -> impl Iterator<Item = &Entry> {
        match placement {
            Placement::Center => self.center.waiting.iter(),
            Placement::Corner => self.corner.waiting.iter(),
        }
    }

    fn lane_mut(&mut self, placement: Placement) -> &mut Lane {
        match placement {
            Placement::Center => &mut self.center,
            Placement::Corner => &mut self.corner,
        }
    }

    /// Fill `placement`'s free slots, counting what each extension shows
    /// in both placements.
    fn promote(&mut self, placement: Placement) -> Vec<NoticeKey> {
        let (lane, other) = match placement {
            Placement::Center => (&mut self.center, &self.corner),
            Placement::Corner => (&mut self.corner, &self.center),
        };
        lane.promote(&other.visible)
    }

    /// Past [`WAITING_PER_EXTENSION`], drop `extension`'s oldest waiting.
    fn cap_waiting(&mut self, extension: &str) {
        loop {
            let theirs = |lane: &Lane| {
                lane.waiting
                    .iter()
                    .filter(|e| e.key.extension == extension)
                    .map(|e| e.seq)
                    .collect::<Vec<_>>()
            };
            let seqs: Vec<u64> = [theirs(&self.center), theirs(&self.corner)].concat();
            if seqs.len() <= WAITING_PER_EXTENSION {
                return;
            }
            let oldest = seqs.into_iter().min().expect("more than the cap");
            for lane in [&mut self.center, &mut self.corner] {
                lane.waiting.retain(|e| e.seq != oldest);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn notice(title: &str, placement: Placement) -> Notice {
        Notice {
            title: title.to_string(),
            body: String::new(),
            actions: Vec::new(),
            placement,
            timeout: None,
        }
    }

    fn corner(title: &str) -> Notice {
        notice(title, Placement::Corner)
    }

    fn center(title: &str) -> Notice {
        notice(title, Placement::Center)
    }

    fn titles<'a>(entries: impl IntoIterator<Item = &'a Entry>) -> Vec<&'a str> {
        entries
            .into_iter()
            .map(|e| e.notice.title.as_str())
            .collect()
    }

    fn key(ext: &str, id: &str) -> NoticeKey {
        NoticeKey::new(ext, id)
    }

    #[test]
    fn the_same_extension_and_id_replace_in_place() {
        let mut q = NoticeQueue::default();
        for id in ["a", "b", "c", "d", "e"] {
            q.post("x", id, 0, corner(id));
        }
        assert_eq!(q.post("x", "b", 0, corner("B")), vec![key("x", "b")]);
        assert_eq!(titles(q.corners()), ["a", "B", "c"]);
        // A waiting one is replaced where it waits, without showing.
        assert_eq!(q.post("x", "d", 0, corner("D")), vec![]);
        assert_eq!(titles(q.waiting(Placement::Corner)), ["D", "e"]);
        // Another extension's "b" is a different notice.
        q.post("y", "b", 0, corner("yb"));
        assert_eq!(titles(q.waiting(Placement::Corner)), ["D", "e", "yb"]);
    }

    /// A notice keeps the revision it was posted with, shown, waiting or
    /// moved; replacing it brings the new one, and closing it ends it.
    #[test]
    fn a_notice_has_the_revision_of_its_latest_posting() {
        let mut q = NoticeQueue::default();
        for (revision, id) in (1..).zip(["a", "b", "c", "d"]) {
            q.post("x", id, revision, corner(id));
        }
        let revisions = |q: &NoticeQueue| ["a", "b", "c", "d"].map(|id| q.revision(&key("x", id)));
        assert_eq!(revisions(&q), [Some(1), Some(2), Some(3), Some(4)]);
        q.post("x", "a", 5, corner("A"));
        q.post("x", "d", 6, corner("D"));
        q.post("x", "b", 7, center("B"));
        assert_eq!(revisions(&q), [Some(5), Some(7), Some(3), Some(6)]);
        assert_eq!(q.close("x", "a").unwrap().entry.revision, 5);
        assert_eq!(revisions(&q), [None, Some(7), Some(3), Some(6)]);
    }

    #[test]
    fn one_center_notice_shows_and_the_rest_wait_in_order() {
        let mut q = NoticeQueue::default();
        assert_eq!(q.post("x", "one", 0, center("1")), vec![key("x", "one")]);
        assert_eq!(q.post("x", "two", 0, center("2")), vec![]);
        assert_eq!(q.post("y", "three", 0, center("3")), vec![]);
        assert_eq!(q.center().map(|e| e.notice.title.as_str()), Some("1"));
        assert_eq!(titles(q.waiting(Placement::Center)), ["2", "3"]);
        let closed = q.close("x", "one").unwrap();
        assert!(closed.was_visible);
        assert_eq!(closed.entry.notice.title, "1");
        assert_eq!(closed.shown, vec![key("x", "two")]);
        assert_eq!(q.center().map(|e| e.notice.title.as_str()), Some("2"));
    }

    #[test]
    fn a_fourth_corner_notice_waits_until_one_closes() {
        let mut q = NoticeQueue::default();
        for id in ["a", "b", "c"] {
            assert_eq!(q.post("x", id, 0, corner(id)), vec![key("x", id)]);
        }
        assert_eq!(q.post("x", "d", 0, corner("d")), vec![]);
        assert_eq!(titles(q.corners()), ["a", "b", "c"]);
        // A center notice doesn't take a corner slot.
        assert_eq!(q.post("x", "m", 0, center("m")), vec![key("x", "m")]);
        let closed = q.close("x", "b").unwrap();
        assert_eq!(closed.shown, vec![key("x", "d")]);
        assert_eq!(titles(q.corners()), ["a", "c", "d"]);
        // Closing a waiting one frees nothing; closing what's not there is None.
        q.post("x", "e", 0, corner("e"));
        let waiting = q.close("x", "e").unwrap();
        assert!(!waiting.was_visible && waiting.shown.is_empty());
        assert_eq!(q.close("x", "e"), None);
    }

    #[test]
    fn a_freed_corner_goes_to_the_extension_showing_the_fewest() {
        let mut q = NoticeQueue::default();
        for id in ["a", "b", "c", "d"] {
            q.post("x", id, 0, corner(id));
        }
        q.post("y", "e", 0, corner("e"));
        // x's "d" waited first, but x already shows two.
        assert_eq!(q.close("x", "a").unwrap().shown, vec![key("y", "e")]);
        assert_eq!(q.close("x", "b").unwrap().shown, vec![key("x", "d")]);
        assert_eq!(titles(q.corners()), ["c", "e", "d"]);
    }

    #[test]
    fn a_freed_corner_counts_what_each_extension_shows_in_the_center_too() {
        let mut q = NoticeQueue::default();
        q.post("a", "m", 0, center("am"));
        q.post("b", "b1", 0, corner("b1"));
        q.post("c", "c1", 0, corner("c1"));
        q.post("c", "c2", 0, corner("c2"));
        q.post("b", "b2", 0, corner("b2"));
        q.post("a", "a1", 0, corner("a1"));
        // a and b each show one notice; b's waited first.
        assert_eq!(q.close("c", "c1").unwrap().shown, vec![key("b", "b2")]);
        assert_eq!(titles(q.corners()), ["b1", "c2", "b2"]);
    }

    #[test]
    fn a_moved_notice_counts_in_its_new_placement_when_its_old_slot_frees() {
        let mut q = NoticeQueue::default();
        q.post("a", "x", 0, corner("x"));
        q.post("b", "b1", 0, corner("b1"));
        q.post("c", "c1", 0, corner("c1"));
        q.post("b", "b2", 0, corner("b2"));
        q.post("a", "a2", 0, corner("a2"));
        // Once x shows in the center, a and b each show one; b's waited first.
        assert_eq!(
            q.post("a", "x", 0, center("X")),
            vec![key("b", "b2"), key("a", "x")]
        );
        assert_eq!(titles(q.corners()), ["b1", "c1", "b2"]);
        assert_eq!(q.center().map(|e| e.notice.title.as_str()), Some("X"));
    }

    #[test]
    fn a_new_placement_moves_the_notice() {
        let mut q = NoticeQueue::default();
        for id in ["a", "b", "c", "d"] {
            q.post("x", id, 0, corner(id));
        }
        assert_eq!(
            q.post("x", "a", 0, center("A")),
            vec![key("x", "d"), key("x", "a")]
        );
        assert_eq!(titles(q.corners()), ["b", "c", "d"]);
        assert_eq!(q.center().map(|e| e.notice.title.as_str()), Some("A"));
    }

    #[test]
    fn removing_an_extension_drops_its_notices_and_promotes_others() {
        let mut q = NoticeQueue::default();
        q.post("x", "m", 0, center("xm"));
        q.post("y", "m", 0, center("ym"));
        for id in ["a", "b", "c", "d"] {
            q.post("x", id, 0, corner(id));
        }
        q.post("y", "e", 0, corner("e"));
        assert_eq!(q.remove_extension("x"), vec![key("y", "m"), key("y", "e")]);
        assert_eq!(q.center().map(|e| e.notice.title.as_str()), Some("ym"));
        assert_eq!(titles(q.corners()), ["e"]);
        assert_eq!(q.waiting(Placement::Corner).count(), 0);
    }

    #[test]
    fn an_extension_keeps_at_most_8_waiting_and_loses_its_oldest() {
        let mut q = NoticeQueue::default();
        for id in ["a", "b", "c"] {
            q.post("y", id, 0, corner(id));
        }
        q.post("y", "keep", 0, corner("keep"));
        q.post("x", "m", 0, center("m"));
        q.post("x", "w0", 0, center("w0"));
        for i in 1..9 {
            q.post("x", &format!("w{i}"), 0, corner(&format!("w{i}")));
        }
        // x has 9 waiting (1 center, 8 corner): its oldest, the center w0, goes.
        assert_eq!(q.waiting(Placement::Center).count(), 0);
        assert_eq!(
            titles(q.waiting(Placement::Corner)),
            ["keep", "w1", "w2", "w3", "w4", "w5", "w6", "w7", "w8"]
        );
        q.post("x", "w9", 0, corner("w9"));
        assert_eq!(
            titles(q.waiting(Placement::Corner)),
            ["keep", "w2", "w3", "w4", "w5", "w6", "w7", "w8", "w9"]
        );
    }

    #[test]
    fn notify_payloads_are_bounded() {
        let (id, n) = Notice::from_json(&json!({
            "id": "drink",
            "title": "t".repeat(121),
            "body": "b".repeat(1_001),
            "actions": [{ "id": "done", "label": "l".repeat(41) }],
            "placement": "center",
            "timeoutMs": 5000
        }))
        .unwrap();
        assert_eq!(id, "drink");
        assert_eq!(n.title, format!("{}…", "t".repeat(119)));
        assert_eq!(n.body.chars().count(), 1_000);
        assert_eq!(n.actions[0].label, format!("{}…", "l".repeat(39)));
        assert_eq!(n.placement, Placement::Center);
        assert_eq!(n.timeout, Some(Duration::from_secs(5)));

        let (_, plain) =
            Notice::from_json(&json!({ "id": "a", "title": "t".repeat(120) })).unwrap();
        assert_eq!(plain.title, "t".repeat(120));
        assert_eq!(
            (plain.placement, plain.timeout, plain.body.as_str()),
            (Placement::Corner, None, "")
        );

        let action = |i: usize| json!({ "id": format!("a{i}"), "label": "L" });
        assert!(Notice::from_json(&json!({ "id": "a", "title": "T", "actions": (0..3).map(action).collect::<Vec<_>>() })).is_ok());
        assert_eq!(
            Notice::from_json(
                &json!({ "id": "a", "title": "T", "actions": (0..4).map(action).collect::<Vec<_>>() })
            ),
            Err("actions: at most 3".to_string())
        );
        assert_eq!(
            Notice::from_json(&json!({
                "id": "../x", "title": " ", "placement": "top", "timeoutMs": 0,
                "actions": [{ "id": "ok", "label": "A" }, { "id": "ok", "label": "B" }]
            })),
            Err([
                format!("id: {ID_RULE}"),
                "title: must not be empty".to_string(),
                "actions: duplicate id \"ok\"".to_string(),
                "placement: must be \"center\" or \"corner\"".to_string(),
                "timeoutMs: must be a positive whole number".to_string(),
            ]
            .join("; "))
        );
    }

    /// Any positive whole number of milliseconds, however large or however
    /// JSON wrote it, waits at most the longest timer; anything else rejects.
    #[test]
    fn notice_timeouts_clamp_large_whole_numbers() {
        let timeout = |ms: Value| {
            Notice::from_json(&json!({ "id": "a", "title": "T", "timeoutMs": ms }))
                .map(|(_, n)| n.timeout)
        };
        for ms in [json!(1e19), json!(1e20), json!(u64::MAX), json!(1e300)] {
            assert_eq!(timeout(ms), Ok(Some(TIMER_MAX)));
        }
        assert_eq!(timeout(json!(5000.0)), Ok(Some(Duration::from_secs(5))));
        for ms in [json!(0), json!(-1), json!(1.5), json!("5")] {
            assert_eq!(
                timeout(ms),
                Err("timeoutMs: must be a positive whole number".to_string())
            );
        }
    }
}
