// SPDX-License-Identifier: GPL-3.0-or-later

//! Who is on each red problem of a project card (task 3290).
//!
//! `mason_core::project_health::problems` lists the red rows; [`fix_state`] is the one place that
//! reads the machinery that already looks at them (a running diagnosis, a card that waits, the CI
//! watch's and the release-fix loop's tasks, the recovery rows) and says, per row, whether
//! nobody is on it (`none`: the Fix button), an agent is working (`diagnosing`), a proposal waits
//! for the owner (`ready`) or a fix is under way (`fixing`). What is read is gathered into a
//! [`Seen`]; [`resolve`] is the pure ladder over it.

use crate::daemon::Daemon;
use mason_core::project_health::Problem;
use mason_core::{State, Task};
use mason_engine::World;
use serde_json::Value;
use std::collections::BTreeMap;

/// The fix state of one problem.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Fix {
    /// `none`, `diagnosing`, `ready` or `fixing`.
    pub state: &'static str,
    pub line: String,
    pub diagnosis: u64,
    pub task: u64,
    pub started_ms: u64,
}

/// What the machinery says about one problem (or one task of it).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Seen {
    /// A session runs now: (started ms, model and effort).
    pub running: Option<(u64, String)>,
    /// A card waits for the owner: (diagnosis id, the card's question).
    pub card: Option<(u64, String)>,
    /// An open task is the fix.
    pub fix_task: Option<u64>,
    /// A repair session runs.
    pub repairing: bool,
    /// An automatic retry is coming, with the recovery row's words.
    pub retry: Option<String>,
}

/// The ladder: a running session, then a waiting card, then a fix, then nobody.
pub fn resolve(s: &Seen) -> Fix {
    if let Some((started, on)) = &s.running {
        let line = if on.is_empty() {
            "An agent is diagnosing it".to_string()
        } else {
            format!("An agent is diagnosing it on {on}")
        };
        return Fix {
            state: "diagnosing",
            line,
            started_ms: *started,
            ..Fix::default()
        };
    }
    if let Some((id, ask)) = &s.card {
        return Fix {
            state: "ready",
            line: ask.clone(),
            diagnosis: *id,
            ..Fix::default()
        };
    }
    if let Some(t) = s.fix_task {
        return Fix {
            state: "fixing",
            line: format!("Task {t} is the fix"),
            task: t,
            ..Fix::default()
        };
    }
    if s.repairing {
        return Fix {
            state: "fixing",
            line: "A repair is in progress".into(),
            ..Fix::default()
        };
    }
    if let Some(why) = &s.retry {
        return Fix {
            state: "fixing",
            line: why.clone(),
            ..Fix::default()
        };
    }
    Fix {
        state: "none",
        ..Fix::default()
    }
}

/// Several tasks under one row: nobody on it while any task has nobody; else the first's.
fn resolve_all(all: &[Seen]) -> Fix {
    let fixes: Vec<Fix> = all.iter().map(resolve).collect();
    if fixes.iter().any(|f| f.state == "none") {
        return Fix {
            state: "none",
            ..Fix::default()
        };
    }
    fixes.into_iter().next().unwrap_or(Fix {
        state: "none",
        ..Fix::default()
    })
}

fn open(w: &World, id: u64) -> bool {
    w.tasks
        .get(&mason_core::TaskId(id))
        .is_some_and(|t| !t.state.is_terminal() && t.state != State::Failed)
}

/// What the machinery says about one task.
fn seen_task(d: &Daemon, w: &World, t: &Task) -> Seen {
    let id = t.id.0;
    let mut s = Seen {
        running: crate::diagnose::running(d, id),
        ..Seen::default()
    };
    let rows = d.store.diagnoses(Some(id)).unwrap_or_default();
    s.card = crate::diagnose::pending_in(&rows, t)
        .cloned()
        .or_else(|| crate::diagcause::open_card_of(d, t))
        .and_then(|r| {
            let ask = crate::diagnose::row_card(&r)?.0.ask;
            Some((r.id, ask))
        });
    s.fix_task = t.blockers.iter().map(|b| b.0).find(|b| open(w, *b));
    s.repairing = crate::recovery::repairing(d, id);
    let last = d
        .store
        .recoveries(Some(id))
        .unwrap_or_default()
        .into_iter()
        .rfind(|r| r.failed_at == t.state_entered_at.0);
    if let Some(r) = last {
        match r.decision.as_str() {
            "waiting" if r.why.contains("auto-retry") || r.why.contains("automatic retry") => {
                s.retry = Some(r.why);
            }
            "attached" if s.running.is_none() => s.running = Some((r.at_ms, String::new())),
            "card" if s.card.is_none() => s.card = Some((0, r.why)),
            _ => {}
        }
    }
    s
}

