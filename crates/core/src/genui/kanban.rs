//! The kanban kind: columns of cards the user drags between and within
//! columns, adds, edits and removes.

use serde_json::{Map, Value, json};

use super::diagram::{Errors, MAX_LABEL, MAX_TEXT, array, id_of, text, truncate};
use super::edits::{Editable, Words, counted, fresh_id, list_names};
use super::refs::CodeRef;

pub const MAX_COLUMNS: usize = 12;
pub const MAX_CARDS: usize = 300;
pub const MAX_TAGS: usize = 8;
pub const MAX_TAG: usize = 40;
pub const MAX_TITLE: usize = 120;

#[derive(Debug, Clone, PartialEq)]
pub struct Column {
    pub id: String,
    pub label: String,
    /// Work-in-progress limit: more cards are allowed but flagged.
    pub limit: Option<u32>,
    /// A card dropped here asks the agent to dispatch a subagent for it.
    pub starts: bool,
}

/// Who works a card: the subagent the agent should dispatch for it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CardAgent {
    /// The subagent to use (the agent picks one when absent).
    pub name: Option<String>,
    /// What to tell it (default: the card's title and description).
    pub task: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Card {
    pub id: String,
    pub title: String,
    pub column: String,
    pub description: Option<String>,
    pub tags: Vec<String>,
    pub assignee: Option<String>,
    /// The code this card is about (`ref`).
    pub code_ref: Option<CodeRef>,
    pub agent: Option<CardAgent>,
    /// The dispatched subagent's id, as the agent reported it: the card
    /// follows that subagent's live status.
    pub agent_id: Option<String>,
}

impl Card {
    fn to_value(&self) -> Value {
        let mut map = Map::new();
        map.insert("id".into(), json!(self.id));
        map.insert("title".into(), json!(self.title));
        map.insert("column".into(), json!(self.column));
        if let Some(description) = &self.description {
            map.insert("description".into(), json!(description));
        }
        if !self.tags.is_empty() {
            map.insert("tags".into(), json!(self.tags));
        }
        if let Some(assignee) = &self.assignee {
            map.insert("assignee".into(), json!(assignee));
        }
        if let Some(code_ref) = &self.code_ref {
            map.insert("ref".into(), code_ref.to_value());
        }
        if let Some(agent) = &self.agent {
            let mut a = Map::new();
            if let Some(name) = &agent.name {
                a.insert("name".into(), json!(name));
            }
            if let Some(task) = &agent.task {
                a.insert("task".into(), json!(task));
            }
            map.insert("agent".into(), Value::Object(a));
        }
        if let Some(id) = &self.agent_id {
            map.insert("agentId".into(), json!(id));
        }
        Value::Object(map)
    }
}

/// Cards are kept grouped by column, in column order; within a column,
/// their order is the board's.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Board {
    pub columns: Vec<Column>,
    pub cards: Vec<Card>,
}

/// `agent: {name?, task?}` (a string is the name); `None` when it names nothing.
fn card_agent(raw: Option<&Value>) -> Option<CardAgent> {
    let agent = match raw? {
        Value::String(_) => CardAgent {
            name: text(raw, MAX_LABEL),
            task: None,
        },
        Value::Object(o) => CardAgent {
            name: text(o.get("name"), MAX_LABEL),
            task: text(o.get("task"), MAX_TEXT),
        },
        _ => return None,
    };
    (agent != CardAgent::default()).then_some(agent)
}

fn clean_tags(tags: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for tag in tags {
        let tag = truncate(tag.trim(), MAX_TAG);
        if !tag.is_empty() && !out.contains(&tag) && out.len() < MAX_TAGS {
            out.push(tag);
        }
    }
    out
}

