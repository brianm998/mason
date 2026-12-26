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
use mason_landing::semantic::{self, Finding};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// What is known of one project's waiting tasks.
#[derive(Default)]
pub struct Predict {
    waiting: Vec<(u64, String)>,
    complete: bool,
    /// The base tip the cache holds answers for.
    tip: String,
    /// A background pass is running.
    running: bool,
    /// Predicted conflicts between waiting tasks: `(a, b, files)`.
    pairs: Vec<(u64, u64, Vec<String>)>,
    /// Predicted conflicts of a task with the base tip.
    base: BTreeMap<u64, Vec<String>>,
    /// Semantic overlaps between waiting tasks (#2926): a struct's fields against a literal, a
    /// function's parameters against a call, a proto field number taken twice.
    sem_pairs: Vec<(u64, u64, Vec<Finding>)>,
    /// What a task's change breaks in the base tip (struct literals), by task.
    sem_base: BTreeMap<u64, Vec<Finding>>,
    /// A resolve-ahead pass is running (#3052).
    pub(crate) ahead_running: bool,
}

impl Predict {
    /// The waiting tasks `task` is predicted to conflict with.
    pub fn apart_of(&self, task: u64) -> BTreeSet<u64> {
        let sem = self.sem_pairs.iter().map(|(a, b, _)| (a, b));
        self.pairs
            .iter()
            .map(|(a, b, _)| (a, b))
            .chain(sem)
            .filter_map(|(a, b)| match (*a == task, *b == task) {
                (true, _) => Some(*b),
                (_, true) => Some(*a),
                _ => None,
            })
            .collect()
    }

    /// Record a predicted conflict between two waiting tasks (for tests of the views).
    #[doc(hidden)]
    pub fn note_pair(&mut self, a: u64, b: u64, files: Vec<String>) {
        self.pairs.push((a, b, files));
    }

    /// The files `task` is predicted to conflict with the base tip over.
    pub fn base_conflict(&self, task: u64) -> Option<&Vec<String>> {
        self.base.get(&task)
    }

    /// What `task`'s change breaks in the base tip, one message per finding (#2926).
    pub fn semantic_base(&self, task: u64) -> Vec<String> {
        self.sem_base
            .get(&task)
            .map(|v| v.iter().map(Finding::message).collect())
            .unwrap_or_default()
    }

    /// The semantic overlaps between waiting tasks, for the views.
    pub fn semantic_pairs(&self) -> &[(u64, u64, Vec<Finding>)] {
        &self.sem_pairs
    }

    /// The predicted conflicts of each task with the base tip, for the views.
    pub fn base_conflicts(&self) -> &BTreeMap<u64, Vec<String>> {
        &self.base
    }

    /// What each task's change breaks in the base tip, for the views.
    pub fn semantic_bases(&self) -> &BTreeMap<u64, Vec<Finding>> {
        &self.sem_base
    }

    /// The predicted pairs, for the views.
    pub fn pairs(&self) -> &[(u64, u64, Vec<String>)] {
        &self.pairs
    }