/// The project name and the id a `base:`, `freeze:` or `release:` key ends in.
fn key_parts(key: &str) -> (String, String) {
    let mut it = key.splitn(2, ':');
    it.next();
    let rest = it.next().unwrap_or("");
    match rest.rsplit_once(':') {
        Some((p, last)) => (p.to_string(), last.to_string()),
        None => (rest.to_string(), String::new()),
    }
}

fn fix_of_task(w: &World, task: Option<u64>) -> Seen {
    Seen {
        fix_task: task.filter(|t| open(w, *t)),
        ..Seen::default()
    }
}

/// The open fix task of a freeze that no red base caused.
fn freeze_fix(d: &Daemon, w: &World, project: &str) -> Option<u64> {
    d.store
        .freezes()
        .unwrap_or_default()
        .into_iter()
        .find(|f| f.project == project && f.source != "ci")
        .and_then(|f| f.fix_task)
        .filter(|t| open(w, *t))
}

/// Who is on a red base of one project (task 3817).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BaseWork {
    /// The open fix tasks, lowest first.
    pub open: Vec<u64>,
    /// Fix tasks of this red that have landed, and all of them (landed, open and failed).
    pub landed: usize,
    pub total: usize,
    /// MASON filed every open one by itself.
    pub by_mason: bool,
    /// Fix tasks that failed or wait for the owner; each has its own alert.
    pub stopped: Vec<u64>,
    /// The failed ones among them.
    pub failed: Vec<u64>,
    /// An automatic rerun of the red jobs, when one goes on.
    pub rerun: Option<String>,
}

impl BaseWork {
    /// What the card says while somebody is on it; empty when nobody is.
    pub fn line(&self) -> String {
        let names = match self.open.as_slice() {
            [] => return self.rerun.clone().unwrap_or_default(),
            [a] => format!("#{a}"),
            [a, b] => format!("#{a} and #{b}"),
            [a, b, rest @ ..] => format!("#{a}, #{b} and {} more", rest.len()),
        };
        let mut s = format!("Fixing: {names}");
        if self.total > 1 {
            s.push_str(&format!(" ({} of {} landed)", self.landed, self.total));
        }
        if self.by_mason {
            s.push_str(", filed by MASON");
        }
        s
    }
}

/// Whether the diagnosis row's answer was MASON's own and filed tasks.
fn mason_filed(a: &Value) -> bool {
    let chosen = a["answered"]["option"].as_str();
    a["answered"]["by"] == "mason"
        && a["options"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|o| o["label"].as_str() == chosen)
            .flat_map(|o| {
                o["actions"]
                    .as_array()
                    .cloned()
                    .unwrap_or_else(|| vec![o.clone()])
            })
            .any(|x| x["action"] == "fix" || x["action"] == "file_task")
}

/// The fix tasks of the red base of `project`, from every way one is filed: a red freeze, the CI
/// watch, the red full test's schedule and the cards of the problem `key` (of its other keys, the
/// open ones), with a rerun that goes on.
pub fn base_work(d: &Daemon, w: &World, project: &str, key: &str) -> BaseWork {
    // Each task, and whether MASON filed it by itself.
    let mut found: BTreeMap<u64, bool> = BTreeMap::new();
    let unlanded = |t: &u64| {
        w.tasks
            .get(&mason_core::TaskId(*t))
            .is_some_and(|t| !t.state.is_terminal())
    };
    for f in d.store.freezes().unwrap_or_default() {
        if f.project == project && crate::diagproblem::RED_FREEZES.contains(&f.source.as_str()) {
            found.extend(f.fix_task.map(|t| (t, true)));
        }
    }
    let saved = crate::ci_watch::load(d, project);
    // The watch's list outlives a red: only what has not ended is this one's.
    for t in saved
        .state
        .filed
        .iter()
        .filter_map(|f| f.task)
        .filter(unlanded)
    {
        found.insert(t, true);
    }
    for t in crate::ci_schedule::red_run_fixes(d, project) {
        found.insert(t, true);
    }
    for r in d.store.diagnoses(Some(0)).unwrap_or_default() {
        let a: Value = serde_json::from_str(&r.args).unwrap_or_default();
        let Some(k) = crate::diagproblem::key_of_row(&r) else {
            continue;
        };
        if a["project"].as_str() != Some(project)
            || !(a["red_base"] == true || crate::diagproblem::is_red_base(d, &k))
        {
            continue;
        }
        let by_mason = mason_filed(&a);
        for t in a["fixed"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_u64)
        {
            if k == key || unlanded(&t) {
                found.entry(t).or_insert(by_mason);
            }
        }
    }
    let mut out = BaseWork {
        by_mason: true,
        ..BaseWork::default()
    };
    for (id, mason) in found {
        let Some(t) = w.tasks.get(&mason_core::TaskId(id)) else {
            continue;
        };
        match t.state {
            State::Landed => out.landed += 1,
            State::Failed => {
                out.failed.push(id);
                out.stopped.push(id);
            }
            State::Canceled | State::Deferred => continue,
            state => {
                if matches!(state, State::NeedsAttention | State::Proposed)
                    && crate::deferred::card_wait(d, t).is_none()
                {
                    out.stopped.push(id);
                }
                out.open.push(id);
                out.by_mason &= mason;
            }
        }
        out.total += 1;
    }
    out.by_mason &= !out.open.is_empty();
    out.rerun = rerun_line(d, project, &saved);
    out
}

