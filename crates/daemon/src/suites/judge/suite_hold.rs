// SPDX-License-Identifier: GPL-3.0-or-later

//! The hold of a machine problem in the test step (decision 4648; the record is
//! `crate::suiteproblem`).
//!
//! It is the base-red wait's shape: the suite is looked at at the merge base, one urgent task is
//! filed, the task waits and spends no round, and the suite has to pass when the step runs again.

use super::base_red::{drops, profile};
use super::*;
use crate::basecheck::{short, BASE_RUNS};
use crate::suiteproblem::{self as sp, Kind, Problem, Status, Stop as Met};

/// How often a held suite is run at the base again, at most.
const RECHECK_MS: u64 = 3_600_000;

/// What a hold, or the look for one, came to.
pub(in crate::suites) enum Held {
    /// There is no hold: the task goes on, or fails as it did before.
    No,
    /// The problem ended: the step runs again.
    Released,
    /// The problem ended with a change of the definition: the step runs again under it.
    Changed(Arc<Definition>),
    /// The task went away while it waited.
    Gone,
    /// The owner skipped the suite while it waited.
    Skipped,
    /// Nothing cleared the problem: the task fails with its reason.
    Failed(FailCause, String),
}

/// What a test step knows where it meets or nears a suite.
pub(in crate::suites) struct Look<'a> {
    pub c: &'a Ctx,
    pub who: &'a Who,
    pub lock: &'a crate::daemon::RepoLock,
    pub suite: &'a Suite,
    pub needs: &'a Needs,
    pub base: &'a str,
}

/// The open problem this task, about to run the suite, has to wait for.
pub(in crate::suites) fn before(look: &Look) -> Held {
    let c = look.c;
    let Some(shape) = sp::shape(&c.def, &look.suite.name) else {
        return Held::No;
    };
    sp::sweep(&c.d, c.project_id, &c.project.id, now_ms());
    let found = sp::book(&c.d, &c.project.id)
        .problems
        .into_iter()
        .find(|p| {
            p.status == Status::Open
                && p.suite == look.suite.name
                && p.shape == shape
                // The fix task has to run the suite to prove its fix.
                && p.fix != Some(c.task.0)
        });
    match found {
        Some(p) => wait(look, p, None),
        None => Held::No,
    }
}

/// The suite stopped in this task's step. Record it and, when it is a machine problem, wait.
pub(in crate::suites) fn stopped(look: &Look, kind: Kind, why: &str, reason: &str) -> Held {
    let c = look.c;
    let (d, project, name) = (&c.d, c.project.id.as_str(), look.suite.name.as_str());
    let Some(shape) = sp::shape(&c.def, name) else {
        return Held::No;
    };
    let sig = match kind {
        Kind::Limit => String::new(),
        Kind::NoResult => crate::health::signature(why),
    };
    let met = Met {
        suite: name.into(),
        kind,
        sig: sig.clone(),
        shape: shape.clone(),
        task: c.task.0,
        step: c.step.name.clone(),
        files: look.who.own_files.clone(),
        reason: reason.into(),
        at_ms: now_ms(),
    };
    // The problem already open, with this task on it now.
    let join = || {
        sp::update(d, project, |b| {
            let p = b
                .problems
                .iter_mut()
                .find(|p| p.status == Status::Open && p.covers(name, kind, &sig, &shape))?;
            if p.fix != Some(c.task.0) && !p.tasks.iter().any(|(t, _)| *t == c.task.0) {
                p.tasks.push((c.task.0, c.step.name.clone()));
            }
            Some(p.clone())
        })
    };
    let fix_of_open = sp::book(d, project)
        .open(name, kind, &sig, &shape)
        .is_some_and(|p| p.fix == Some(c.task.0));
    if fix_of_open {
        return Held::No;
    }
    sp::update(d, project, |b| b.record(met.clone()));
    if let Some(p) = join() {
        return wait(look, p, Some(reason));
    }
    let worth_a_look = || {
        let b = sp::book(d, project);
        let refuted = b.refuted.iter().any(|r| {
            r.suite == name
                && r.kind == kind
                && r.sig == sig
                && r.shape == shape
                && r.base == look.base
        });
        !refuted && !b.given_up(&met, now_ms()) && sp::earlier_unrelated(&b.stops, &met).is_some()
    };
    if !worth_a_look() {
        return Held::No;
    }
    c.release_lease();
    let opened = {
        let one = BASE_RUNS.lock_for(&format!("suite-problem:{project}:{name}"));
        let Some(_one) = one.take(c, &format!("`{name}` at {}", short(look.base))) else {
            return Held::Gone;
        };
        if let Some(p) = join() {
            Some(p)
        } else if !worth_a_look() {
            None
        } else {
            match at_base(look, kind, &sig, look.base) {
                Some(true) => Some(open(look, &met)),
                Some(false) => {
                    sp::update(d, project, |b| {
                        b.refuted.push(sp::Refuted {
                            suite: name.into(),
                            kind,
                            sig: sig.clone(),
                            shape: shape.clone(),
                            base: look.base.into(),
                            at_ms: now_ms(),
                        })
                    });
                    None
                }
                None => None,
            }
        }
    };
    match opened {
        Some(p) => wait(look, p, Some(reason)),
        None => Held::No,
    }
}

