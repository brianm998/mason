// SPDX-License-Identifier: GPL-3.0-or-later

//! `[combine]`: a backed-up queue lands as one batch (`docs/landing-steps.md`, "A backed-up
//! queue"). The decision and the trial merges are `mason_landing::backlog`; here are the queue
//! hooks, what a restart needs (in `meta`), and what a red of such a batch does: a member is
//! taken out only on evidence against it, and otherwise the batch is dissolved with nobody sent
//! back.

use super::*;
use mason_landing::backlog::{self, Facts};

/// The batch kind of a combined batch. It runs as a `batch` in every other respect.
pub(super) const KIND: &str = "combined";

/// The attention key of the one alert a dissolve raises.
const ALERT: &str = "combine-dissolved";

/// The most suspects whose absence is tried, one run each, when nothing names a member.
const MAX_PROBES: usize = 8;

/// What outlives a restart, in `meta` under `landing_combined:<project>`.
#[derive(Clone, Debug, Default)]
struct Saved {
    /// The batch row of the combined batch last formed.
    batch: u64,
    /// Why it formed, its members and who was left out.
    line: String,
    /// Rounds that took a member out of it.
    removals: usize,
    dissolved_ms: Option<u64>,
}

impl Saved {
    fn read(text: Option<String>) -> Saved {
        let v: serde_json::Value = text
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        Saved {
            batch: v["batch"].as_u64().unwrap_or(0),
            line: v["line"].as_str().unwrap_or_default().to_string(),
            removals: v["removals"].as_u64().unwrap_or(0) as usize,
            dissolved_ms: v["dissolved_ms"].as_u64(),
        }
    }

    fn write(&self) -> String {
        serde_json::json!({
            "batch": self.batch,
            "line": self.line,
            "removals": self.removals,
            "dissolved_ms": self.dissolved_ms,
        })
        .to_string()
    }
}

fn key(project: &str) -> String {
    format!("landing_combined:{project}")
}

fn saved(d: &Daemon, project: &str) -> Saved {
    Saved::read(d.store.meta(&key(project)).ok().flatten())
}

fn save(d: &Daemon, project: &str, edit: impl FnOnce(&mut Saved) + Send + 'static) {
    let r = d.store.edit_meta(&key(project), move |old| {
        let mut s = Saved::read(old);
        edit(&mut s);
        Some(s.write())
    });
    if let Err(e) = r {
        tracing::warn!("could not keep the combined batch's state: {e}");
    }
}

/// Was batch `batch` of the project a combined one? A reopened batch keeps its kind.
pub(super) fn was_combined(d: &Daemon, project: &str, batch: u64) -> bool {
    batch != 0 && saved(d, project).batch == batch
}

/// Whether any batch of the project runs, and whether a combined one does.
fn running(d: &Daemon, pid: ProjectId) -> (bool, bool) {
    let g = d.landing.lock();
    let v = g.running.get(&pid).map_or(&[][..], Vec::as_slice);
    (
        !v.is_empty(),
        v.iter()
            .any(|r| r.link.combined.load(std::sync::atomic::Ordering::SeqCst)),
    )
}

/// The project's line for the landing view: the running combined batch, or the last dissolve
/// while its cooldown holds.
pub(crate) fn note(d: &Daemon, pid: ProjectId) -> Option<String> {
    let pname = d.project(pid)?.id.clone();
    let s = saved(d, &pname);
    if running(d, pid).1 {
        return Some(format!("combined batch #{}: {}", s.batch, s.line));
    }
    let cooldown = d
        .landing
        .lock()
        .last_good_config
        .get(&pid)
        .filter(|c| c.combine.enabled)
        .map(|c| c.combine.cooldown)?;
    let since = now_ms().saturating_sub(s.dissolved_ms?);
    let left = (cooldown.as_millis() as u64).saturating_sub(since);
    (left > 0).then(|| {
        format!(
            "combined batch #{} was dissolved; no other forms for {} min",
            s.batch,
            left.div_ceil(60_000)
        )
    })
}

