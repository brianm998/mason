// SPDX-License-Identifier: GPL-3.0-or-later

//! Resolving ahead (#3052). A waiting task predicted to conflict with the base gets the base
//! merged into its pinned head while it waits, by the same light-tier resolver session as
//! `conflictagent` (known resolvers first, then the session, gated and audited as at assembly).
//! The merge commit is kept under a ref and merged in place of the head when the task's batch is
//! assembled, so assembly needs no session. A refusal sends the task back to development with the
//! conflict before any batch. Runs on its own thread, one pass per project at a time, so neither
//! the prediction nor batch forming waits for a session.

use crate::daemon::Daemon;
use mason_core::ProjectId;
use mason_landing::ahead::{self, Ahead};
use mason_landing::config::LandingConfig;
use std::sync::Arc;

/// Start a pass over `todo` (task, pinned head) unless one runs for the project. `tip` is the
/// base tip the prediction used. Does nothing without `agent_resolver`.
pub fn start(d: &Arc<Daemon>, pid: ProjectId, cfg: &LandingConfig, tip: &str, todo: Vec<(u64, String)>) {
    if !cfg.agent_resolver || todo.is_empty() {
        return;
    }
    let first = crate::landing::with_predict(d, pid, |st| !std::mem::replace(&mut st.ahead_running, true));
    if !first {
        return;
    }
    let (worker, cfg, tip) = (d.clone(), cfg.clone(), tip.to_string());
    let spawned = std::thread::Builder::new()
        .name("resolve-ahead".into())
        .spawn(move || {
            let done = || crate::landing::with_predict(&worker, pid, |st| st.ahead_running = false);
            crate::bg::guarded(&worker, "resolving ahead", done, || {
                pass(&worker, pid, &cfg, &tip, &todo);
                done();
            });
        });
    if spawned.is_err() {
        crate::landing::with_predict(d, pid, |st| st.ahead_running = false);
    }
}

fn pass(d: &Arc<Daemon>, pid: ProjectId, cfg: &LandingConfig, tip: &str, todo: &[(u64, String)]) {
    let Some(p) = d.project(pid) else { return };
    let Some(agent) = crate::conflictagent::for_project(d, pid, cfg.agent_resolver) else {
        return;
    };
    // Resolutions of heads that no longer wait are dropped.
    for r in ahead::stale_refs(&p.path, todo) {
        let _ = mason_landing::git::run(&p.path, &["update-ref", "-d", &r]);
    }
    for (task, head) in todo {
        if ahead::exists(&p.path, *task, head) {
            continue;
        }
        let dir = d
            .cfg
            .data_dir
            .join("ahead")
            .join(format!("{}-t{task}", p.id));
        match ahead::resolve(&p.path, &dir, *task, head, tip, &cfg.json_union, &cfg.resolve, &agent) {
            Ok(Ahead::Resolved(c)) => {
                tracing::info!(task, commit = %c, "conflict with the base resolved ahead");
                d.landing.wake();
            }
            Ok(Ahead::Current) => {}
            Ok(Ahead::Refused(files)) => {
                if crate::landing::send_back_unresolved(d, pid, *task, head, &files) {
                    tracing::info!(task, "conflict with the base could not be resolved ahead");
                }
            }
            Err(e) => tracing::warn!(task, "resolving ahead: {e}"),
        }
    }
}