/// Run the suite at `base`: `Some(true)` when it stops the same way, `Some(false)` when it gives
/// a result or stops another way, `None` when it could not be told.
fn at_base(look: &Look, kind: Kind, sig: &str, base: &str) -> Option<bool> {
    let mut why = None;
    let ran = profile(
        look.c,
        look.who,
        look.lock,
        look.suite,
        look.needs,
        base,
        Some(&mut why),
    );
    if ran.is_some() {
        return Some(false);
    }
    why.map(|w| match kind {
        Kind::Limit => mason_step_host::memory::is_limit_stop(&w),
        Kind::NoResult => crate::health::signature(&w) == sig,
    })
}

/// Open the problem of `met`: one fix task, and the tasks that had already failed for it are
/// retried so that they wait too.
fn open(look: &Look, met: &Met) -> Problem {
    let c = look.c;
    let (d, project) = (&c.d, c.project.id.as_str());
    let tasks: Vec<(u64, String)> = sp::book(d, project)
        .stops
        .iter()
        .filter(|s| {
            s.suite == met.suite && s.kind == met.kind && s.sig == met.sig && s.shape == met.shape
        })
        .map(|s| (s.task, s.step.clone()))
        .collect();
    let now = now_ms();
    let problem = Problem {
        suite: met.suite.clone(),
        kind: met.kind,
        sig: met.sig.clone(),
        shape: met.shape.clone(),
        reason: met.reason.clone(),
        fix: file(look, met, &tasks),
        tasks,
        base: look.base.into(),
        opened_ms: now,
        checked_ms: now,
        status: Status::Open,
        why: String::new(),
    };
    sp::update(d, project, |b| b.problems.push(problem.clone()));
    for (task, step) in &problem.tasks {
        if *task != c.task.0 {
            sp::retry_failed(d, *task, step, problem.kind);
        }
    }
    problem
}

/// The one task that is to fix the problem: the open one of this title, or a new one.
fn file(look: &Look, met: &Met, tasks: &[(u64, String)]) -> Option<u64> {
    let c = look.c;
    let title = sp::title(met.kind, &met.suite);
    let tip = git::rev_parse(&c.project.path, &c.project.base_ref())
        .unwrap_or_else(|_| look.base.to_string());
    let mut red = crate::incident::Red::new(c.project_id, &met.suite, tip.trim());
    red.error = &title;
    red.evidence = format!("Also met by task #{}.", c.task.0);
    let known = || {
        let w = c.d.world().ok()?;
        w.tasks
            .values()
            .filter(|t| t.project == c.project_id && !t.state.is_terminal())
            .filter(|t| t.title == title)
            .map(|t| t.id.0)
            .min()
    };
    crate::incident::report(&c.d, &red, known, || {
        let tasks: Vec<String> = tasks.iter().map(|(t, _)| format!("#{t}")).collect();
        let fix = match met.kind {
            Kind::Limit => {
                "Make the suite use less memory, or raise its limit (`memory_limit_mb` on the \
                 suite in .mason/mason.toml, or `[memory] step_limit_mb` in resources.toml)."
            }
            Kind::NoResult => {
                "Repair what keeps the suite from running: the machine it runs on, or the \
                 suite's definition."
            }
        };
        let body = format!(
            "Suite `{suite}` stops the same way in tasks that share no changed file ({tasks}) \
             and at their merge base `{base}`.\n\nReason:\n```\n{reason}\n```\n\n{fix}\n\n\
             Tasks that need the suite wait (wait class `suite-problem`) until this task lands, \
             the limit or the suite's definition changes, or the suite gives a result at the \
             base; they spend no round. This task is not held. If the fix needs the owner (a \
             limit, something to install), ask them once. Canceling this task ends the holds, \
             and the tasks then fail as they did before. The holds end by themselves after \
             {hours} h.\n",
            suite = met.suite,
            tasks = tasks.join(", "),
            base = short(look.base),
            reason = met.reason,
            hours = sp::HOLD_MAX_MS / 3_600_000,
        );
        Some(crate::incident::Filing::urgent(title.clone(), body))
    })
}