/// `Rerunning <job>`: the failed jobs of a followed full run, or a run whose jobs never got a
/// runner, that MASON asked to run again.
fn rerun_line(d: &Daemon, project: &str, saved: &crate::ci_watch::Saved) -> Option<String> {
    let mut jobs = crate::ci_schedule::rerunning_jobs(d, project);
    if saved.card.as_ref().is_some_and(|c| c.state == "rerunning") {
        jobs.extend(
            saved
                .reruns
                .iter()
                .filter(|r| !r.given_up && !r.refused)
                .map(|r| r.job.clone()),
        );
    }
    match jobs.as_slice() {
        [] => None,
        [one] => Some(format!("Rerunning {one}")),
        [one, rest @ ..] => Some(format!("Rerunning {one} and {} more", rest.len())),
    }
}

/// The build was refused by the gate only because the base is red.
pub fn is_base_red_refusal(r: &mason_core::BuildRecord) -> bool {
    crate::releases::alerts::class_of(r).is_some_and(|c| c.name() == "gate-refused")
        && r.errors
            .iter()
            .chain(r.steps.iter().map(|s| &s.reason))
            .any(|e| e.contains("the base branch is red"))
}

/// `release` is the build record's id, as the problem's key carries it.
fn refused_for_base_red(w: &World, release: u64) -> bool {
    w.releases
        .get(&mason_core::ReleaseId(release))
        .is_some_and(is_base_red_refusal)
}

/// The words for a failed build that is being run again, or has a later build running.
fn rebuilding(w: &World, release: u64) -> Option<String> {
    let failed = w.releases.get(&mason_core::ReleaseId(release))?;
    let open = w.releases.values().find(|r| {
        r.project == failed.project
            && r.train == failed.train
            && r.build >= failed.build
            && !r.finished()
    })?;
    Some(format!("Build {} is running", open.build))
}

/// Words for a red batch whose own cause search has not ended, from its recorded steps.
pub fn search_line(entries: &[mason_core::landing_step::Entry]) -> Option<String> {
    use mason_core::landing_step::{current, place, steps_view, StepId};
    let cur = current(entries)?;
    if !(matches!(cur.step, StepId::FindingCause | StepId::Fixing) || cur.step.is_check()) {
        return None;
    }
    let views = steps_view(entries);
    let (k, n) = place(&views, cur.step)?;
    Some(format!("the batch is finding the cause (rung {k} of {n})"))
}

fn batch_search_line(d: &Daemon, batch: u64) -> Option<String> {
    let rows = d.store.batch_steps(batch).unwrap_or_default();
    search_line(&crate::landing::step_entries(&rows))
}

/// The ladder of a red base: a session or a waiting card, then the fix tasks or a rerun, then
/// nobody (and why, when there is something to say).
fn red_base_state(d: &Daemon, w: &World, project: &str, key: &str, own: Option<Fix>) -> Fix {
    let diagnosis = match own {
        Some(f) if f.state != "fixing" => return f,
        own => own.map_or(0, |f| f.diagnosis),
    };
    let work = base_work(d, w, project, key);
    if !work.open.is_empty() || work.rerun.is_some() {
        return Fix {
            state: "fixing",
            line: work.line(),
            task: work.open.first().copied().unwrap_or(0),
            diagnosis,
            ..Fix::default()
        };
    }
    let line = if crate::diagproblem::is_spent(d, key) {
        crate::diagproblem::SPENT.to_string()
    } else {
        work.failed
            .first()
            .map_or_else(String::new, |t| format!("#{t}, the fix, failed"))
    };
    Fix {
        state: "none",
        line,
        ..Fix::default()
    }
}

