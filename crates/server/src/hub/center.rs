//! What the phone's Command center draws, said in the machines' list: the
//! question each session waits on, and each one's state, number, card and
//! names by `gentle_core::command_center`'s rules. The phone only draws it.

use std::collections::HashMap;

use gentle_core::command_center::{
    Folds, ForYou, SessionEntry, SessionState, Site, own_words, session_state, tell_apart,
};
use gentle_core::paths;
use pi_rpc::remote::relay::Activity;
use pi_rpc::{UiMethod, UiRequest};
use serde_json::{Value, json};

use super::{THIS, agents, details};

/// The letters of a question the list carries, its options included: it goes
/// to every client on each change of any session.
const QUESTION_LETTERS: usize = 1200;

/// The options it carries at most, and the longest id: an answer names it, so
/// it is never cut.
const OPTIONS_MOST: usize = 40;
const ID_MOST: usize = 256;

/// How the options of a list that is asked again after each choice begin.
const TOGGLES: [&str; 5] = ["[x] ", "[X] ", "[ ] ", "☑ ", "☐ "];

/// The question a session waits on, as its machine's list says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    id: String,
    method: String,
    title: String,
    message: String,
    options: Vec<String>,
    /// When it arrived there (Unix ms).
    asked: Option<u64>,
    /// It is longer than this says: it can't be answered from here.
    cut: bool,
}

impl Question {
    /// The dialog `request`, which arrived at `asked`; none for what isn't
    /// one.
    pub fn of(request: &UiRequest, asked: u64) -> Option<Self> {
        let (method, title, message, options) = match &request.method {
            UiMethod::Select { title, options } => ("select", title, "", options.as_slice()),
            UiMethod::Confirm { title, message } => ("confirm", title, message.as_str(), &[][..]),
            UiMethod::Input { title, .. } => ("input", title, "", &[][..]),
            UiMethod::Editor { title, .. } => ("editor", title, "", &[][..]),
            _ => return None,
        };
        Self {
            id: request.id.clone(),
            method: method.into(),
            title: title.clone(),
            message: message.into(),
            options: options.to_vec(),
            asked: Some(asked),
            cut: false,
        }
        .fit()
    }

    /// The one an entry of a machine's list carries. That machine may run any
    /// version, so it is checked and cut again; none when it isn't whole.
    fn parse(value: &Value) -> Option<Self> {
        let text = |field: &str| value[field].as_str().unwrap_or_default().to_string();
        let options = value["options"].as_array().into_iter().flatten();
        let method = text("method");
        if !["select", "confirm", "input", "editor"].contains(&method.as_str()) {
            return None;
        }
        Self {
            id: text("id"),
            method,
            title: text("title"),
            message: text("message"),
            options: options
                .map(|option| option.as_str().map(str::to_string))
                .collect::<Option<_>>()?,
            asked: value["asked"].as_u64(),
            cut: value["cut"] == true,
        }
        .fit()
    }

    fn fit(mut self) -> Option<Self> {
        if self.id.is_empty() || self.id.len() > ID_MOST {
            return None;
        }
        let mut left = QUESTION_LETTERS;
        let mut over = self.options.len() > OPTIONS_MOST;
        for text in [&mut self.title, &mut self.message]
            .into_iter()
            .chain(&mut self.options)
        {
            if let Some((end, _)) = text.char_indices().nth(left) {
                text.truncate(end);
                text.push('…');
                over = true;
            }
            left = left.saturating_sub(text.chars().count());
        }
        if over {
            // Part of a list would pass for all of it.
            self.options.clear();
            self.cut = true;
        }
        Some(self)
    }

    /// What a server's list says to its clients.
    pub fn to_json(&self) -> Value {
        let mut value = json!({"id": self.id, "method": self.method, "title": self.title,
            "asked": self.asked});
        if !self.message.is_empty() {
            value["message"] = json!(self.message);
        }
        if !self.options.is_empty() {
            value["options"] = json!(self.options);
        }
        if self.cut {
            value["cut"] = json!(true);
        }
        value
    }

    /// The same for the phone, with whether it can be answered `here`, without
    /// its conversation, and the option that asks for the user's `own` words.
    pub fn for_phone(&self) -> Value {
        let rounds = |option: &String| TOGGLES.iter().any(|toggle| option.starts_with(toggle));
        let here = match self.method.as_str() {
            "select" => !self.options.is_empty() && !self.options.iter().any(rounds),
            "editor" => false,
            _ => true,
        };
        let mut value = self.to_json();
        value["here"] = json!(here && !self.cut);
        if let Some(own) = own_words(&self.options) {
            value["own"] = json!(own);
        }
        value
    }
}

