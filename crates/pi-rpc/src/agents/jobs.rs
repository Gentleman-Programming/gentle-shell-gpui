//! The commands and watches a session's agent leaves running in the
//! background, as Desktop RPC lists them.

use serde_json::{Value, json};

use super::now_ms;

/// The most that ended are kept.
const ENDED: usize = 20;

struct Job {
    id: String,
    label: String,
    /// `running`, `exited`, `failed` or `stopped`.
    status: &'static str,
    started: u64,
    ended: Option<u64>,
    /// 0 for one claude calls `completed`; it says no other.
    code: Option<i32>,
}

#[derive(Default)]
pub(super) struct Jobs {
    list: Vec<Job>,
}

impl Jobs {
    /// The ones at work are `tasks` now, as claude lists them; its subagents
    /// are told apart. Whether that changed.
    pub fn at_work(&mut self, tasks: &[Value]) -> bool {
        let id = |task: &Value| task["task_id"].as_str().map(String::from);
        let tasks = tasks.iter().filter(|t| t["task_type"] != "local_agent");
        let tasks: Vec<_> = tasks.filter_map(|t| Some((id(t)?, t))).collect();
        let is_over = |job: &Job| !tasks.iter().any(|(id, _)| *id == job.id);
        let ends = self.list.iter().filter(|job| job.ended.is_none());
        let ending = ends.filter(|job| is_over(job)).count();
        // Before these end, so that how each went is told once at least.
        self.keep(ENDED.saturating_sub(ending));
        let mut changed = ending > 0;
        for job in self.list.iter_mut().filter(|job| job.ended.is_none()) {
            if is_over(job) {
                // How it went, when that was told, came before.
                if job.status == "running" {
                    job.status = "exited";
                }
                job.ended = Some(now());
            }
        }
        for (id, task) in tasks {
            let mut known = self.list.iter();
            if known.any(|job| job.id == id && job.ended.is_none()) {
                continue;
            }
            // One that goes on again keeps its id.
            self.list.retain(|job| job.id != id);
            let label = task["description"].as_str().unwrap_or_default();
            self.list.push(Job {
                id,
                label: label.into(),
                status: "running",
                started: task["start_time"].as_u64().unwrap_or_else(now),
                ended: None,
                code: None,
            });
            changed = true;
        }
        changed
    }

    /// Keep the last `most` that ended.
    fn keep(&mut self, most: usize) {
        let mut ends: Vec<_> = self.list.iter().filter_map(|job| job.ended).collect();
        ends.sort_unstable();
        let mut old = ends.len().saturating_sub(most);
        let Some(&last) = old.checked_sub(1).and_then(|at| ends.get(at)) else {
            return;
        };
        self.list.retain(|job| {
            let goes = old > 0 && job.ended.is_some_and(|ended| ended <= last);
            old -= usize::from(goes);
            !goes
        });
    }

    /// How `id` ended, in claude's words. Claude says it before it lists what
    /// is left, and until then the job is at work. Whether to tell it now, as
    /// it was told as ended already.
    pub fn went(&mut self, id: &str, status: &str) -> bool {
        let mut list = self.list.iter_mut();
        let Some(job) = list.find(|job| job.id == id) else {
            return false;
        };
        (job.status, job.code) = match status {
            "completed" => ("exited", Some(0)),
            "stopped" | "killed" => ("stopped", None),
            _ => ("failed", None),
        };
        job.ended.is_some()
    }

    /// Its agent is gone, and they with it. Whether there were any.
    pub fn clear(&mut self) -> bool {
        !std::mem::take(&mut self.list).is_empty()
    }

    pub fn list(&self) -> Value {
        let job = |job: &Job| {
            let mut told = json!({"id": job.id, "label": job.label, "status": job.status,
                "startedAt": job.started, "endedAt": job.ended});
            // Without it none was recorded; `null` is an exit without a code.
            if let Some(code) = job.code.filter(|_| job.ended.is_some()) {
                told["exitCode"] = json!(code);
            }
            told
        };
        json!({"jobs": self.list.iter().map(job).collect::<Vec<_>>()})
    }
}

fn now() -> u64 {
    u64::try_from(now_ms()).unwrap_or_default()
}
