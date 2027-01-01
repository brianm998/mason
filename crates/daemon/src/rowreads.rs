// SPDX-License-Identifier: GPL-3.0-or-later

//! What a task's row asks of the store and the broker. The daemon answers each question with a
//! read of its own; a view built of many rows ([`crate::views::Ctx`]) answers from rows it read
//! once. Both go through the same `_in` helpers, so there is one rule and not two.

use crate::attention::What;
use crate::daemon::{now_ms, Daemon};
use mason_core::Task;
use mason_engine::World;
use mason_store::{LaunchRow, PauseRow};

pub(crate) trait RowReads {
    /// The class limit, [`crate::sched::Broker::limit`].
    fn limit(&self, class: &str) -> Option<u32>;
    /// [`crate::attention::is_freeze_fix`].
    fn freeze_fix(&self, w: &World, t: &Task) -> bool;
    /// [`crate::attention::paused`].
    fn paused(&self, project: &str, what: What) -> Option<PauseRow>;
    /// The newest launch of a step run.
    fn last_launch(&self, run: u64) -> Option<LaunchRow>;
    /// The task's own overrides, as `(key, value)`.
    fn task_overrides(&self, task: u64) -> Vec<(String, String)>;
    /// The wait of the task's answered card, [`crate::deferred::card_wait`].
    fn answered(&self, task: u64) -> Option<crate::deferred::Wait>;
}

impl RowReads for Daemon {
    fn answered(&self, task: u64) -> Option<crate::deferred::Wait> {
        let w = self.world().ok()?;
        crate::deferred::card_wait(self, w.tasks.get(&mason_core::TaskId(task))?)
    }

    fn limit(&self, class: &str) -> Option<u32> {
        self.broker.limit(class)
    }

    fn freeze_fix(&self, w: &World, t: &Task) -> bool {
        crate::attention::is_freeze_fix(self, w, t, now_ms())
    }

    fn paused(&self, project: &str, what: What) -> Option<PauseRow> {
        crate::attention::paused(self, project, what)
    }

    fn last_launch(&self, run: u64) -> Option<LaunchRow> {
        self.store.launches(run).ok()?.pop()
    }

    fn task_overrides(&self, task: u64) -> Vec<(String, String)> {
        self.store.task_overrides(task).unwrap_or_default()
    }
}
