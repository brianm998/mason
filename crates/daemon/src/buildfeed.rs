// SPDX-License-Identifier: GPL-3.0-or-later

//! Counting a build as its output arrives, for display: the units compiled so far, out of the
//! tool's own total (swift) or the usual one from past builds of the suite. No verdict comes of
//! it. A build that compiled nothing (fully cached) has no sub-count.

use crate::daemon::Daemon;
use mason_core::buildcount::BuildCount;
use mason_core::progress::{Figure, Source};
use mason_core::StepRunId;
use std::cell::RefCell;
use std::sync::Arc;

thread_local! {
    /// The suite whose build the next local run on this thread is (set by `run_build_once`).
    static BUILDING: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// While alive, a local run started on this thread counts its output as the build of `suite`.
pub struct Building;

impl Building {
    pub fn of(suite: &str) -> Building {
        BUILDING.with(|b| *b.borrow_mut() = Some(suite.to_string()));
        Building
    }
}

impl Drop for Building {
    fn drop(&mut self) {
        BUILDING.with(|b| *b.borrow_mut() = None);
    }
}

/// The suite whose build this thread is running, if it is.
pub fn building_now() -> Option<String> {
    BUILDING.with(|b| b.borrow().clone())
}

pub struct BuildFeed {
    d: Arc<Daemon>,
    run: StepRunId,
    sub: String,
    count: BuildCount,
    usual: Option<u64>,
}

impl BuildFeed {
    /// The count of the build of `suite` (history key `suite`), shown as sub-count `sub` of `run`.
    /// A count left from an earlier build under the same name is dropped.
    pub fn new(d: &Arc<Daemon>, run: StepRunId, sub: &str, suite: &str) -> BuildFeed {
        d.progress_drop_sub(run, sub);
        BuildFeed {
            d: d.clone(),
            run,
            sub: sub.to_string(),
            count: BuildCount::default(),
            usual: d.build_history_total(run, suite),
        }
    }

    /// The build of `suite` for the step run `run`.
    pub fn of_suite(d: &Arc<Daemon>, run: StepRunId, suite: &str) -> BuildFeed {
        BuildFeed::new(d, run, &mason_core::buildcount::suite_sub(suite), suite)
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        if !self.count.feed(bytes) || self.count.done == 0 {
            return;
        }
        let (unit, done, total, usual) = (
            self.count.unit,
            self.count.done,
            self.count.total,
            self.usual,
        );
        self.d.progress_sub(self.run, &self.sub, None, |s| {
            s.unit = unit.into();
            s.done = Figure::counted(done);
            s.total = match (total, usual) {
                (Some(t), _) => Figure::reported(t),
                // Never "N of M" with N past M.
                (None, Some(u)) => Figure {
                    value: u.max(done),
                    source: Source::History,
                },
                (None, None) => Figure::default(),
            };
        });
    }
}
