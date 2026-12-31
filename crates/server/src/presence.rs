use std::collections::HashSet;
use std::time::Instant;

use gentle_core::presence::IDLE;
use serde_json::Value;

use crate::push::Change;

type Key = (String, String);
type Approval = (String, String, String);

#[derive(Default)]
pub struct Presence {
    deadline: Option<Instant>,
    reminded: HashSet<Approval>,
}

pub struct Turn {
    pub paused: bool,
    pub due: Vec<(Key, Change)>,
}

impl Presence {
    pub fn active(&mut self, now: Instant) {
        self.deadline = Some(now + IDLE);
    }

    pub fn away(&mut self) {
        self.deadline = None;
    }

    pub fn paused(&mut self, now: Instant) -> bool {
        if self.deadline.is_some_and(|deadline| now >= deadline) {
            self.deadline = None;
        }
        self.deadline.is_some()
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    pub fn reminders(&mut self, machines: &Value) -> Vec<Key> {
        let pending: Vec<Approval> = machines
            .as_array()
            .into_iter()
            .flatten()
            .filter(|machine| machine["status"] == "connected")
            .flat_map(|machine| {
                let machine_id = machine["id"].as_str().unwrap_or_default().to_string();
                machine["sessions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(move |session| {
                        if session["state"] != "waiting" {
                            return None;
                        }
                        let session_id = session["id"].as_str()?;
                        let question = session["question"]["id"].as_str()?;
                        Some((
                            machine_id.clone(),
                            session_id.to_string(),
                            question.to_string(),
                        ))
                    })
            })
            .collect();
        self.reminded.retain(|approval| pending.contains(approval));
        pending
            .into_iter()
            .filter(|approval| self.reminded.insert(approval.clone()))
            .map(|(machine, session, _)| (machine, session))
            .collect()
    }

    pub fn turn(
        &mut self,
        found: Vec<(Key, Change)>,
        machines: &Value,
        now: Instant,
        was_paused: bool,
    ) -> Turn {
        let paused = self.paused(now);
        let due = if paused {
            Vec::new()
        } else if was_paused {
            self.reminders(machines)
                .into_iter()
                .map(|key| (key, Change::NeedsYou))
                .collect()
        } else {
            found
        };
        Turn { paused, due }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gentle_core::presence::IDLE;
    use serde_json::json;

    use super::*;

    fn waiting(id: &str, question: &str, method: &str) -> Value {
        json!({"id": id, "state": "waiting", "question": {"id": question, "method": method}})
    }

    fn machines(sessions: Value) -> Value {
        json!([{"id": "mac", "name": "mac", "status": "connected", "sessions": sessions}])
    }

    fn key(machine: &str, session: &str) -> (String, String) {
        (machine.to_string(), session.to_string())
    }

    #[test]
    fn desktop_activity_pauses_until_five_minutes_without_interaction() {
        let t0 = Instant::now();
        let mut presence = Presence::default();
        assert!(!presence.paused(t0));
        presence.active(t0);
        assert!(presence.paused(t0 + IDLE - Duration::from_millis(1)));
        assert_eq!(presence.deadline(), Some(t0 + IDLE));
        presence.active(t0 + Duration::from_secs(60));
        assert!(presence.paused(t0 + Duration::from_secs(300)));
        assert!(!presence.paused(t0 + Duration::from_secs(360)));
        assert_eq!(presence.deadline(), None);
    }

    #[test]
    fn lock_or_sleep_resumes_immediately() {
        let t0 = Instant::now();
        let mut presence = Presence::default();
        presence.active(t0);
        presence.away();
        assert!(!presence.paused(t0));
        assert_eq!(presence.deadline(), None);
    }

    #[test]
    fn resume_reminds_each_pending_approval_once_and_skips_answered_or_finished() {
        let pending = machines(json!([
            waiting("s1", "q1", "confirm"),
            waiting("s2", "q2", "select"),
            {"id": "s3", "state": "idle"},
        ]));
        let mut presence = Presence::default();
        assert_eq!(
            presence.reminders(&pending),
            vec![key("mac", "s1"), key("mac", "s2")]
        );
        assert!(presence.reminders(&pending).is_empty());

        let changed = machines(json!([
            {"id": "s1", "state": "idle"},
            waiting("s2", "q2b", "select"),
            {"id": "s3", "state": "working"},
        ]));
        assert_eq!(presence.reminders(&changed), vec![key("mac", "s2")]);

        let later = machines(json!([
            waiting("s1", "q3", "confirm"),
            {"id": "s2", "state": "idle"},
        ]));
        assert_eq!(presence.reminders(&later), vec![key("mac", "s1")]);

        let unreachable = json!([{
            "id": "box", "name": "box", "status": "unreachable",
            "sessions": [waiting("s4", "q4", "confirm")],
        }]);
        assert!(presence.reminders(&unreachable).is_empty());
    }

    #[test]
    fn notify_gate_drops_changes_while_paused_and_only_reminds_on_resume() {
        let t0 = Instant::now();
        let mut presence = Presence::default();
        let mac = key("mac", "s1");
        let found = vec![
            (mac.clone(), Change::Finished),
            (mac.clone(), Change::NeedsYou),
        ];
        let pending = machines(json!([waiting("s1", "q1", "confirm")]));

        presence.active(t0);
        let paused = presence.turn(found.clone(), &pending, t0 + Duration::from_secs(10), false);
        assert!(paused.paused);
        assert!(paused.due.is_empty());

        let resume = presence.turn(found.clone(), &pending, t0 + IDLE, true);
        assert!(!resume.paused);
        assert_eq!(resume.due, vec![(mac.clone(), Change::NeedsYou)]);

        let answered = machines(json!([{"id": "s1", "state": "idle"}]));
        presence.active(t0 + IDLE);
        let quiet = presence.turn(vec![], &answered, t0 + IDLE + IDLE, true);
        assert!(!quiet.paused);
        assert!(quiet.due.is_empty());

        let next = presence.turn(
            found.clone(),
            &pending,
            t0 + IDLE + IDLE + Duration::from_secs(1),
            false,
        );
        assert_eq!(next.due, found);
    }
}
