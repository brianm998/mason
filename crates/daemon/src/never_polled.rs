// SPDX-License-Identifier: GPL-3.0-or-later

//! A test step whose only GitHub run was never polled (#2971). A poll runs in the step host, so a
//! run never polled after `stuck_min_ms` has none behind it: `running_of` already drops it, and
//! the restart guard allows the restart. Waiting for a health session to notice cost hours, so the
//! sweep does it: cancel the run, mark it finished and start the step again, once per attempt. A
//! second such run in the same attempt is left to `stuck:host`, as before.

use crate::daemon::Daemon;
use mason_core::{State, TaskId};
use mason_engine::World;
use std::sync::Arc;

/// The reason an automatic retry is recorded with (and the note of the next round).
pub const REASON: &str = "never polled: the remote test run on GitHub was never polled, so the \
     test step was restarted to dispatch it again";

/// Restart each testing task whose only open runs are GitHub runs never polled and older than
/// `stuck_min_ms`, if `now` finds it free to restart and it was not restarted so before in the
/// retry window. Returns the tasks restarted.
pub fn pass(d: &Arc<Daemon>, w: &World, now: u64) -> Vec<u64> {
    let hosts = d.cfg.hosts_dir();
    let stale = d.cfg.health.limits.stuck_min_ms;
    let since = now.saturating_sub(d.cfg.auto_retry_window.as_millis() as u64);
    let mut done = vec![];
    for t in w.tasks.values().filter(|t| t.state == State::Testing) {
        let runs = crate::remote_runs::never_polled_of(&hosts, t.id.0, now, stale);
        if runs.is_empty() {
            continue;
        }
        // Once per attempt: a second time is for `stuck:host`.
        let before = d
            .store
            .auto_retry_reasons_since(t.id.0, since)
            .unwrap_or_default();
        if before.iter().any(|r| r == REASON) {
            continue;
        }
        // The guard's own facts: act only where nothing is live and nothing is waited for.
        let facts = crate::restartguard::facts_at(d, w, t, now);
        if facts.live.is_some() || facts.waiting.is_some() {
            continue;
        }
        let latest = crate::http::latest_run(w, TaskId(t.id.0));
        for (id, record) in &runs {
            if let Some(r) = record {
                crate::remote::cancel_record(d, r, "never polled");
            }
            crate::remote_runs::finished(&hosts, id, Some("cancelled"));
        }
        let ask = crate::http::RetryAsk {
            to: Some("test".into()),
            seen: Some(latest),
            restart: true,
            message: Some(REASON.into()),
            ..Default::default()
        };
        match crate::http::retry_task(d, t.id.0, ask) {
            Ok((to, step)) => {
                let _ = d.store.record_auto_retry(t.id.0, now, REASON);
                tracing::info!(task = t.id.0, ?to, %step, "restarted a test step whose GitHub run was never polled");
                done.push(t.id.0);
            }
            Err((_, e)) => {
                tracing::warn!(task = t.id.0, error = %e.0["error"], "never-polled restart refused");
            }
        }
    }
    done
}