impl Board {
    pub fn parse(spec: &Value) -> Result<Board, Vec<String>> {
        let Some(spec) = spec.as_object() else {
            return Err(vec!["the spec must be a JSON object".into()]);
        };
        let Some(columns_raw) = spec.get("columns").and_then(Value::as_array) else {
            return Err(vec!["\"columns\" must be an array".into()]);
        };
        let cards_raw = match spec.get("cards") {
            None | Some(Value::Null) => &[][..],
            Some(Value::Array(cards)) => cards.as_slice(),
            Some(_) => return Err(vec!["\"cards\" must be an array".into()]),
        };
        let mut errors = Errors::default();
        if columns_raw.is_empty() {
            errors.push("a board needs at least one column".into());
        }
        if columns_raw.len() > MAX_COLUMNS {
            errors.push(format!(
                "too many columns ({}, at most {MAX_COLUMNS})",
                columns_raw.len()
            ));
        }
        if cards_raw.len() > MAX_CARDS {
            errors.push(format!(
                "too many cards ({}, at most {MAX_CARDS})",
                cards_raw.len()
            ));
        }
        let mut columns: Vec<Column> = Vec::new();
        for (i, raw) in columns_raw.iter().enumerate().take(MAX_COLUMNS) {
            // "columns": ["To do", "Done"] is a shorthand for labels.
            let (id, label) = match raw {
                Value::String(s) => (
                    Some(fresh_id(s, "column", |id| {
                        columns.iter().any(|c| c.id == id)
                    })),
                    text(Some(raw), MAX_LABEL),
                ),
                _ => (
                    raw.get("id").and_then(id_of),
                    text(raw.get("label"), MAX_LABEL),
                ),
            };
            let Some(id) = id else {
                errors.push(format!("column #{} has no id", i + 1));
                continue;
            };
            if columns.iter().any(|c| c.id == id) {
                errors.push(format!("duplicate column id \"{id}\""));
                continue;
            }
            columns.push(Column {
                label: label.unwrap_or_else(|| id.clone()),
                limit: raw
                    .get("limit")
                    .and_then(Value::as_u64)
                    .filter(|l| *l > 0)
                    .map(|l| l.min(999) as u32),
                starts: raw.get("starts").and_then(Value::as_bool) == Some(true),
                id,
            });
        }
        let mut cards: Vec<Card> = Vec::new();
        for (i, raw) in cards_raw.iter().enumerate().take(MAX_CARDS) {
            let title = text(raw.get("title").or_else(|| raw.get("label")), MAX_TITLE);
            let id = raw.get("id").and_then(id_of);
            let Some(title) = title.or_else(|| id.clone()) else {
                errors.push(format!("card #{} has no title", i + 1));
                continue;
            };
            let id = id
                .unwrap_or_else(|| fresh_id(&title, "card", |id| cards.iter().any(|c| c.id == id)));
            if cards.iter().any(|c| c.id == id) {
                errors.push(format!("duplicate card id \"{id}\""));
                continue;
            }
            let column = match raw.get("column").and_then(id_of) {
                Some(column) if columns.iter().any(|c| c.id == column) => column,
                Some(column) => {
                    errors.push(format!(
                        "card \"{id}\" is in column \"{column}\", which is not in columns"
                    ));
                    continue;
                }
                // No column: the first one.
                None => match columns.first() {
                    Some(first) => first.id.clone(),
                    None => continue,
                },
            };
            let tags: Vec<String> = array(raw.get("tags"))
                .iter()
                .filter_map(|t| t.as_str().map(str::to_string))
                .collect();
            let code_ref = CodeRef::field(raw).unwrap_or_else(|error| {
                errors.push(format!("card \"{id}\": ref {error}"));
                None
            });
            cards.push(Card {
                id,
                title,
                column,
                description: text(raw.get("description"), MAX_TEXT),
                tags: clean_tags(&tags),
                assignee: text(raw.get("assignee"), MAX_LABEL),
                code_ref,
                agent: card_agent(raw.get("agent")),
                agent_id: raw.get("agentId").and_then(id_of),
            });
        }
        if !errors.0.is_empty() {
            return Err(errors.0);
        }
        let mut board = Board { columns, cards };
        board.group();
        Ok(board)
    }

    /// Cards grouped by column in column order (stable within a column).
    fn group(&mut self) {
        let columns = &self.columns;
        self.cards
            .sort_by_key(|card| columns.iter().position(|c| c.id == card.column));
    }

    /// Cards `working` has in a `starts` column that `base` had elsewhere
    /// (or didn't have) and that have no subagent yet: what dropping them
    /// there asks the agent to dispatch.
    pub fn dispatches(base: &Board, working: &Board) -> Vec<String> {
        let starts = |board: &Board, column: &str| board.column(column).is_some_and(|c| c.starts);
        working
            .cards
            .iter()
            .filter(|card| card.agent_id.is_none() && starts(working, &card.column))
            .filter(|card| {
                base.card(&card.id)
                    .is_none_or(|before| !starts(base, &before.column))
            })
            .map(|card| card.id.clone())
            .collect()
    }

    pub fn column(&self, id: &str) -> Option<&Column> {
        self.columns.iter().find(|c| c.id == id)
    }

    pub fn card(&self, id: &str) -> Option<&Card> {
        self.cards.iter().find(|c| c.id == id)
    }

    /// Ids of `column`'s cards, top to bottom.
    pub fn ids(&self, column: &str) -> Vec<String> {
        self.cards
            .iter()
            .filter(|c| c.column == column)
            .map(|c| c.id.clone())
            .collect()
    }

    pub fn fresh_id(&self, title: &str) -> String {
        fresh_id(title, "card", |id| self.card(id).is_some())
    }

    /// `column`'s order with `card` dropped at `index` (an index among the
    /// column's other cards): what a drop sends as [`Change::Order`].
    pub fn dropped(&self, card: &str, column: &str, index: usize) -> Vec<String> {
        let mut ids: Vec<String> = self
            .ids(column)
            .into_iter()
            .filter(|id| id != card)
            .collect();
        ids.insert(index.min(ids.len()), card.to_string());
        ids
    }

    /// Put `card` in `column`, after the nearest card before it in `order`
    /// that is there: the column's others keep their places.
    fn put(&self, card: &str, column: &str, order: &[String]) -> Change {
        let mut ids = self.dropped(card, column, 0);
        let before = order.iter().take_while(|id| *id != card);
        let at = before.filter_map(|id| ids.iter().position(|i| i == id));
        let at = at.last().unwrap_or(0);
        ids[..=at].rotate_left(1);
        let (column, cards) = (column.to_string(), ids);
        Change::Order { column, cards }
    }

    fn label_of(&self, column: &str) -> String {
        self.column(column)
            .map_or_else(|| column.to_string(), |c| c.label.clone())
    }
}

/// Where a card dragged over a column lands: the index among the column's
/// other cards whose middle is below `y` (card tops and heights, in the
/// column's coordinates, without the dragged card).
pub fn drop_index(y: f32, slots: &[(f32, f32)]) -> usize {
    slots
        .iter()
        .position(|(top, height)| y < top + height / 2.)
        .unwrap_or(slots.len())
}