/// Wait until `p` ends. `own` is the reason this task's own stop gave, if it had one.
fn wait(look: &Look, p: Problem, own: Option<&str>) -> Held {
    let c = look.c;
    let (d, project, name) = (&c.d, c.project.id.as_str(), look.suite.name.as_str());
    if p.fix == Some(c.task.0) {
        return Held::No;
    }
    c.release_lease();
    let waiting = c.emit(EventKind::WaitStarted {
        task: c.task,
        on: p.text(project),
        class: Some(sp::WAIT_CLASS.into()),
    });
    let end = || {
        if waiting {
            c.emit(EventKind::WaitEnded { task: c.task });
        }
    };
    let check = look.who.check(name);
    loop {
        match check() {
            Stop::Gone => return Held::Gone,
            Stop::Skipped => {
                end();
                return Held::Skipped;
            }
            Stop::No => {}
        }
        std::thread::sleep(d.cfg.base_red_poll);
        let _ = d.fetch_remote(c.project_id);
        sp::sweep(d, c.project_id, project, now_ms());
        let cur = d.current_def(c.project_id);
        if cur.hash != c.def.hash && drops(&cur, &c.step.name, name) {
            end();
            return Held::Changed(cur);
        }
        let now_is = sp::book(d, project).problems.into_iter().find(|x| {
            x.opened_ms == p.opened_ms && x.suite == p.suite && x.kind == p.kind && x.sig == p.sig
        });
        let Some(x) = now_is else {
            end();
            return Held::Released;
        };
        match x.status {
            Status::Open => recheck(look, &x),
            Status::Expired => {
                end();
                return Held::Failed(x.kind.cause(), own.unwrap_or(&x.reason).to_string());
            }
            Status::Released | Status::Dismissed => {
                end();
                // The step is pinned to the old definition: take the new one.
                return if sp::shape(&cur, name) == sp::shape(&c.def, name) {
                    Held::Released
                } else {
                    Held::Changed(cur)
                };
            }
        }
    }
}

/// Run a held suite at the base again when something may have changed: the base moved, or, for a
/// run that gave no result, time passed (a file put back on disk moves nothing).
fn recheck(look: &Look, p: &Problem) {
    let c = look.c;
    let (d, project) = (&c.d, c.project.id.as_str());
    let now = now_ms();
    if now.saturating_sub(p.checked_ms) < RECHECK_MS {
        return;
    }
    let Ok(tip) = git::rev_parse(&c.project.path, &c.project.base_ref()) else {
        return;
    };
    let tip = tip.trim().to_string();
    if p.kind == Kind::Limit && tip == p.base {
        return;
    }
    let same = |x: &Problem| {
        x.opened_ms == p.opened_ms && x.suite == p.suite && x.kind == p.kind && x.sig == p.sig
    };
    // One held task looks; the others see that it did.
    let mine = sp::update(d, project, |b| {
        let x = b.problems.iter_mut().find(|x| same(x))?;
        (x.checked_ms == p.checked_ms).then(|| x.checked_ms = now)
    });
    if mine.is_none() {
        return;
    }
    let still = at_base(look, p.kind, &p.sig, &tip);
    sp::update(d, project, |b| {
        if let Some(x) = b.problems.iter_mut().find(|x| same(x)) {
            match still {
                Some(false) => {
                    x.status = Status::Released;
                    x.why = format!("the suite gives a result at {}", short(&tip));
                    b.stops.retain(|s| s.suite != p.suite);
                }
                Some(true) => x.base = tip.clone(),
                None => {}
            }
        }
    });
}