/// What a machine's list says of a session for the Command center.
#[derive(Debug, Clone, PartialEq)]
pub struct Listed {
    question: Option<Question>,
    todo: Option<Value>,
    subagents: Option<Value>,
    failed: Option<String>,
}

impl Listed {
    /// Adds it to the phone's `entry` of a session doing `activity`.
    pub fn add_to(&self, entry: &mut Value, activity: Activity) {
        if let Some(question) = &self.question {
            entry["question"] = question.for_phone();
        }
        let at_work = matches!(activity, Activity::Working | Activity::Waiting);
        if let Some(todo) = self.todo.as_ref().filter(|_| at_work) {
            entry["todo"] = todo.clone();
        }
        // Asleep, its agent isn't there to have any.
        let asleep = entry["hibernated"] == true;
        if let Some(subagents) = self.subagents.as_ref().filter(|_| !asleep) {
            entry["subagents"] = subagents.clone();
        }
        if let Some(why) = self.failed.as_ref().filter(|_| activity == Activity::Idle) {
            entry["failed"] = json!(why);
        }
    }
}

/// What a `sessions` message says for the Command center, by session, checked
/// and cut. A server from before it says nothing.
pub fn listed(message: &Value) -> HashMap<String, Listed> {
    let sessions = message["sessions"].as_array().into_iter().flatten();
    sessions
        .filter_map(|entry| {
            let listed = Listed {
                question: Question::parse(&entry["question"]),
                todo: details::checked_summary(&entry["todo"]),
                subagents: agents::checked_list(&entry["subagents"]),
                failed: details::checked_failure(&entry["failed"]),
            };
            Some((entry["id"].as_str()?.to_string(), listed))
        })
        .collect()
}

/// The word the phone knows `state` by. What a machine out of reach does
/// isn't known.
fn word(state: SessionState) -> &'static str {
    match state {
        SessionState::NeedsYou => "needs_you",
        SessionState::Failed => "failed",
        SessionState::Working | SessionState::SubagentsWork | SessionState::Starting => "working",
        SessionState::DoneUnseen => "done",
        SessionState::Idle => "idle",
        SessionState::Unopened => "unknown",
        SessionState::Asleep => "asleep",
    }
}