/// `None` = unchanged; a cleared optional is `Some(None)`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CardPatch {
    pub title: Option<String>,
    pub description: Option<Option<String>>,
    pub tags: Option<Vec<String>>,
    pub assignee: Option<Option<String>>,
}

impl CardPatch {
    /// A patch for each field this one changes.
    fn fields(self) -> impl Iterator<Item = Self> {
        let mut each = [(); 4].map(|()| Self::default());
        each[0].title = self.title;
        each[1].description = self.description;
        each[2].tags = self.tags;
        each[3].assignee = self.assignee;
        each.into_iter().filter(|patch| *patch != Self::default())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    /// Appended at the bottom of its column.
    AddCard {
        card: Card,
    },
    UpdateCard {
        card: String,
        patch: CardPatch,
    },
    RemoveCard {
        card: String,
    },
    /// `column`'s cards are now `cards`, top to bottom (cards from other
    /// columns move into it); cards it held that aren't listed stay below.
    Order {
        column: String,
        cards: Vec<String>,
    },
}

impl Editable for Board {
    type Change = Change;

    /// Adds, orders (by column), updates, removes.
    fn diff(old: &Self, new: &Self) -> Vec<Change> {
        let mut changes = Vec::new();
        let mut sim = old.clone();
        for card in &new.cards {
            if old.card(&card.id).is_none() {
                let change = Change::AddCard { card: card.clone() };
                let _ = sim.apply(&change);
                changes.push(change);
            }
        }
        for column in &new.columns {
            let wanted = new.ids(&column.id);
            let now: Vec<String> = sim
                .ids(&column.id)
                .into_iter()
                .filter(|id| new.card(id).is_some_and(|c| c.column == column.id))
                .collect();
            if now != wanted {
                let change = Change::Order {
                    column: column.id.clone(),
                    cards: wanted,
                };
                let _ = sim.apply(&change);
                changes.push(change);
            }
        }
        for card in &new.cards {
            let Some(o) = old.card(&card.id) else {
                continue;
            };
            let patch = CardPatch {
                title: (o.title != card.title).then(|| card.title.clone()),
                description: (o.description != card.description).then(|| card.description.clone()),
                tags: (o.tags != card.tags).then(|| card.tags.clone()),
                assignee: (o.assignee != card.assignee).then(|| card.assignee.clone()),
            };
            if patch != CardPatch::default() {
                changes.push(Change::UpdateCard {
                    card: card.id.clone(),
                    patch,
                });
            }
        }
        for card in &old.cards {
            if new.card(&card.id).is_none() {
                changes.push(Change::RemoveCard {
                    card: card.id.clone(),
                });
            }
        }
        changes
    }

    /// A column's cards, one moved into it at a time and then, when its own
    /// changed places, its whole order. A card's fields one at a time: the
    /// agent may have made one and not the others. Removals first: a full
    /// board has no room for a new card until then.
    fn steps(old: &Self, new: &Self) -> Vec<Change> {
        let (mut sim, mut steps) = (old.clone(), Vec::new());
        let mut changes = Self::diff(old, new);
        changes.sort_by_key(|c| !matches!(c, Change::RemoveCard { .. }));
        for change in changes {
            let mut ordered = false;
            if let Change::Order { column, cards } = &change {
                for card in cards {
                    if sim.card(card).is_some_and(|c| &c.column != column) {
                        let step = sim.put(card, column, cards);
                        let _ = sim.apply(&step);
                        steps.push(step);
                    }
                }
                let ids = sim.ids(column);
                ordered = ids.iter().filter(|id| cards.contains(id)).eq(cards);
            }
            if !ordered {
                let _ = sim.apply(&change);
                match change {
                    Change::UpdateCard { card, patch } => {
                        steps.extend(patch.fields().map(|patch| Change::UpdateCard {
                            card: card.clone(),
                            patch,
                        }))
                    }
                    change => steps.push(change),
                }
            }
        }
        steps
    }

    /// A card is moved only from the column the user took it from: where the
    /// agent put it meanwhile, it stays, as cards the user didn't move do.
    /// Where older edits of the user's put it (`over`), it doesn't.
    fn onto(change: &Change, from: &Self, now: &Self, over: bool) -> Change {
        let Change::Order { column, cards } = change else {
            return change.clone();
        };
        let at = |board: &Self, id: &str| board.card(id).map(|c| c.column.clone());
        let column = column.clone();
        let taken = |id: &&String| at(from, id).as_ref() != Some(&column);
        match cards.iter().find(taken) {
            Some(card) if at(now, card).is_none() => change.clone(),
            Some(card) if over || at(now, card) == at(from, card) => now.put(card, &column, cards),
            Some(_) => Change::Order {
                column,
                cards: Vec::new(),
            },
            None => {
                let mut cards = cards.clone();
                cards.retain(|id| at(now, id).as_ref() == Some(&column));
                Change::Order { column, cards }
            }
        }
    }