/// Who is on `p`.
pub fn fix_state(d: &Daemon, w: &World, p: &Problem) -> Fix {
    let (project, last) = key_parts(&p.key);
    // A diagnosis of the problem itself (task 3292) speaks first.
    let own = crate::diagproblem::state_of(d, w, &p.key);
    if p.kind == "red_base" || (p.kind == "frozen" && crate::diagproblem::is_red_base(d, &p.key)) {
        return red_base_state(d, w, &project, &p.key, own);
    }
    if let Some(f) = own {
        return f;
    }
    match p.kind {
        "failed_task" | "stuck_task" | "red_batch" => {
            let seen: Vec<Seen> = p
                .tasks
                .iter()
                .filter_map(|id| w.tasks.get(&mason_core::TaskId(*id)))
                .map(|t| seen_task(d, w, t))
                .collect();
            if p.kind == "red_batch" {
                // The batch's own cause search counts as someone on it (task 3435).
                if let Some(line) = last
                    .parse::<u64>()
                    .ok()
                    .and_then(|b| batch_search_line(d, b))
                {
                    return Fix {
                        state: "fixing",
                        line,
                        ..Fix::default()
                    };
                }
                // Any task of the batch that someone looks at speaks for the batch.
                return seen
                    .iter()
                    .map(resolve)
                    .find(|f| f.state != "none")
                    .unwrap_or(Fix {
                        state: "none",
                        ..Fix::default()
                    });
            }
            resolve_all(&seen)
        }
        "frozen" => resolve(&fix_of_task(w, freeze_fix(d, w, &project))),
        "red_base" => resolve(&Seen::default()),
        "release_failed" => {
            let rel = last.parse::<u64>().ok();
            let mut task = rel
                .and_then(|r| crate::releases::fix::fix_task_of(w, r))
                .map(|t| t.id.0);
            if task.is_none() && rel.is_some_and(|r| refused_for_base_red(w, r)) {
                task = base_work(d, w, &project, "")
                    .open
                    .first()
                    .copied()
                    .or_else(|| freeze_fix(d, w, &project));
            }
            resolve(&Seen {
                retry: rel.and_then(|r| rebuilding(w, r)),
                ..fix_of_task(w, task)
            })
        }
        _ => resolve(&Seen::default()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn running_diagnosis_reads_diagnosing() {
        let f = resolve(&Seen {
            running: Some((1234, "opus high".into())),
            // A running session outranks a card of an earlier look.
            card: Some((3, "Which?".into())),
            ..Seen::default()
        });
        assert_eq!(f.state, "diagnosing");
        assert_eq!(f.started_ms, 1234);
        assert!(f.line.contains("opus high"), "{}", f.line);
    }

    #[test]
    fn pending_card_reads_ready() {
        let f = resolve(&Seen {
            card: Some((7, "Retry the build?".into())),
            ..Seen::default()
        });
        assert_eq!((f.state, f.diagnosis), ("ready", 7));
        assert_eq!(f.line, "Retry the build?");
    }

    #[test]
    fn ci_fix_task_reads_fixing() {
        let f = resolve(&Seen {
            fix_task: Some(42),
            ..Seen::default()
        });
        assert_eq!((f.state, f.task), ("fixing", 42));
        let f = resolve(&Seen {
            repairing: true,
            ..Seen::default()
        });
        assert_eq!(f.state, "fixing");
    }

    #[test]
    fn recovery_waiting_reads_fixing() {
        let f = resolve(&Seen {
            retry: Some("waiting: auto-retry at 12:00".into()),
            ..Seen::default()
        });
        assert_eq!(f.state, "fixing");
        assert!(f.line.contains("auto-retry"));
    }

    #[test]
    fn nobody_on_it_reads_none() {
        let f = resolve(&Seen::default());
        assert_eq!(f.state, "none");
        assert!(f.line.is_empty() && f.task == 0 && f.diagnosis == 0);
        // A group with one task nobody is on is none.
        let g = resolve_all(&[
            Seen {
                fix_task: Some(1),
                ..Seen::default()
            },
            Seen::default(),
        ]);
        assert_eq!(g.state, "none");
        let (p, id) = key_parts("release:app:31");
        assert_eq!((p.as_str(), id.as_str()), ("app", "31"));
    }
}
