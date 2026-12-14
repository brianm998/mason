// SPDX-License-Identifier: GPL-3.0-or-later

//! Conflict prediction for the landing queue (#2822). While tasks wait, a background thread
//! trial-merges each pair of waiting heads, and each head against the base tip, with
//! `mason_landing::predict`; the answers are cached in memory and in the store. Batch forming
//! reads only the cache ([`Predict::apart_of`]): a pair with no answer yet is "no prediction",
//! and forming never waits for one.

use crate::daemon::{now_ms, Daemon};
use mason_core::ProjectId;
use mason_landing::config::LandingConfig;
use mason_landing::git;
use mason_landing::predict::{self, Cache, AGAINST_BASE};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// What is known of one project's waiting tasks.
#[derive(Default)]
pub struct Predict {
    cache: Cache,
    /// The base tip the cache holds answers for.
    tip: String,
    /// A background pass is running.
    running: bool,
    /// Predicted conflicts between waiting tasks: `(a, b, files)`.
    pairs: Vec<(u64, u64, Vec<String>)>,
    /// Predicted conflicts of a task with the base tip.
    base: BTreeMap<u64, Vec<String>>,
}

impl Predict {
    /// The waiting tasks `task` is predicted to conflict with.
    pub fn apart_of(&self, task: u64) -> BTreeSet<u64> {
        self.pairs
            .iter()
            .filter_map(|(a, b, _)| match (*a == task, *b == task) {
                (true, _) => Some(*b),
                (_, true) => Some(*a),
                _ => None,
            })
            .collect()
    }

    /// The files `task` is predicted to conflict with the base tip over.
    pub fn base_conflict(&self, task: u64) -> Option<&Vec<String>> {
        self.base.get(&task)
    }

    /// The predicted pairs, for the views.
    pub fn pairs(&self) -> &[(u64, u64, Vec<String>)] {
        &self.pairs
    }

    /// Rebuild the task-level answers from the cache for `waiting` (task, head).
    fn rebuild(&mut self, waiting: &[(u64, String)]) {
        self.pairs.clear();
        self.base.clear();
        for (i, (ta, ha)) in waiting.iter().enumerate() {
            if let Some(f) = self.cache.get(ha, AGAINST_BASE, &self.tip) {
                if !f.is_empty() {
                    self.base.insert(*ta, f.clone());
                }
            }
            for (tb, hb) in &waiting[i + 1..] {
                if let Some(f) = self.cache.get(ha, hb, &self.tip) {
                    if !f.is_empty() {
                        self.pairs.push((*ta, *tb, f.clone()));
                    }
                }
            }
        }
    }
}

/// Look at the waiting tasks: show what the cache says now, and start a background pass for the
/// pairs it has no answer for. Cheap when nothing is missing; never waits for git beyond reading
/// the base tip.
pub fn refresh(d: &Arc<Daemon>, pid: ProjectId, cfg: &LandingConfig, waiting: &[(u64, String)]) {
    if cfg.predict_jobs == 0 {
        crate::landing::drop_predict(d, pid);
        return;
    }
    let Some(p) = d.project(pid) else { return };
    let (repo, base_ref) = (p.path.clone(), p.base_ref());
    let Ok(tip) = git::rev_parse(&repo, &base_ref) else {
        return;
    };
    let heads: Vec<String> = waiting.iter().map(|(_, h)| h.clone()).collect();
    let stored = d.store.conflict_predictions(&tip).unwrap_or_default();
    let old_tip = crate::landing::with_predict(d, pid, |st| {
        let old = (st.tip != tip).then(|| std::mem::replace(&mut st.tip, tip.clone()));
        if old.is_some() {
            // What an earlier run stored for this tip.
            for (a, b, f) in stored {
                st.cache.put(&a, &b, &tip, f);
            }
        }
        old.filter(|o| !o.is_empty())
    });
    if let Some(old) = old_tip {
        carry(d, pid, &repo, &old, &tip, waiting);
    }
    let start = crate::landing::with_predict(d, pid, |st| {
        let live: BTreeSet<String> = heads.iter().cloned().collect();
        st.cache.retain_live(&tip, &live);
        st.rebuild(waiting);
        if st.running || predict::missing(&st.cache, &heads, &tip).is_empty() {
            return false;
        }
        st.running = true;
        true
    });
    if !start {
        return;
    }
    let (d2, cfg2, waiting2) = (d.clone(), cfg.clone(), waiting.to_vec());
    let spawned = std::thread::Builder::new()
        .name("conflict-predict".into())
        .spawn(move || pass(&d2, pid, &repo, &tip, &cfg2, &waiting2));
    if spawned.is_err() {
        crate::landing::with_predict(d, pid, |st| st.running = false);
    }
}

/// Entries under the old tip that the base change cannot have altered become entries under the
/// new one.
fn carry(
    d: &Arc<Daemon>,
    pid: ProjectId,
    repo: &std::path::Path,
    old: &str,
    new: &str,
    waiting: &[(u64, String)],
) {
    let touched: BTreeSet<String> = git::run(repo, &["diff", "--name-only", old, new])
        .map(|o| o.lines().map(String::from).collect())
        .unwrap_or_else(|_| {
            // Unknown change: nothing carries.
            BTreeSet::from(["*".to_string()])
        });
    let mut own: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (_, h) in waiting {
        let f = if touched.contains("*") {
            touched.clone()
        } else {
            git::run(repo, &["diff", "--name-only", &format!("{old}...{h}")])
                .map(|o| o.lines().map(String::from).collect())
                .unwrap_or_else(|_| BTreeSet::from(["*".to_string()]))
        };
        own.insert(h.clone(), f);
    }
    let files_of =
        |h: &str| -> BTreeSet<String> { own.get(h).cloned().unwrap_or_else(|| touched.clone()) };
    let mut old_cache = crate::landing::with_predict(d, pid, |st| std::mem::take(&mut st.cache));
    old_cache.carry(old, new, &touched, &files_of);
    for ((a, b, _), f) in old_cache.entries() {
        let _ = d.store.put_conflict_prediction(a, b, new, f, now_ms());
    }
    crate::landing::with_predict(d, pid, |st| st.cache = old_cache);
}

/// One background pass: try every pair the cache lacks, `predict_jobs` at a time.
fn pass(
    d: &Arc<Daemon>,
    pid: ProjectId,
    repo: &std::path::Path,
    tip: &str,
    cfg: &LandingConfig,
    waiting: &[(u64, String)],
) {
    let heads: Vec<String> = waiting.iter().map(|(_, h)| h.clone()).collect();
    let todo =
        { crate::landing::with_predict(d, pid, |st| predict::missing(&st.cache, &heads, tip)) };
    let done = predict::run_pairs(
        repo,
        tip,
        &todo,
        &cfg.resolve,
        &cfg.json_union,
        cfg.predict_jobs,
    );
    for (a, b, f) in &done {
        let _ = d.store.put_conflict_prediction(a, b, tip, f, now_ms());
    }
    crate::landing::with_predict(d, pid, |st| {
        st.running = false;
        // The base may have moved while this ran: those answers are stale.
        if st.tip == tip {
            for (a, b, f) in done {
                st.cache.put(&a, &b, tip, f);
            }
            st.rebuild(waiting);
        }
    });
}