    /// Each card added, removed, edited or moved to another column is one,
    /// and so is a column whose cards only changed order.
    fn count(old: &Self, new: &Self) -> usize {
        if Self::diff(old, new).is_empty() {
            return 0;
        }
        let gone = old.cards.iter().filter(|c| new.card(&c.id).is_none());
        // By what `diff` compares: the agent sets the other fields.
        let touched = new.cards.iter().filter(|card| {
            old.card(&card.id).is_none_or(|was| {
                was.column != card.column
                    || was.title != card.title
                    || was.description != card.description
                    || was.tags != card.tags
                    || was.assignee != card.assignee
            })
        });
        let reordered = new.columns.iter().filter(|column| {
            let stayed = |board: &Self, other: &Self| -> Vec<String> {
                let mut ids = board.ids(&column.id);
                ids.retain(|id| other.card(id).is_some_and(|c| c.column == column.id));
                ids
            };
            stayed(old, new) != stayed(new, old)
        });
        gone.count() + touched.count() + reordered.count()
    }

    fn apply(&mut self, change: &Change) -> Result<(), String> {
        let unknown = |id: &str| format!("unknown card \"{id}\"");
        match change {
            Change::AddCard { card } => {
                if card.id.trim().is_empty() || card.title.trim().is_empty() {
                    return Err("a new card needs an id and a title".into());
                }
                if self.card(&card.id).is_some() {
                    return Err(format!("card \"{}\" already exists", card.id));
                }
                if self.column(&card.column).is_none() {
                    return Err(format!("unknown column \"{}\"", card.column));
                }
                if self.cards.len() >= MAX_CARDS {
                    return Err(format!("too many cards (at most {MAX_CARDS})"));
                }
                let mut card = card.clone();
                card.title = truncate(card.title.trim(), MAX_TITLE);
                card.tags = clean_tags(&card.tags);
                // After the column's last card.
                let at = self
                    .cards
                    .iter()
                    .rposition(|c| c.column == card.column)
                    .map(|i| i + 1)
                    .unwrap_or_else(|| {
                        let before = self.columns.iter().position(|c| c.id == card.column);
                        self.cards
                            .iter()
                            .position(|c| {
                                self.columns.iter().position(|col| col.id == c.column) > before
                            })
                            .unwrap_or(self.cards.len())
                    });
                self.cards.insert(at, card);
            }
            Change::UpdateCard { card, patch } => {
                let c = self
                    .cards
                    .iter_mut()
                    .find(|c| &c.id == card)
                    .ok_or_else(|| unknown(card))?;
                if let Some(title) = &patch.title {
                    let title = title.trim();
                    if title.is_empty() {
                        return Err("a card needs a title".into());
                    }
                    c.title = truncate(title, MAX_TITLE);
                }
                let clean = |s: &Option<String>, max| {
                    s.as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(|s| truncate(s, max))
                };
                if let Some(description) = &patch.description {
                    c.description = clean(description, MAX_TEXT);
                }
                if let Some(tags) = &patch.tags {
                    c.tags = clean_tags(tags);
                }
                if let Some(assignee) = &patch.assignee {
                    c.assignee = clean(assignee, MAX_LABEL);
                }
            }
            Change::RemoveCard { card } => {
                let i = self
                    .cards
                    .iter()
                    .position(|c| &c.id == card)
                    .ok_or_else(|| unknown(card))?;
                self.cards.remove(i);
            }
            Change::Order { column, cards } => {
                if self.column(column).is_none() {
                    return Err(format!("unknown column \"{column}\""));
                }
                if let Some(missing) = cards.iter().find(|id| self.card(id).is_none()) {
                    return Err(unknown(missing));
                }
                let mut moved: Vec<Card> = Vec::new();
                for id in cards {
                    if let Some(i) = self.cards.iter().position(|c| &c.id == id) {
                        let mut card = self.cards.remove(i);
                        card.column = column.clone();
                        moved.push(card);
                    }
                }
                // Listed first, then the column's others, at its place.
                let at = self
                    .cards
                    .iter()
                    .position(|c| &c.column == column)
                    .unwrap_or(self.cards.len());
                for (offset, card) in moved.into_iter().enumerate() {
                    self.cards.insert(at + offset, card);
                }
                self.group();
            }
        }
        Ok(())
    }

    fn change_value(change: &Change) -> Value {
        match change {
            Change::AddCard { card } => json!({"op": "add_card", "card": card.to_value()}),
            Change::UpdateCard { card, patch } => {
                let mut map = Map::new();
                map.insert("op".into(), json!("update_card"));
                map.insert("card".into(), json!(card));
                if let Some(title) = &patch.title {
                    map.insert("title".into(), json!(title));
                }
                if let Some(description) = &patch.description {
                    map.insert("description".into(), json!(description));
                }
                if let Some(tags) = &patch.tags {
                    map.insert("tags".into(), json!(tags));
                }
                if let Some(assignee) = &patch.assignee {
                    map.insert("assignee".into(), json!(assignee));
                }
                Value::Object(map)
            }
            Change::RemoveCard { card } => json!({"op": "remove_card", "card": card}),
            Change::Order { column, cards } => {
                json!({"op": "order", "column": column, "cards": cards})
            }
        }
    }