/// A combined batch has its row (`reopened`: the same one again after a restart): keep it, and
/// return the line its note carries: why it formed, who is in and who was left out.
pub(super) fn formed(d: &Daemon, project: &str, batch: u64, reopened: bool) -> String {
    if !reopened {
        save(d, project, move |s| {
            s.batch = batch;
            s.removals = 0;
        });
    }
    let line = format!("combined: {}", saved(d, project).line);
    tracing::info!(batch, "combined batch formed: {line}");
    if !reopened {
        let _ = d.store.append_batch_note(batch, &line);
    }
    line
}

/// The queue's side, run before the normal plan. `Some` is what `form_and_start` returns: no
/// normal batch is formed this pass. `None`: form as always.
pub(super) fn step(
    d: &Arc<Daemon>,
    pid: ProjectId,
    cfg: &LandingConfig,
    waiting: &[Wait],
) -> Option<(usize, Option<Duration>)> {
    let rules = &cfg.combine;
    let (busy, combined) = running(d, pid);
    if !combined && !rules.enabled {
        return None;
    }
    let p = d.project(pid)?.clone();
    // Land now and force still start at once; nothing else forms.
    let hold = |d: &Arc<Daemon>| {
        start_ordered_only(d, pid, waiting, cfg);
        let mut g = d.landing.lock();
        g.idle_ms.remove(&pid);
        g.collecting.remove(&pid);
        g.close_window.remove(&pid);
        let left = g.waiting.get(&pid).map_or(0, Vec::len);
        Some((left, Some(Duration::from_secs(1))))
    };
    // Nothing is stacked on a combined batch, and nothing forms beside it.
    if combined {
        return hold(d);
    }
    let freeze = d
        .store
        .freezes()
        .ok()
        .and_then(|v| v.into_iter().find(|f| f.project == p.id));
    let reads = QueueReads::new(d, pid);
    let world = d.world().ok();
    let red_tasks = red_fix_ids(d);
    let mut eligible: Vec<(&Wait, Candidate)> = waiting
        .iter()
        .filter(|w| {
            !matches!(
                flag_of(d, w).as_deref(),
                Some("force" | "now" | crate::suites::LAND_NOW_RUNNING)
            ) && crate::landing_hold::of(d, w.task).is_none()
                && !freeze
                    .as_ref()
                    .is_some_and(|f| f.fix_task != Some(w.task.0) && held_by_freeze(&reads, f, w))
                && owner_skip_debt(d, pid, w.task).is_none()
                && untested_debt(d, pid, w.task).is_none()
        })
        .map(|w| (w, candidate(&reads, world.as_deref(), cfg, &red_tasks, w)))
        .collect();
    if eligible.len() < rules.min_tasks {
        return None;
    }
    eligible.sort_by_key(|(_, c)| (c.rank, c.ready_at, c.id));
    let candidates: Vec<Candidate> = eligible.iter().map(|(_, c)| c.clone()).collect();
    let now = landing_clock(d);
    let oldest = candidates.iter().map(|c| c.ready_at).min().unwrap_or(now);
    let planned = plan::plan_groups_d(
        &candidates,
        now,
        Duration::ZERO,
        effective_max_size(d, pid, cfg),
        0,
        cfg.difficult_max,
    )
    .len();
    let facts = Facts {
        eligible: candidates.len(),
        oldest_wait: Duration::from_secs(now.saturating_sub(oldest)),
        planned_batches: planned,
        since_dissolve: saved(d, &p.id)
            .dissolved_ms
            .map(|t| Duration::from_millis(now_ms().saturating_sub(t))),
    };
    let why = backlog::backed_up(rules, &facts)?;
    // With too few that merge, nothing changes.
    let picked = pick(d, pid, cfg, &eligible)?;
    // Backed up: the running batches finish, then the combined one forms.
    if busy {
        return hold(d);
    }
    let members: Vec<Wait> = picked
        .members
        .iter()
        .filter_map(|i| waiting.iter().find(|w| w.task.0 == *i).cloned())
        .collect();
    let list = |ids: &[u64]| {
        ids.iter()
            .map(|i| format!("#{i}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut line = format!("{why}; members {}", list(&picked.members));
    if !picked.left_out.is_empty() {
        let out: Vec<String> = picked
            .left_out
            .iter()
            .map(|(i, why)| format!("#{i} ({why})"))
            .collect();
        line.push_str(&format!("; left out {}", out.join(", ")));
        for (i, why) in &picked.left_out {
            if let Some(w) = waiting.iter().find(|w| w.task.0 == *i) {
                let text = format!("waits: not in the combined batch: {why}");
                d.progress_report(w.run, |p, now| p.set_message(&text, now));
            }
        }
    }
    save(d, &p.id, move |s| {
        // The row is not there yet: an earlier batch's number must not pass for this one.
        s.batch = 0;
        s.line = line;
        s.removals = 0;
    });
    d.landing.clear(pid, ALERT);
    for w in &members {
        take(d, pid, w.task);
    }
    start_ordered_only(d, pid, waiting, cfg);
    start(d, pid, members, cfg.clone(), KIND, None);
    let left = d.landing.lock().waiting.get(&pid).map_or(0, Vec::len);
    Some((left, Some(Duration::from_secs(1))))
}

/// The members that merge, or `None` when too few do (normal batches then form). Not repeated
/// until the base or the queue changes.
fn pick(
    d: &Arc<Daemon>,
    pid: ProjectId,
    cfg: &LandingConfig,
    eligible: &[(&Wait, Candidate)],
) -> Option<backlog::Picked> {
    let p = d.project(pid)?.clone();
    let remote = if cfg.mode.local_only() {
        None
    } else {
        p.remote.clone()
    };
    let last = d.landing.lock().in_base_fetched.get(&pid).copied();
    if remote.is_some() && fetch_due(last, Instant::now(), IN_BASE_FETCH_EVERY) {
        if let Err(e) = d.fetch_remote(pid) {
            tracing::warn!("combined batch: the base could not be fetched: {e}");
            return None;
        }
        d.landing.lock().in_base_fetched.insert(pid, Instant::now());
    }
    let base_ref = remote
        .as_ref()
        .map_or_else(|| p.base.clone(), |r| format!("{r}/{}", p.base));
    let tip = git::rev_parse(&p.path, &base_ref).ok()?;
    let tasks: Vec<BatchTask> = eligible
        .iter()
        .map(|(w, _)| BatchTask {
            id: w.task.0,
            branch: w.branch.clone(),
            head: w.head.clone(),
            removes: removals_in(&d.task_dir(w.task)),
        })
        .collect();
    let seen = format!(
        "{tip} {} {} {:?}",
        cfg.combine.min_tasks,
        cfg.combine.max_tasks,
        tasks.iter().map(|t| (t.id, &t.head)).collect::<Vec<_>>()
    );
    let enough = |x: backlog::Picked| (x.members.len() >= cfg.combine.min_tasks).then_some(x);
    if let Some((key, x)) = d.landing.lock().combine_picked.get(&pid) {
        if *key == seen {
            return enough(x.clone());
        }
    }
    let int_wt = d.cfg.landing_dir().join(format!("{}-pick", p.id));
    let int_branch = format!("mason/int/{}/pick", p.id);
    let batch = Batch {
        repo: &p.path,
        int_wt: &int_wt,
        int_branch: &int_branch,
        base: &p.base,
        remote: remote.as_deref(),
        resolver: None,
        json_union: &cfg.json_union,
        known: &cfg.resolve,
        agent: None,
        check: None,
        max_fold: cfg.max_fold,
        push_backoff: &d.cfg.network_backoff,
    };
    let lock = d.repo_lock(pid);
    let picked = {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        backlog::pick(
            &batch,
            &tip,
            &tasks,
            &cfg.append_only,
            cfg.combine.max_tasks,
        )
    };
    let picked = match picked {
        Ok(x) => x,
        Err(e) => {
            tracing::warn!("no combined batch: the trial merges failed: {e}");
            backlog::Picked::default()
        }
    };
    if picked.members.len() < cfg.combine.min_tasks {
        tracing::info!(
            "no combined batch: only {} of {} tasks merge together",
            picked.members.len(),
            tasks.len()
        );
    }
    d.landing
        .lock()
        .combine_picked
        .insert(pid, (seen, picked.clone()));
    enough(picked)
}

/// A member taken out of a red combined batch, on evidence against it.
pub(super) struct Out {
    pub(super) task: u64,
    pub(super) reason: String,
    pub(super) feedback: String,
}

/// What a red combined round leads to.
pub(super) enum Red {
    /// A rerun was green: the round's tree lands.
    Green(String),
    /// These go back to development; the rest are verified again.
    Remove(Vec<Out>),
    /// Nobody is sent back: every member returns to the queue.
    Dissolve(String),
}

/// One red round of a combined batch.
pub(super) struct Round<'a> {
    pub(super) def: &'a mason_definition::Definition,
    pub(super) active: &'a [BatchTask],
    pub(super) asm: &'a Assembled,
    pub(super) batch: &'a Batch<'a>,
    pub(super) lock: &'a crate::daemon::RepoLock,
    pub(super) log_dir: &'a Path,
    pub(super) batch_id: u64,
    pub(super) rounds: usize,
    /// The members whose own tests were red.
    pub(super) own: Vec<OwnRed>,
}

impl Runner {
    /// Pin a red round of a combined batch on members, or give it up. `vr` becomes the last run
    /// read. `Err` is a service error, handled as anywhere else.
    pub(super) fn combined_red(
        &self,
        r: Round<'_>,
        vr: &mut crate::suites::OverRun,
    ) -> Result<Red, String> {
        let removals = saved(&self.d, &self.project().id).removals;
        if removals >= self.cfg.combine.max_removals {
            return Ok(Red::Dissolve(format!(
                "red again after {removals} round(s) of taking members out (max_removals)"
            )));
        }
        let n = r.batch_id;
        let prefix = format!("b{n}-r{}", r.rounds);
        let floor = self.ev.floor_red.load(std::sync::atomic::Ordering::SeqCst);

        // A red own test names its task (decision 3472).
        let mine: Vec<Out> = r
            .active
            .iter()
            .filter_map(|t| {
                let red = r.own.iter().find(|o| o.task == t.id)?;
                let names = red.names.join(", ");
                Some(Out {
                    task: t.id,
                    reason: format!(
                        "red in combined batch #{n}: {}: its own test {names} failed",
                        red.suite
                    ),
                    feedback: format!(
                        "Your change's own test {names} failed in landing (batch #{n}, {}).\n{}",
                        red.suite, red.log
                    ),
                })
            })
            .collect();
        if !mine.is_empty() {
            return Ok(Red::Remove(mine));
        }

        if floor || self.lint_only_red(&vr.failed.iter().cloned().collect::<Vec<_>>()) {
            return Ok(self.combined_lint(&r, vr, &prefix, floor));
        }

        // A compile red of a suite that is no lint (`windows-check`): its errors name their files.
        // When they pin nobody the red is searched as any other.
        if compile_red_text(vr, r.log_dir)
            .and_then(|t| compile_error_files(&t, &self.union_files()))
            .is_some()
        {
            if let Red::Remove(out) = self.combined_lint(&r, vr, &prefix, false) {
                return Ok(Red::Remove(out));
            }
        }

        let failed: Vec<String> = vr.failed.iter().cloned().collect();
        let all_named = |vr: &crate::suites::OverRun| {
            !vr.failed.is_empty()
                && vr.unfinished.is_empty()
                && vr.timed_out.is_empty()
                && vr
                    .failed
                    .iter()
                    .all(|s| vr.failing.get(s).is_some_and(|t| !t.is_empty()))
        };
        let alone = all_named(vr) && crate::suites::can_run_alone(r.def, &vr.failed, &vr.failing);
        // Once more before anyone is blamed: a test that only flaked is nobody's.
        let mut alone_green = false;
        if alone {
            let a = self.run_alone(
                r.def,
                &vr.failing,
                r.batch.int_wt,
                r.log_dir,
                &format!("{prefix}-alone"),
                true,
                false,
            );
            if let Some(e) = self.take_service_error() {
                return Err(e);
            }
            alone_green = a.green;
        }
        if alone_green || !alone {
            let run_key = mason_store::batch_run_key(
                &r.active
                    .iter()
                    .map(|t| (t.id, t.head.clone()))
                    .collect::<Vec<_>>(),
            );
            let (again, line) = self.confirm_rerun(
                r.def,
                vr,
                &failed,
                alone_green,
                r.batch.int_wt,
                &r.asm.base_tip,
                r.log_dir,
                &prefix,
                &run_key,
            );
            if let Some(e) = self.take_service_error() {
                return Err(e);
            }
            if again.green {
                return Ok(Red::Green(line));
            }
            vr.failed = again.failed;
            vr.failing = again.failing;
            vr.ci_failing = again.ci_failing;
            vr.unfinished = again.unfinished;
            vr.timed_out = again.timed_out;
            vr.notes = again.notes;
        }
        let unpinned = |vr: &crate::suites::OverRun| {
            Red::Dissolve(format!(
                "nothing pins the red of {} on a member",
                vr.failed.iter().cloned().collect::<Vec<_>>().join(", ")
            ))
        };
        if !all_named(vr) {
            return Ok(unpinned(vr));
        }

        // By author: a member added or edited the failing tests.
        if let Some(found) =
            self.blame_by_author(&vr.failing, r.active, r.batch.int_wt, &r.asm.base_tip)
        {
            let cured = found.suspected.is_empty()
                || self.cured_without(
                    r.def,
                    r.batch,
                    r.lock,
                    r.active,
                    &found.suspected,
                    r.log_dir,
                    n,
                    r.rounds,
                );
            if let Some(e) = self.take_service_error() {
                return Err(e);
            }
            let mut ids: BTreeSet<u64> = found.authored.keys().copied().collect();
            ids.extend(found.suspected.keys().copied());
            if cured && !ids.is_empty() {
                return Ok(Red::Remove(
                    ids.into_iter()
                        .map(|t| out(n, t, "it wrote the failing test(s)", &vr.notes))
                        .collect(),
                ));
            }
        }

        // By impact: the failing tests pass on the tree without one member.
        let fps: Vec<(u64, &Footprint)> = r
            .active
            .iter()
            .filter_map(|t| self.fps.get(&t.id).map(|f| (t.id, f)))
            .collect();
        // The likeliest first; any member may be tried, as the run is what decides.
        let mut suspects: Vec<u64> = self
            .suspect_of(vr, r.active, r.batch.int_wt, &r.asm.base_tip)
            .into_iter()
            .collect();
        let touching = plan::blame_by_impact(&vr.failed, &fps);
        for t in touching.into_iter().chain(r.active.iter().map(|t| t.id)) {
            if !suspects.contains(&t) {
                suspects.push(t);
            }
        }
        let tests: Vec<crate::blame_author::Authored> = vr
            .failing
            .iter()
            .flat_map(|(suite, tests)| {
                tests.iter().map(|test| crate::blame_author::Authored {
                    suite: suite.clone(),
                    test: test.clone(),
                    file: String::new(),
                })
            })
            .collect();
        if r.active.len() > 1 {
            for (probe, task) in suspects.into_iter().take(MAX_PROBES).enumerate() {
                let one = BTreeMap::from([(task, tests.clone())]);
                let cured = self.cured_without(
                    r.def,
                    r.batch,
                    r.lock,
                    r.active,
                    &one,
                    r.log_dir,
                    n,
                    // A run of its own for each probe.
                    r.rounds * 100 + probe,
                );
                if let Some(e) = self.take_service_error() {
                    return Err(e);
                }
                if cured {
                    let why = "the failing test(s) pass on the tree without it";
                    return Ok(Red::Remove(vec![out(n, task, why, &vr.notes)]));
                }
            }
        }
        Ok(unpinned(vr))
    }

    /// A lint or build red: the member whose change the error is about, or the only one that
    /// touches a file it names.
    fn combined_lint(
        &self,
        r: &Round<'_>,
        vr: &crate::suites::OverRun,
        prefix: &str,
        floor: bool,
    ) -> Red {
        let files = self
            .lint_blame_files(
                r.def,
                vr,
                r.batch.int_wt,
                r.log_dir,
                &format!("{prefix}-lintblame"),
                floor,
            )
            .unwrap_or_default();
        let text = self
            .ev
            .lint_text
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let diffs: Vec<(u64, String)> = r
            .active
            .iter()
            .map(|t| {
                let range = format!("{}...{}", r.asm.base_tip, t.head);
                let diff = git::run(&self.project().path, &["diff", "-U3", "--no-color", &range])
                    .unwrap_or_default();
                (t.id, diff)
            })
            .collect();
        let by_cause = blame_by_cause(&text, &diffs);
        if !by_cause.is_empty() {
            return Red::Remove(
                by_cause
                    .into_iter()
                    .map(|(t, e)| out(r.batch_id, t, &e, &vr.notes))
                    .collect(),
            );
        }
        let mut by_file = BTreeMap::<u64, Vec<String>>::new();
        for f in &files {
            let one = std::slice::from_ref(f);
            if let [task] = blame_by_files(one, r.active, &self.fps).as_slice() {
                by_file.entry(*task).or_default().push(f.clone());
            }
        }
        if by_file.is_empty() {
            return Red::Dissolve(format!(
                "nothing pins the red of {} on a member",
                vr.failed.iter().cloned().collect::<Vec<_>>().join(", ")
            ));
        }
        Red::Remove(
            by_file
                .into_iter()
                .map(|(t, f)| {
                    let why = format!("the error is in {}, which only it changes", f.join(", "));
                    out(r.batch_id, t, &why, &vr.notes)
                })
                .collect(),
        )
    }

    /// A round took members out.
    pub(super) fn combined_removed(&self, ids: &[u64]) {
        save(&self.d, &self.project().id, |s| s.removals += 1);
        let batch = self.batch_id.load(std::sync::atomic::Ordering::SeqCst);
        let list: Vec<String> = ids.iter().map(|i| format!("#{i}")).collect();
        tracing::info!(batch, "combined batch: took out {}", list.join(", "));
    }

    /// The batch is given up: the cooldown starts and the owner gets one alert.
    pub(super) fn combined_dissolved(&self, why: &str) -> String {
        let d = &self.d;
        let pname = self.project().id.clone();
        let at = now_ms();
        save(d, &pname, move |s| s.dissolved_ms = Some(at));
        let batch = self.batch_id.load(std::sync::atomic::Ordering::SeqCst);
        let text = format!(
            "combined batch #{batch} dissolved: {why}; nobody is sent back or charged, its tasks are back in the queue"
        );
        tracing::info!("{pname}: {text}");
        d.landing
            .raise(self.pid, ALERT, "landing", &format!("{pname}: {text}"));
        self.say(&text);
        d.poke();
        text
    }
}

fn out(batch: u64, task: u64, why: &str, notes: &[String]) -> Out {
    Out {
        task,
        reason: format!("red in combined batch #{batch}: {why}"),
        feedback: format!(
            "Your change was taken out of combined batch #{batch}: {why}.\n{}",
            notes.join("\n")
        ),
    }
}
