use std::time::{Duration, Instant};

pub const IDLE: Duration = Duration::from_secs(5 * 60);

#[derive(Debug, Default)]
pub struct Reporter {
    last: Option<Instant>,
}

impl Reporter {
    pub fn touched(&mut self, now: Instant, every: Duration) -> bool {
        if self
            .last
            .is_some_and(|last| now.saturating_duration_since(last) < every)
        {
            return false;
        }
        self.last = Some(now);
        true
    }

    pub fn clear(&mut self) {
        self.last = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activity_is_reported_at_most_once_per_interval() {
        let t0 = Instant::now();
        let every = Duration::from_secs(30);
        let mut reporter = Reporter::default();
        assert!(reporter.touched(t0, every));
        assert!(!reporter.touched(t0 + every - Duration::from_millis(1), every));
        assert!(reporter.touched(t0 + every, every));
        reporter.clear();
        assert!(reporter.touched(t0 + every + Duration::from_millis(1), every));
    }
}