    fn describe(change: &Change, before: &Self, after: &Self) -> String {
        let name = |id: &str| {
            after.card(id).or_else(|| before.card(id)).map_or_else(
                || id.to_string(),
                |c| format!("“{}”", truncate(&c.title, 60)),
            )
        };
        match change {
            Change::AddCard { card } => {
                format!(
                    "added {} to {}",
                    name(&card.id),
                    after.label_of(&card.column)
                )
            }
            Change::RemoveCard { card } => format!("removed {}", name(card)),
            Change::UpdateCard { card, patch } => {
                let mut parts = Vec::new();
                if let Some(title) = &patch.title {
                    let old = before.card(card).map_or(card.as_str(), |c| &c.title);
                    parts.push(format!("renamed “{old}” to “{title}”"));
                }
                let n = name(card);
                match &patch.description {
                    Some(Some(_)) => parts.push(format!("updated the description of {n}")),
                    Some(None) => parts.push(format!("cleared the description of {n}")),
                    None => {}
                }
                match &patch.tags {
                    Some(tags) if tags.is_empty() => parts.push(format!("cleared the tags of {n}")),
                    Some(tags) => parts.push(format!("tagged {n} {}", tags.join(", "))),
                    None => {}
                }
                match &patch.assignee {
                    Some(Some(who)) => parts.push(format!("assigned {n} to {who}")),
                    Some(None) => parts.push(format!("unassigned {n}")),
                    None => {}
                }
                parts.join(", ")
            }
            Change::Order { column, cards } => {
                let target = after.label_of(column);
                let moved: Vec<String> = cards
                    .iter()
                    .filter_map(|id| {
                        let from = &before.card(id)?.column;
                        (from != column)
                            .then(|| format!("{} from {}", name(id), before.label_of(from)))
                    })
                    .collect();
                if moved.is_empty() {
                    format!("reordered {target}")
                } else {
                    format!("moved {} to {target}", list_names(&moved, 5))
                }
            }
        }
    }

