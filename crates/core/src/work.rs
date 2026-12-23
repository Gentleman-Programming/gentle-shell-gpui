//! What is going on in a pane, or summed over a tab, a workspace or a group.

/// The work under way, by kind.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Work {
    /// The orchestrator's turn runs.
    pub turn: bool,
    /// Active subagents.
    pub helpers: usize,
    /// Running jobs that end on their own.
    pub jobs: usize,
    /// Jobs that stay up (servers, watchers): running, yet nothing pending.
    pub services: usize,
}

impl Work {
    pub fn any(self) -> bool {
        self.turn || self.helpers > 0 || self.jobs > 0
    }
}

impl std::iter::Sum for Work {
    fn sum<I: Iterator<Item = Self>>(works: I) -> Self {
        works.fold(Self::default(), |total, work| Self {
            turn: total.turn || work.turn,
            helpers: total.helpers + work.helpers,
            jobs: total.jobs + work.jobs,
            services: total.services + work.services,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn any_kind_is_work_and_nothing_is_rest() {
        let work = |turn, helpers, jobs| Work {
            turn,
            helpers,
            jobs,
            services: 0,
        };
        let service = Work {
            services: 1,
            ..Default::default()
        };
        assert!(!service.any(), "a service left running is rest");
        assert_eq!([service, service].into_iter().sum::<Work>().services, 2);
        assert!(!Work::default().any());
        for one in [work(true, 0, 0), work(false, 1, 0), work(false, 0, 1)] {
            assert!(one.any(), "{one:?}");
        }
        let parts = [work(false, 1, 2), work(true, 0, 0), work(false, 1, 0)];
        assert_eq!(parts.into_iter().sum::<Work>(), work(true, 2, 2));
        assert_eq!(std::iter::empty().sum::<Work>(), Work::default());
    }
}
