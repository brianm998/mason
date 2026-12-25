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

/// The open fix task of a red base: the freeze's, and for a CI freeze the CI watch's filed one.
fn base_fix(d: &Daemon, w: &World, project: &str, ci: bool) -> Option<u64> {
    let freeze = d
        .store
        .freezes()
        .unwrap_or_default()
        .into_iter()
        .find(|f| f.project == project && (f.source == "ci") == ci);
    let mut task = freeze.and_then(|f| f.fix_task).filter(|t| open(w, *t));
    if task.is_none() && ci {
        task = crate::ci_watch::load(d, project)
            .state
            .filed
            .iter()
            .rev()
            .filter_map(|f| f.task)
            .find(|t| open(w, *t));
    }
    task
}

/// The open base-red fix task of a project, whichever way it was filed.
fn base_fix_task(d: &Daemon, w: &World, project: &str) -> Option<u64> {
    base_fix(d, w, project, true).or_else(|| base_fix(d, w, project, false))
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

/// Who is on `p`.
pub fn fix_state(d: &Daemon, w: &World, p: &Problem) -> Fix {
    let (project, last) = key_parts(&p.key);
    // A diagnosis of the problem itself (task 3292) speaks first.
    if let Some(f) = crate::diagproblem::state_of(d, w, &p.key) {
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
        "frozen" | "red_base" => {
            let ci = p.kind == "red_base";
            let mut fix = resolve(&fix_of_task(w, base_fix(d, w, &project, ci)));
            if ci && fix.state == "none" && crate::diagproblem::is_spent(d, &p.key) {
                fix.line = crate::diagproblem::SPENT.into();
            }
            fix
        }
        "release_failed" => {
            let rel = last.parse::<u64>().ok();
            let mut task = rel
                .and_then(|r| crate::releases::fix::fix_task_of(w, r))
                .map(|t| t.id.0);
            if task.is_none() && rel.is_some_and(|r| refused_for_base_red(w, r)) {
                task = base_fix_task(d, w, &project);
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