/// Adds to `machines` (`/api/events`) what the Command center shows. To each
/// session, `center`: its state, its project's name, told apart from another
/// one called the same, and, when it needs the user, its number. To each
/// machine, `center`: its place among the boxes, its name, the sessions with a
/// card, in order, and the folded ones by state. In one column every session
/// that isn't quiet has its card.
pub fn arrange(machines: &mut [Value]) {
    let (mut entries, mut sites) = (Vec::new(), Vec::new());
    for (at, machine) in machines.iter().enumerate() {
        let id = machine["id"].as_str().unwrap_or_default();
        let site = Site {
            id: id.into(),
            name: machine["name"].as_str().unwrap_or_default().into(),
            at: id.split_once("://").map_or("", |(_, at)| at).into(),
            os: None,
        };
        let known = machine["sessionsKnown"] == true;
        for (ix, session) in machine["sessions"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            let activity = session["state"].as_str().and_then(Activity::parse);
            let is = |state| activity == Some(state);
            let cwd = session["cwd"].as_str().unwrap_or_default();
            let folder = paths::absolute_folder(cwd).unwrap_or_else(|| cwd.into());
            let asked = session["question"]["asked"].as_u64();
            entries.push(SessionEntry {
                key: (at, ix),
                title: String::new(),
                machine: (id != THIS).then(|| site.clone()),
                workspace: Site::folder(cwd.into(), paths::folder_name(&folder).into(), cwd),
                state: if known {
                    session_state(
                        is(Activity::Waiting),
                        is(Activity::Working),
                        is(Activity::Error) || session["failed"].is_string(),
                        false,
                        session["hibernated"] == true,
                        0,
                        false,
                    )
                } else {
                    SessionState::Unopened
                },
                failure: None,
                running_subagents: 0,
                subagents: 0,
                asked_at: asked,
                since: asked,
                about: Vec::new(),
            });
        }
        sites.push(site);
    }
    tell_apart(&mut entries, &mut []);
    tell_apart::<(usize, usize)>(&mut [], &mut sites);

    let mut for_you = ForYou::default();
    for_you.update(&entries);
    let mut folds = Folds::default();
    for site in &sites {
        // Unfolded, to name what each one folds.
        folds.toggle(&(site.id != THIS).then(|| site.id.clone()));
    }
    let boxes = folds.boxes(&entries, "", entries.len(), None, &[]);
    let ids: Vec<Vec<Value>> = machines
        .iter()
        .map(|machine| {
            let sessions = machine["sessions"].as_array().into_iter().flatten();
            sessions.map(|session| session["id"].clone()).collect()
        })
        .collect();
    let id = |entry: &SessionEntry<(usize, usize)>| ids[entry.key.0][entry.key.1].clone();
    for (at, (machine, site)) in machines.iter_mut().zip(&sites).enumerate() {
        // One with no sessions has no box yet: after the ones that do.
        machine["center"] = json!({"place": boxes.len() + at, "name": site.name,
            "cards": [], "folded": []});
    }
    for (place, group) in boxes.iter().enumerate() {
        let (cards, pills) = (group.cards.iter().flatten(), group.pills.iter().flatten());
        let Some(first) = cards.clone().chain(pills.clone()).next() else {
            continue;
        };
        let mut folded: Vec<(SessionState, Vec<Value>)> = Vec::new();
        for pill in pills {
            match folded.last_mut() {
                Some((state, sessions)) if *state == pill.state => sessions.push(id(pill)),
                _ => folded.push((pill.state, vec![id(pill)])),
            }
        }
        let folded = folded
            .into_iter()
            .map(|(state, sessions)| json!({"state": word(state), "sessions": sessions}));
        let center = &mut machines[first.key.0]["center"];
        center["place"] = json!(place);
        center["cards"] = cards.map(|card| id(card)).collect();
        center["folded"] = folded.collect();
    }
    for entry in &entries {
        let (at, ix) = entry.key;
        let mut center = json!({"state": word(entry.state), "project": entry.workspace.name});
        if let Some(number) = for_you.number(&entry.key) {
            center["number"] = json!(number);
        }
        machines[at]["sessions"][ix]["center"] = center;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn machine(id: &str, name: &str, sessions: Value) -> Value {
        json!({"id": id, "name": name, "sessionsKnown": true, "sessions": sessions})
    }

    fn arranged(machines: Value) -> Vec<Value> {
        let mut machines = machines.as_array().unwrap().clone();
        arrange(&mut machines);
        machines
    }

    fn asks(value: Value) -> Question {
        Question::parse(&value).unwrap()
    }

    #[test]
    fn who_needs_you_goes_oldest_first_across_machines_and_unknown_arrivals_last() {
        let waits = |id: &str, asked: Value| json!({"id": id, "state": "waiting", "question": {"asked": asked}});
        let machines = arranged(json!([
            machine(
                "this",
                "mac",
                json!([waits("late", json!(30)), {"id": "busy", "state": "working"}])
            ),
            // From before the question went in the list: only that it waits.
            machine(
                "ssh://me@old",
                "old",
                json!([{"id": "older", "state": "waiting", "since": 1}])
            ),
            machine("ssh://me@box", "box", json!([waits("early", json!(10))])),
        ]));
        let number = |at: usize, ix: usize| &machines[at]["sessions"][ix]["center"]["number"];
        assert_eq!(number(2, 0), 1);
        assert_eq!(number(0, 0), 2);
        assert_eq!(number(1, 0), 3);
        assert_eq!(*number(0, 1), Value::Null);
        assert_eq!(
            machines[1]["sessions"][0]["center"]["state"], "needs_you",
            "an older server still says who waits"
        );
    }

    #[test]
    fn each_machine_has_its_cards_in_order_and_folds_only_the_quiet_ones() {
        let machines = arranged(json!([
            machine(
                "this",
                "mac",
                json!([
                    {"id": "a", "state": "idle", "hibernated": true},
                    {"id": "b", "state": "working"},
                    {"id": "c", "state": "idle"},
                    {"id": "d", "state": "error"},
                    {"id": "e", "state": "working"},
                    {"id": "f", "state": "working"},
                    {"id": "g", "state": "idle"},
                ])
            ),
            machine("ssh://zed", "Zed", json!([{"id": "z", "state": "idle"}])),
            machine("ssh://empty", "empty", json!([])),
            machine("ssh://ant", "ant", json!([{"id": "y", "state": "working"}])),
        ]));
        assert_eq!(
            machines[0]["center"],
            json!({"place": 0, "name": "mac", "cards": ["b", "d", "e", "f"], "folded": [
                {"state": "idle", "sessions": ["c", "g"]},
                {"state": "asleep", "sessions": ["a"]},
            ]})
        );
        let place = |at: usize| machines[at]["center"]["place"].as_u64().unwrap();
        assert!(place(0) < place(3) && place(3) < place(1) && place(1) < place(2));
    }

    #[test]
    fn nothing_is_claimed_of_a_machine_out_of_reach() {
        let mut gone = machine(
            "ssh://me@box",
            "box",
            json!([
                {"id": "a", "state": "waiting", "question": {"asked": 1}},
                {"id": "b", "state": "idle"},
            ]),
        );
        gone["sessionsKnown"] = json!(false);
        let machines = arranged(json!([gone]));
        assert_eq!(machines[0]["center"]["cards"], json!([]));
        assert_eq!(
            machines[0]["center"]["folded"],
            json!([{"state": "unknown", "sessions": ["a", "b"]}])
        );
        assert_eq!(
            machines[0]["sessions"][0]["center"],
            json!({"state": "unknown", "project": ""})
        );
    }

    #[test]
    fn machines_and_projects_that_share_a_name_say_what_tells_them_apart() {
        let at = |cwd: &str| json!([{"id": cwd, "state": "idle", "cwd": cwd}]);
        let machines = arranged(json!([
            machine(
                "this",
                "box",
                json!([
                    {"id": "1", "cwd": "/w/client-a/api"}, {"id": "2", "cwd": "/w/client-b/api"},
                    {"id": "3", "cwd": "/w/client-b/web"},
                ])
            ),
            machine("ssh://me@studio", "box", at("C:\\code\\api")),
        ]));
        let project = |m: usize, s: usize| &machines[m]["sessions"][s]["center"]["project"];
        assert_eq!(project(0, 0), "api (client-a)");
        assert_eq!(project(0, 1), "api (client-b)");
        assert_eq!(project(0, 2), "web");
        assert_eq!(project(1, 0), "api", "another machine's is no namesake");
        assert_eq!(machines[0]["center"]["name"], "box");
        assert_eq!(machines[1]["center"]["name"], "box (me@studio)");
    }

    #[test]
    fn a_question_is_answered_here_only_when_all_of_it_is_and_in_one_go() {
        let here = |value: Value| asks(value).for_phone()["here"] == true;
        let select = |options: Value| json!({"id": "q", "method": "select", "title": "Which?", "options": options});
        assert!(here(select(json!(["A", "B"]))));
        assert!(here(
            json!({"id": "q", "method": "confirm", "title": "Go?"})
        ));
        assert!(here(
            json!({"id": "q", "method": "input", "title": "Name?"})
        ));
        assert!(!here(
            json!({"id": "q", "method": "editor", "title": "Edit"})
        ));
        assert!(!here(select(json!([]))));
        for toggle in ["[x] A", "[ ] A", "☐ A"] {
            assert!(!here(select(json!([toggle, "Done"]))), "{toggle}");
        }
        for row in gentle_core::command_center::OWN_WORDS {
            let own = asks(select(json!(["A", row]))).for_phone();
            assert_eq!((&own["here"], &own["own"]), (&json!(true), &json!(row)));
        }
        assert_eq!(asks(select(json!(["A"]))).for_phone().get("own"), None);
    }

    #[test]
    fn a_question_from_any_machine_is_cut_to_size_and_says_so() {
        let long = "é".repeat(QUESTION_LETTERS);
        let whole = asks(json!({"id": "q", "method": "confirm", "title": "", "message": long}));
        assert!(!whole.cut, "exactly as long as it may be");
        assert_eq!(Question::parse(&whole.to_json()), Some(whole));

        let cut = asks(json!({"id": "q", "method": "select", "title": long, "options": ["A"]}));
        assert!(cut.cut && cut.options.is_empty(), "no part of a list");
        assert_eq!(cut.for_phone()["here"], false);
        let more = asks(json!({"id": "q", "method": "input", "title": format!("{long}é")}));
        assert_eq!(more.title, format!("{long}…"));
        let many = vec!["A"; OPTIONS_MOST + 1];
        assert!(asks(json!({"id": "q", "method": "select", "options": many})).cut);

        for bad in [
            json!(null),
            json!("q"),
            json!({"method": "confirm", "title": "no id"}),
            json!({"id": "x".repeat(ID_MOST + 1), "method": "confirm"}),
            json!({"id": "q", "method": "notify"}),
            json!({"id": "q", "method": "select", "options": ["A", 1]}),
        ] {
            assert_eq!(Question::parse(&bad), None, "{bad}");
        }
    }
}