    fn to_value(&self) -> Value {
        json!({
            "columns": self.columns.iter().map(|c| {
                let mut map = Map::new();
                map.insert("id".into(), json!(c.id));
                map.insert("label".into(), json!(c.label));
                if let Some(limit) = c.limit {
                    map.insert("limit".into(), json!(limit));
                }
                if c.starts {
                    map.insert("starts".into(), json!(true));
                }
                Value::Object(map)
            }).collect::<Vec<_>>(),
            "cards": self.cards.iter().map(Card::to_value).collect::<Vec<_>>(),
        })
    }
}

/// "5 cards in 3 columns", in the interface language.
pub fn card_count(board: &Board, text: &dyn Fn(&'static str) -> String) -> String {
    format!(
        "{} {} {}",
        counted(board.cards.len(), CARDS, text),
        text(IN),
        counted(board.columns.len(), COLUMNS, text)
    )
}

const CARDS: Words = Words {
    one: "genui.kanban.counts.cards.one",
    other: "genui.kanban.counts.cards.other",
};

const COLUMNS: Words = Words {
    one: "genui.kanban.counts.columns.one",
    other: "genui.kanban.counts.columns.other",
};

/// What joins the cards to the columns.
const IN: &str = "genui.kanban.counts.in";

/// `{op: "dispatch", card, column, agent?}` and its sentence: the change
/// an event adds for each card dropped into a `starts` column (the agent
/// dispatches a subagent with its own tool; the app can't start one).
pub fn dispatch(board: &Board, card: &str) -> Option<(Value, String)> {
    let c = board.card(card)?;
    let mut map = Map::new();
    map.insert("op".into(), json!("dispatch"));
    map.insert("card".into(), json!(c.id));
    map.insert("column".into(), json!(c.column));
    if c.agent.is_some() {
        map.insert("agent".into(), c.to_value()["agent"].clone());
    }
    let who = c
        .agent
        .as_ref()
        .and_then(|a| a.name.as_deref())
        .map_or_else(
            || "a subagent".to_string(),
            |name| format!("the {name} subagent"),
        );
    let line = format!(
        "asked the agent to dispatch {who} for “{}” ({})",
        truncate(&c.title, 60),
        board.label_of(&c.column)
    );
    Some((Value::Object(map), line))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::genui::edits::Edits;

    /// The text each key is drawn with in English: the header's words when the
    /// interface language is the default one.
    fn english() -> impl Fn(&'static str) -> String {
        let catalog = crate::locale::Catalog::builtin();
        move |key| catalog.text("en", key).to_string()
    }

    fn sample() -> Board {
        Board::parse(&json!({
            "columns": [{"id": "todo", "label": "To do"}, {"id": "doing", "label": "Doing", "limit": 2}, "Done"],
            "cards": [
                {"id": "c1", "title": "Login", "column": "doing", "tags": ["auth", " auth ", ""]},
                {"id": "c2", "title": "Signup", "column": "todo", "assignee": "Ada"},
                {"title": "Docs"},
                {"id": "c4", "title": "Deploy", "column": "done"}
            ]
        }))
        .unwrap()
    }

    fn round_trip(old: &Board, new: &Board) {
        let mut replay = old.clone();
        for change in Board::diff(old, new) {
            replay
                .apply(&change)
                .unwrap_or_else(|e| panic!("{change:?}: {e}"));
        }
        assert_eq!(&replay, new);
    }

    #[test]
    fn parses_and_groups_cards_by_column() {
        let b = sample();
        assert_eq!(b.columns[2].id, "done");
        assert_eq!(b.columns[1].limit, Some(2));
        assert_eq!(b.ids("todo"), vec!["c2", "docs"]);
        let order: Vec<&str> = b.cards.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(order, vec!["c2", "docs", "c1", "c4"]);
        assert_eq!(b.card("c1").unwrap().tags, vec!["auth"]);
        assert_eq!(Board::parse(&b.to_value()).unwrap(), b);
        assert_eq!(card_count(&b, &english()), "4 cards in 3 columns");
    }

    #[test]
    fn readable_errors() {
        let errors = Board::parse(&json!({
            "columns": [{"id": "a"}, {"id": "a"}],
            "cards": [{"id": "x", "column": "zz"}, {"column": "a"}, {"id": "x"}, {"id": "x"}]
        }))
        .unwrap_err();
        assert_eq!(
            errors,
            vec![
                "duplicate column id \"a\"",
                "card \"x\" is in column \"zz\", which is not in columns",
                "card #2 has no title",
                "duplicate card id \"x\"",
            ]
        );
    }

    #[test]
    fn drops_reorder_and_move_between_columns() {
        let base = sample();
        let mut edits = Edits::new(base.clone());
        // Drag "Login" to the top of Done, then "Docs" above "Signup".
        let order = edits.working().dropped("c1", "done", 0);
        edits
            .edit(&Change::Order {
                column: "done".into(),
                cards: order,
            })
            .unwrap();
        let order = edits.working().dropped("docs", "todo", 0);
        edits
            .edit(&Change::Order {
                column: "todo".into(),
                cards: order,
            })
            .unwrap();
        let card = Card {
            id: base.fresh_id("Write tests"),
            title: "Write tests".into(),
            column: "doing".into(),
            description: None,
            tags: vec![],
            assignee: None,
            code_ref: None,
            agent: None,
            agent_id: None,
        };
        edits.edit(&Change::AddCard { card }).unwrap();
        edits
            .edit(&Change::UpdateCard {
                card: "c2".into(),
                patch: CardPatch {
                    title: Some("Sign up".into()),
                    assignee: Some(None),
                    tags: Some(vec!["ux".into()]),
                    ..CardPatch::default()
                },
            })
            .unwrap();
        edits
            .edit(&Change::RemoveCard { card: "c4".into() })
            .unwrap();
        let w = edits.working();
        assert_eq!(w.ids("todo"), vec!["docs", "c2"]);
        assert_eq!(w.ids("doing"), vec!["write-tests"]);
        assert_eq!(w.ids("done"), vec!["c1"]);
        let (_, lines) = edits.summarize();
        assert_eq!(
            lines,
            vec![
                "added “Write tests” to Doing",
                "reordered To do",
                "moved “Login” from Doing to Done",
                "renamed “Signup” to “Sign up”, tagged “Sign up” ux, unassigned “Sign up”",
                "removed “Deploy”",
            ]
        );
        round_trip(&base, edits.working());
    }

    #[test]
    fn drop_index_uses_card_middles() {
        let slots = [(0., 80.), (88., 80.), (176., 40.)];
        assert_eq!(drop_index(-5., &slots), 0);
        assert_eq!(drop_index(39., &slots), 0);
        assert_eq!(drop_index(41., &slots), 1);
        assert_eq!(drop_index(190., &slots), 2);
        assert_eq!(drop_index(500., &slots), 3);
        assert_eq!(drop_index(0., &[]), 0);
    }

    #[test]
    fn cards_keep_their_code_ref() {
        let board = Board::parse(&json!({
            "columns": ["To do"],
            "cards": [{"id": "c1", "title": "Fix", "ref": {"path": "src/lib.rs", "line": 4, "endLine": 9}}]
        }))
        .unwrap();
        let code_ref = board.cards[0].code_ref.as_ref().unwrap();
        assert_eq!((code_ref.line, code_ref.end_line), (Some(4), Some(9)));
        assert_eq!(Board::parse(&board.to_value()).unwrap(), board);
        assert!(
            Board::parse(&json!({"columns": ["A"], "cards": [{"title": "x", "ref": "../../y"}]}))
                .is_err()
        );
    }

    #[test]
    fn a_drop_into_a_starts_column_asks_for_a_subagent() {
        let base = Board::parse(&json!({
            "columns": [
                {"id": "todo", "label": "To do"},
                {"id": "doing", "label": "In progress", "starts": true},
                {"id": "review", "label": "Review", "starts": true}
            ],
            "cards": [
                {"id": "a", "title": "Login", "agent": {"name": "worker", "task": "Build the login form"}},
                {"id": "b", "title": "Signup", "agent": "worker"},
                {"id": "c", "title": "Docs", "column": "doing", "agentId": "sa-1"},
                {"id": "d", "title": "Tests", "agent": {}}
            ]
        }))
        .unwrap();
        assert!(base.columns[1].starts && !base.columns[0].starts);
        assert_eq!(
            base.card("b")
                .unwrap()
                .agent
                .as_ref()
                .unwrap()
                .name
                .as_deref(),
            Some("worker")
        );
        assert_eq!(base.card("c").unwrap().agent_id.as_deref(), Some("sa-1"));
        assert_eq!(
            base.card("d").unwrap().agent,
            None,
            "an empty agent names nothing"
        );
        assert_eq!(Board::parse(&base.to_value()).unwrap(), base, "round trip");

        let mut working = base.clone();
        for (card, column) in [("a", "doing"), ("c", "review"), ("d", "doing")] {
            let cards = working.dropped(card, column, 0);
            working
                .apply(&Change::Order {
                    column: column.into(),
                    cards,
                })
                .unwrap();
        }
        // "c" already has a subagent; a move between starts columns isn't a start.
        assert_eq!(Board::dispatches(&base, &working), vec!["d", "a"]);
        let (value, line) = dispatch(&working, "a").unwrap();
        assert_eq!(
            value,
            json!({"op": "dispatch", "card": "a", "column": "doing", "agent": {"name": "worker", "task": "Build the login form"}})
        );
        assert_eq!(
            line,
            "asked the agent to dispatch the worker subagent for “Login” (In progress)"
        );
        assert_eq!(
            dispatch(&working, "d").unwrap().1,
            "asked the agent to dispatch a subagent for “Tests” (In progress)"
        );
        assert!(Board::dispatches(&working, &working).is_empty());
    }

    fn placed(todo: &str, doing: &str, done: &str) -> Board {
        let cards: Vec<Value> = [("todo", todo), ("doing", doing), ("done", done)]
            .into_iter()
            .flat_map(|(column, ids)| {
                ids.split_whitespace()
                    .map(move |id| json!({"id": id, "title": id, "column": column}))
            })
            .collect();
        Board::parse(&json!({"columns": ["todo", "doing", "done"], "cards": cards})).unwrap()
    }

    /// The user turned `base` into `edited`; the agent then showed `now`.
    /// What the board shows and has pending, the same with the app open as
    /// kept, followed and put back.
    fn replayed(base: &Board, edited: &Board, now: &Board) -> (Board, usize) {
        let mut open = Edits::new(base.clone());
        for change in Board::diff(base, edited) {
            open.edit(&change).unwrap();
        }
        assert_eq!(open.working(), edited);
        let mut kept = open.keep(1);
        open.rebase(now.clone());
        kept.follow(2, now);
        let mut back = Edits::new(now.clone());
        back.restore(&kept, false);
        assert_eq!(back.working(), open.working(), "kept, against open");
        assert_eq!(kept.is_over(), open.pending() == 0);
        (open.working().clone(), open.changes().len())
    }

    #[test]
    fn a_replayed_move_touches_only_the_cards_the_user_moved() {
        let base = placed("a b c", "x y", "z");
        let two = placed("c", "x y a b", "z");
        for (edited, now, shown, pending) in [
            // The agent moved one of the two: it stays where it is now.
            (&two, ("b c", "x y", "z a"), ("c", "x y b", "z a"), 1),
            (&two, ("b c", "x y a", "z"), ("c", "x y a b", "z"), 1),
            // The only one.
            (
                &placed("b c", "x y a", "z"),
                ("b c", "x y", "z a"),
                ("b c", "x y", "z a"),
                0,
            ),
            // Cards the user didn't move: moved on, put in another order,
            // gone or new, they are where the agent has them.
            (&two, ("a b c", "y", "z x"), ("c", "y a b", "z x"), 1),
            (&two, ("a b c", "y x", "z"), ("c", "y a b x", "z"), 1),
            (&two, ("a b", "x n", "z"), ("", "x a b n", "z"), 1),
            // One of the two is gone.
            (&two, ("b c", "x y", "z"), ("c", "x y b", "z"), 1),
            // Only the order changed: it is made with the cards there are.
            (
                &placed("c b a", "x y", "z"),
                ("a c n", "x y", "z b"),
                ("c a n", "x y", "z b"),
                1,
            ),
        ] {
            let board = |(todo, doing, done)| placed(todo, doing, done);
            let (now, shown) = (board(now), board(shown));
            assert_eq!(replayed(&base, edited, &now), (shown, pending), "{now:?}");
        }
    }

    /// Finished, the card doesn't start again when the agent takes it back.
    #[test]
    fn a_move_the_agent_overruled_is_over() {
        let mut kept = Edits::new(placed("a b", "", "")).keep(1);
        kept.working = placed("", "a b", "");
        kept.follow(2, &placed("b", "", "a"));
        kept.follow(3, &placed("a b", "", ""));
        let mut edits = Edits::new(placed("a b", "", ""));
        edits.restore(&kept, false);
        assert_eq!(edits.working(), &placed("a", "b", ""));
    }

    /// Edits made before the kept ones came back go over them: they undo
    /// none, and of two moves of one card the last one stays.
    #[test]
    fn newer_edits_go_over_the_kept_ones() {
        let base = placed("a b c", "", "");
        let mut kept = Edits::new(base.clone()).keep(1);
        kept.working = placed("b c", "a", "");
        for (newer, shown, pending) in [
            // Only the order changed: the card the kept edits took is gone.
            (("c b a", "", ""), ("c b", "a", ""), 2),
            (("c b", "", "a"), ("c b", "", "a"), 2),
            (("a c", "b", ""), ("c", "b a", ""), 2),
        ] {
            let board = |(todo, doing, done)| placed(todo, doing, done);
            let mut edits = Edits::new(base.clone());
            for change in Board::diff(&base, &board(newer)) {
                edits.edit(&change).unwrap();
            }
            edits.restore(&kept, true);
            assert_eq!(edits.working(), &board(shown), "{newer:?}");
            assert_eq!(edits.pending(), pending, "{newer:?}");
        }
    }

    /// What the agent did of a card's edit is over, one field at a time; it
    /// is still sent as one change.
    #[test]
    fn each_field_the_agent_took_is_over() {
        let card = |words: [&str; 4]| {
            let [title, description, tag, assignee] = words;
            let card = json!({"id": "a", "title": title, "description": description,
                "tags": [tag], "assignee": assignee});
            Board::parse(&json!({"columns": ["todo"], "cards": [card]})).unwrap()
        };
        let (old, new) = (["old"; 4], ["new"; 4]);
        assert_eq!(Board::diff(&card(old), &card(new)).len(), 1);
        for field in 0..4 {
            // It took one, and then went on with it.
            let (mut taken, mut later, mut shown) = (old, old, new);
            taken[field] = "new";
            (later[field], shown[field]) = ("later", "later");
            let mut open = Edits::new(card(old));
            for change in Board::diff(&card(old), &card(new)) {
                open.edit(&change).unwrap();
            }
            let mut kept = open.keep(1);
            for (version, now) in [(2, taken), (3, later)] {
                open.rebase(card(now));
                kept.follow(version, &card(now));
            }
            let mut back = Edits::new(card(later));
            back.restore(&kept, false);
            assert_eq!(open.working(), &card(shown), "open, field {field}");
            assert_eq!(back.working(), &card(shown), "kept, field {field}");
            assert_eq!(back.changes().len(), 1);
        }
    }

    /// A card added in the place of a removed one comes back on a full board,
    /// and the agent is told of both.
    #[test]
    fn a_card_added_in_the_room_of_a_removed_one_comes_back() {
        let ids =
            |range: std::ops::Range<usize>| -> String { range.map(|i| format!("c{i} ")).collect() };
        for (cards, agents) in [
            (MAX_CARDS - 1, 0),
            (MAX_CARDS, 0),
            // Full only since the agent added one.
            (MAX_CARDS - 1, 1),
        ] {
            let base = placed(&ids(0..cards), "", "");
            let mut open = Edits::new(base.clone());
            let mut card = base.cards[0].clone();
            open.edit(&Change::RemoveCard { card: "c0".into() })
                .unwrap();
            card.id = "new".into();
            open.edit(&Change::AddCard { card }).unwrap();
            let (_, lines) = open.summarize();
            // The agent moved a card meanwhile: it stays there.
            let left = ids(1..cards - 1);
            let (moved, added) = (format!("c{}", cards - 1), ["", "n"][agents]);
            let now = placed(&format!("c0 {left}"), &moved, added);
            let mut kept = open.keep(1);
            open.rebase(now.clone());
            kept.follow(2, &now);
            let mut back = Edits::new(now);
            back.restore(&kept, false);
            for edits in [&open, &back] {
                let shown = edits.working();
                assert_eq!(
                    shown.ids("todo"),
                    placed(&format!("{left} new"), "", "").ids("todo")
                );
                assert_eq!(shown.ids("doing"), [moved.as_str()]);
                assert_eq!(edits.pending(), 2, "{cards} {agents}");
            }
            // Once the agent has both, none is left.
            kept.follow(3, open.working());
            assert!(kept.is_over(), "{cards} {agents}");
            for line in ["added “c0” to todo", "removed “c0”"] {
                assert!(lines.iter().any(|l| l == line), "{cards}: {lines:?}");
            }
        }
    }

    /// The bar counts what the user did, not the columns it touched.
    #[test]
    fn pending_counts_each_card() {
        let card = |id: &str, column: &str| json!({"id": id, "title": id, "column": column});
        let cards = ["a", "b", "c", "d", "e"].map(|id| card(id, "todo"));
        let columns = ["todo", "doing", "done"];
        let board = Board::parse(&json!({"columns": columns, "cards": cards})).unwrap();
        let column = |b: &Board, i: usize| b.columns[i].id.clone();
        let (todo, doing, done) = (column(&board, 0), column(&board, 1), column(&board, 2));
        let mut edits = Edits::new(board);
        let mut order = |column: &str, cards: &[&str]| {
            let change = Change::Order {
                column: column.to_string(),
                cards: cards.iter().map(ToString::to_string).collect(),
            };
            edits.edit(&change).unwrap();
            edits.pending()
        };
        assert_eq!(order(&doing, &["a"]), 1);
        assert_eq!(order(&doing, &["b", "a"]), 2);
        assert_eq!(order(&done, &["c"]), 3);
        // The same card again, and home: one change, then none.
        assert_eq!(order(&done, &["c", "a"]), 3);
        assert_eq!(order(&todo, &["a", "d", "e"]), 2);
        // Another order in a column is one change.
        assert_eq!(order(&todo, &["d", "a", "e"]), 3);

        // Edited and moved is one card; added and removed ones count.
        let patch = CardPatch {
            title: Some("B".into()),
            ..CardPatch::default()
        };
        let update = Change::UpdateCard {
            card: "b".into(),
            patch,
        };
        edits.edit(&update).unwrap();
        assert_eq!(edits.pending(), 3);
        edits
            .edit(&Change::RemoveCard { card: "c".into() })
            .unwrap();
        assert_eq!(edits.pending(), 3);
        // A field only the agent sets is no change of the user's.
        let (mut old, mut new) = (edits.base().clone(), edits.working().clone());
        old.cards[0].agent_id = Some("sub-1".into());
        new.cards.retain(|c| c.id != "e");
        old.cards.retain(|c| c.id != "e");
        let counted = Board::count(&old, &new);
        new.cards
            .iter_mut()
            .for_each(|c| c.agent_id = Some("sub-2".into()));
        assert_eq!(Board::count(&old, &new), counted);
        // What goes to the agent is the same list as ever.
        assert_eq!(edits.changes().len(), 4);
    }
}