    /// Rebuild the task-level answers from the cache for `waiting` (task, head).
    fn rebuild(&mut self, cache: &Cache, cfg: &LandingConfig) {
        let waiting = &self.waiting;
        self.pairs.clear();
        self.base.clear();
        for (i, (ta, ha)) in waiting.iter().enumerate() {
            if let Some(f) = cache.get(ha, AGAINST_BASE, &self.tip) {
                let f = predict::unresolvable(&cfg.resolve, &cfg.json_union, f);
                if !f.is_empty() {
                    self.base.insert(*ta, f);
                }
            }
            for (tb, hb) in &waiting[i + 1..] {
                if let Some(f) = cache.get(ha, hb, &self.tip) {
                    let f = predict::unresolvable(&cfg.resolve, &cfg.json_union, f);
                    if !f.is_empty() {
                        self.pairs.push((*ta, *tb, f));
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
    let start = crate::landing::with_predict(d, pid, |st| {
        if st.tip != tip || st.waiting != waiting {
            // Keep known answers while another task joins. A replacement head
            // must never inherit the old head's conflicts.
            let unchanged: BTreeSet<_> = st
                .waiting
                .iter()
                .filter(|w| st.tip == tip && waiting.contains(w))
                .map(|w| w.0)
                .collect();
            st.pairs
                .retain(|(a, b, _)| unchanged.contains(a) && unchanged.contains(b));
            st.base.retain(|t, _| unchanged.contains(t));
            st.sem_pairs
                .retain(|(a, b, _)| unchanged.contains(a) && unchanged.contains(b));
            st.sem_base.retain(|t, _| unchanged.contains(t));
            st.waiting = waiting.to_vec();
            st.complete = false;
        }
        if st.running || st.complete {
            return None;
        }
        st.running = true;
        Some(std::mem::replace(&mut st.tip, tip.clone()))
    });
    let Some(old) = start else { return };
    let (worker, cfg, waiting) = (d.clone(), cfg.clone(), waiting.to_vec());
    let spawned = std::thread::Builder::new()
        .name("conflict-predict".into())
        .spawn(move || {
            let clear = || crate::landing::with_predict(&worker, pid, |st| st.running = false);
            crate::bg::guarded(&worker, "conflict prediction", clear, || {
                let cache = pass(&worker, &repo, &old, &tip, &cfg, &waiting);
                let (sem_pairs, sem_base) = semantic_pass(&repo, &tip, &waiting);
                let todo = crate::landing::with_predict(&worker, pid, |st| {
                    st.running = false;
                    if st.tip == tip {
                        st.rebuild(&cache, &cfg);
                        if st.waiting == waiting {
                            st.sem_pairs = sem_pairs;
                            st.sem_base = sem_base;
                        }
                        let n = waiting.iter().map(|w| &w.1).collect::<BTreeSet<_>>().len();
                        st.complete = st.waiting == waiting && cache.len() == n * (n + 1) / 2;
                        // Tasks predicted to conflict with the base are resolved while they wait.
                        // Without a session (#3910) also those a known resolver should handle: its
                        // merge can still fail, and then the task goes back at once.
                        return waiting
                            .iter()
                            .filter(|(t, h)| {
                                st.base.contains_key(t)
                                    || (!cfg.agent_resolver
                                        && cache
                                            .get(h, AGAINST_BASE, &tip)
                                            .is_some_and(|f| !f.is_empty()))
                            })
                            .cloned()
                            .collect();
                    }
                    vec![]
                });
                crate::difficult::start(&worker, pid, &cfg, &tip, todo);
            });
        });
    if spawned.is_err() {
        crate::landing::with_predict(d, pid, |st| st.running = false);
    }
}

/// All store access, change detection and trial merges happen on the worker.
fn pass(
    d: &Daemon,
    repo: &std::path::Path,
    old: &str,
    tip: &str,
    cfg: &LandingConfig,
    waiting: &[(u64, String)],
) -> Cache {
    let live: BTreeSet<String> = waiting.iter().map(|(_, h)| h.clone()).collect();
    let mut cache = Cache::default();
    let mut additions = vec![];
    if !old.is_empty() && old != tip {
        load(d, &mut cache, old);
        cache.retain_live(old, &live);
        carry(&mut cache, repo, old, tip, &live);
        // Discard the old keys BEFORE storing anything under the new tip.
        cache.retain_live(tip, &live);
        additions.extend(
            cache
                .entries()
                .map(|((a, b, _), f)| (a.clone(), b.clone(), f.clone())),
        );
    }
    load(d, &mut cache, tip);
    cache.retain_live(tip, &live);
    let heads: Vec<_> = live.into_iter().collect();
    let todo = predict::missing(&cache, &heads, tip);
    // Persist raw paths so a change to [resolve] also applies to carried pairs.
    let mut merged = cache.heads(tip);
    let known = merged.clone();
    let done = predict::run_pairs_with(
        repo,
        tip,
        &todo,
        &Default::default(),
        &[],
        cfg.predict_jobs,
        &mut merged,
    );
    for (a, b, f) in &done {
        cache.put(a, b, tip, f.clone());
    }
    additions.extend(done);
    for (head, info) in merged {
        if known.get(&head) != Some(&info) {
            additions.push((head.clone(), predict::MERGED.to_string(), info.encode()));
            cache.put_head(&head, tip, info);
        }
    }
    if !additions.is_empty() {
        let key = predict::store_key(tip);
        let _ = d.store.put_conflict_predictions(&key, additions, now_ms());
    }
    cache
}

/// The stored answers for `tip` into the cache.
fn load(d: &Daemon, cache: &mut Cache, tip: &str) {
    let key = predict::store_key(tip);
    for (a, b, f) in d.store.conflict_predictions(&key).unwrap_or_default() {
        if b == predict::MERGED {
            if let Some(info) = predict::Head::decode(&f) {
                cache.put_head(&a, tip, info);
            }
        } else {
            cache.put(&a, &b, tip, f);
        }
    }
}

fn carry(cache: &mut Cache, repo: &std::path::Path, old: &str, new: &str, live: &BTreeSet<String>) {
    let paths = |range: &str| {
        git::run(repo, &["diff", "--no-renames", "--name-only", "-z", range]).map(|o| {
            o.split_terminator('\0')
                .map(String::from)
                .collect::<BTreeSet<_>>()
        })
    };
    let Ok(touched) = paths(&format!("{old}..{new}")) else {
        return;
    };
    let mut own = BTreeMap::new();
    for h in live {
        let Ok(files) = paths(&format!("{old}...{h}")) else {
            return;
        };
        own.insert(h.as_str(), files);
    }
    cache.carry(old, new, &touched, &|h| own[h].clone());
}

type SemanticResult = (Vec<(u64, u64, Vec<Finding>)>, BTreeMap<u64, Vec<Finding>>);

/// Semantic overlaps (#2926): the symbols each waiting head changes against the base tip, the
/// overlaps of each pair, and what each head breaks in a trial merge with the tip.
fn semantic_pass(repo: &std::path::Path, tip: &str, waiting: &[(u64, String)]) -> SemanticResult {
    let syms: Vec<_> = waiting
        .iter()
        .map(|(t, h)| (*t, h, semantic::symbols_of(repo, tip, h)))
        .collect();
    let mut pairs = vec![];
    let mut base = BTreeMap::new();
    for (i, (ta, ha, sa)) in syms.iter().enumerate() {
        let Some(sa) = sa else { continue };
        let found = semantic::against_base(repo, tip, ha, sa);
        if !found.is_empty() {
            base.insert(*ta, found);
        }
        for (tb, _, sb) in &syms[i + 1..] {
            let Some(sb) = sb else { continue };
            let found = semantic::between(sa, sb);
            if !found.is_empty() {
                pairs.push((*ta, *tb, found));
            }
        }
    }
    (pairs, base)
}
