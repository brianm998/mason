// SPDX-License-Identifier: GPL-3.0-or-later

//! The health of one project, as the Project view's card shows it (decision 2889).
//!
//! One pure function over facts the daemon already has. The rules run worst first and the
//! first that holds names the line; the level is the worst level that holds. No I/O.

/// How bad it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Ok,
    Warn,
    Error,
}

impl Level {
    /// The wire name: `ok`, `warn` or `error`.
    pub fn name(self) -> &'static str {
        match self {
            Level::Ok => "ok",
            Level::Warn => "warn",
            Level::Error => "error",
        }
    }
}

/// What the daemon knows about one project.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    /// Tasks in `failed`.
    pub failed: u32,
    /// Tasks that are stuck (`needs_attention`).
    pub stuck: u32,
    /// Landing batches that are red now.
    pub red_batches: u32,
    /// The base branch's CI is red.
    pub red_base: bool,
    /// A develop freeze is on, with its reason (empty text when none given).
    pub frozen: Option<String>,
    /// Each train's current release failure, newest first (decision 3656).
    pub releases: Vec<ReleaseFailure>,
    /// Every reason landing is held (`ProjectLanding.holds`).
    pub holds: Vec<String>,
    /// The masond update drain holds landing.
    pub drain_hold: bool,
    /// A testing pause is on.
    pub testing_pause: bool,
    /// The base branch's CI or full run ended with only `warn` test group tests failed.
    pub ci_warn: bool,
    /// Tests known red (debt).
    pub known_red: u32,
    /// Tasks past their typical time (the `slow` flag).
    pub slow: u32,
    /// A release waits on the owner.
    pub release_waits: bool,
    /// The project's name, for the problem keys.
    pub project: String,
    /// The failed tasks: (id, `state_entered_at`). Empty when only the count is known.
    pub failed_tasks: Vec<(u64, u64)>,
    /// The stuck tasks: (id, `state_entered_at`).
    pub stuck_tasks: Vec<(u64, u64)>,
    /// The red landing batches: (batch id, the batch's task ids).
    pub red_batch_ids: Vec<(u64, Vec<u64>)>,
    /// The base commit, or the failing job's signature, of a red base.
    pub base_ref: String,
    /// The develop freeze's id (its start time).
    pub freeze_id: String,
}

/// A release build that failed or could not be confirmed, and stands: no later build is ready
/// and the owner has not discarded it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReleaseFailure {
    /// The build record's id.
    pub build: u64,
    /// A warning, not an error: the end could not be confirmed, or the build has no end and
    /// MASON lost track of it or it runs too long (task 3759).
    pub unconfirmed: bool,
    /// The alert's words and the time.
    pub line: String,
}

impl ReleaseFailure {
    fn open(&self) -> String {
        format!("mason://release/{}", self.build)
    }
}

/// A red job of the base branch, as the CI watch keeps it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RedUnit {
    /// `workflow/job`.
    pub name: String,
    /// The commit its present red began at (empty: red when first seen).
    pub since_sha: String,
    pub since_ms: u64,
    /// The commit of its latest red run.
    pub at_sha: String,
    /// It was last seen in a full run, not a push run.
    pub full: bool,
}

/// What a red base is red from. It stays the same while the same thing is red, so it names the
/// problem across landings (task 3816).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RedCause {
    /// The last part of the problem key: `<commit>.<hash>`, with no `:` or `/`.
    pub id: String,
    /// A full run, not push runs.
    pub full: bool,
    /// The commit the red began at.
    pub sha: String,
    /// The jobs of the first red, each with the commit its red began at.
    pub jobs: Vec<(String, String)>,
    /// The commits of the latest red runs.
    pub runs: Vec<String>,
}

/// Stands for the push runs when they are red and no job says why.
const UNNAMED: &str = "ci";

impl RedCause {
    fn new(full: bool, sha: &str, mut jobs: Vec<(String, String)>, runs: Vec<String>) -> RedCause {
        jobs.sort();
        // FNV-1a: stable across builds, as the key is stored.
        let mut h: u32 = 0x811c_9dc5;
        let kind = if full { "full" } else { "push" };
        for part in std::iter::once(kind).chain(jobs.iter().map(|j| j.0.as_str())) {
            for b in part.bytes().chain([0]) {
                h = (h ^ u32::from(b)).wrapping_mul(0x0100_0193);
            }
        }
        RedCause {
            id: format!("{sha}.{h:08x}"),
            full,
            sha: sha.into(),
            jobs,
            runs,
        }
    }

    /// The cause of a red full run: its workflow and commit.
    pub fn full_run(workflow: &str, sha: &str) -> RedCause {
        let jobs = vec![(workflow.to_string(), String::new())];
        RedCause::new(true, sha, jobs, vec![sha.to_string()])
    }
}

fn shas<'a>(units: impl Iterator<Item = &'a RedUnit>) -> Vec<String> {
    let mut v: Vec<String> = units.map(|u| u.at_sha.clone()).collect();
    v.sort();
    v.dedup();
    v
}

/// The cause of the push runs' red, after a poll: `prev` while a job of the first red is still
/// red, a new one when the push runs (`push_state`) are red for something else, else none.
pub fn push_cause(
    prev: Option<&RedCause>,
    red: &[RedUnit],
    push_state: &str,
    tip: &str,
) -> Option<RedCause> {
    if let Some(p) = prev {
        let still: Vec<&RedUnit> = red
            .iter()
            .filter(|u| {
                p.jobs
                    .iter()
                    .any(|(n, s)| *n == u.name && *s == u.since_sha)
            })
            .collect();
        if !still.is_empty() {
            return Some(RedCause {
                runs: shas(still.into_iter()),
                ..p.clone()
            });
        }
        if p.jobs.iter().all(|j| j.0 == UNNAMED) && push_state != "green" {
            let mut p = p.clone();
            if push_state == "red" {
                p.runs = vec![tip.to_string()];
            }
            return Some(p);
        }
    }
    if push_state != "red" {
        return None;
    }
    let mine: Vec<&RedUnit> = red.iter().filter(|u| !u.full).collect();
    let Some(first) = mine.iter().min_by_key(|u| (u.since_ms, &u.name)) else {
        let jobs = vec![(UNNAMED.to_string(), String::new())];
        return Some(RedCause::new(false, tip, jobs, vec![tip.to_string()]));
    };
    let sha = if first.since_sha.is_empty() {
        &first.at_sha
    } else {
        &first.since_sha
    };
    let jobs = mine
        .iter()
        .map(|u| (u.name.clone(), u.since_sha.clone()))
        .collect();
    Some(RedCause::new(false, sha, jobs, shas(mine.iter().copied())))
}

/// The verdict: level, one sentence naming the worst thing, and where to look.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Health {
    pub level: Level,
    pub line: String,
    pub open: String,
}

/// One red problem of a project: a row of the card with its own fix state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    /// `frozen`, `red_base`, `red_batch`, `failed_task`, `stuck_task` or `release_failed`.
    pub kind: &'static str,
    /// Stable while it is the same problem, new when it is a new one.
    pub key: String,
    pub line: String,
    pub open: String,
    /// The tasks it is about (a task row, a grouped row, or the tasks of a batch).
    pub tasks: Vec<u64>,
}

/// Tasks beyond this many are one grouped row.
const MAX_ROWS: usize = 3;

fn ids(v: &[(u64, u64)]) -> String {
    v.iter()
        .map(|x| x.0.to_string())
        .collect::<Vec<_>>()
        .join(",")
}

/// The rows of a task rule: one each up to [`MAX_ROWS`], else one grouped row.
fn task_rows(
    out: &mut Vec<Problem>,
    f: &Facts,
    list: &[(u64, u64)],
    count: u32,
    (kind, one, many, open): (&'static str, &str, &str, &str),
) {
    let n = (count as usize).max(list.len());
    if n == 0 {
        return;
    }
    if list.len() == n && n <= MAX_ROWS {
        for (id, at) in list {
            out.push(Problem {
                kind,
                key: format!("task:{id}:{at}"),
                line: format!("Task {id} {one}"),
                open: open.into(),
                tasks: vec![*id],
            });
        }
        return;
    }
    out.push(Problem {
        kind,
        key: format!("tasks:{}:{kind}:{}", f.project, ids(list)),
        line: if n == 1 {
            format!("1 task {one}")
        } else {
            many.replace("{n}", &n.to_string())
        },
        open: open.into(),
        tasks: list.iter().map(|x| x.0).collect(),
    });
}

/// Every error-level rule that holds, as its own problem, worst first.
pub fn problems(f: &Facts) -> Vec<Problem> {
    let mut out = vec![];
    if let Some(reason) = &f.frozen {
        let line = if reason.is_empty() {
            "Develop is frozen".to_string()
        } else {
            format!("Develop is frozen: {reason}")
        };
        out.push(Problem {
            kind: "frozen",
            key: format!("freeze:{}:{}", f.project, f.freeze_id),
            line,
            open: "mason://landing".into(),
            tasks: vec![],
        });
    }
    if f.red_base {
        out.push(Problem {
            kind: "red_base",
            key: format!("base:{}:{}", f.project, f.base_ref),
            line: "The base branch is red".into(),
            open: "mason://landing".into(),
            tasks: vec![],
        });
    }
    if f.red_batch_ids.len() as u32 >= f.red_batches && !f.red_batch_ids.is_empty() {
        for (id, tasks) in &f.red_batch_ids {
            out.push(Problem {
                kind: "red_batch",
                key: format!("batch:{}:{id}", f.project),
                line: format!("Landing batch {id} is red"),
                open: "mason://landing".into(),
                tasks: tasks.clone(),
            });
        }
    } else if f.red_batches > 0 {
        out.push(Problem {
            kind: "red_batch",
            key: format!("batches:{}:{}", f.project, f.red_batches),
            line: format!(
                "{} red",
                plural(f.red_batches, "landing batch is", "landing batches are")
            ),
            open: "mason://landing".into(),
            tasks: vec![],
        });
    }
    task_rows(
        &mut out,
        f,
        &f.failed_tasks,
        f.failed,
        (
            "failed_task",
            "failed",
            "{n} tasks failed",
            "mason://section/failed",
        ),
    );
    task_rows(
        &mut out,
        f,
        &f.stuck_tasks,
        f.stuck,
        (
            "stuck_task",
            "is stuck",
            "{n} tasks are stuck",
            "mason://section/needs_attention",
        ),
    );
    for r in f.releases.iter().filter(|r| !r.unconfirmed) {
        out.push(Problem {
            kind: "release_failed",
            key: format!("release:{}:{}", f.project, r.build),
            line: r.line.clone(),
            open: r.open(),
            tasks: vec![],
        });
    }
    out
}

fn plural(n: u32, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

fn h(level: Level, line: String, open: &str) -> Health {
    Health {
        level,
        line,
        open: open.into(),
    }
}

/// The rules, worst first.
///
/// error: failed tasks, stuck tasks, a red landing batch, a red base, a develop freeze, a failed
/// release build. warn: an unconfirmed release build, landing held, the update drain, a testing pause, known-red debt, slow
/// tasks, a release waiting on the owner. Otherwise ok, with an empty line.
pub fn health(f: &Facts) -> Health {
    if let Some(p) = problems(f).into_iter().next() {
        // The first row of a single task is the group's line when several fail.
        let line = match p.kind {
            "failed_task" if f.failed > 1 => {
                format!("{} failed", plural(f.failed, "task", "tasks"))
            }
            "stuck_task" if f.stuck > 1 => {
                format!("{} stuck", plural(f.stuck, "task is", "tasks are"))
            }
            "red_batch" if f.red_batches > 1 => format!(
                "{} red",
                plural(f.red_batches, "landing batch is", "landing batches are")
            ),
            "failed_task" => "1 task failed".into(),
            "stuck_task" => "1 task is stuck".into(),
            "red_batch" => "1 landing batch is red".into(),
            _ => p.line,
        };
        return h(Level::Error, line, &p.open);
    }
    if let Some(r) = f.releases.iter().find(|r| r.unconfirmed) {
        return h(Level::Warn, r.line.clone(), &r.open());
    }
    if let Some(first) = f.holds.first() {
        return h(
            Level::Warn,
            format!("Landing is held: {first}"),
            "mason://landing",
        );
    }
    if f.drain_hold {
        return h(
            Level::Warn,
            "Landing is held for the masond update".into(),
            "mason://landing",
        );
    }
    if f.testing_pause {
        return h(
            Level::Warn,
            "A testing pause is on".into(),
            "mason://landing",
        );
    }
    if f.ci_warn {
        return h(
            Level::Warn,
            "Long tests failed (a warning)".into(),
            "mason://home",
        );
    }
    if f.known_red > 0 {
        return h(
            Level::Warn,
            format!("{} known red", plural(f.known_red, "test is", "tests are")),
            "mason://landing",
        );
    }
    if f.slow > 0 {
        return h(
            Level::Warn,
            format!(
                "{} waiting longer than usual",
                plural(f.slow, "task is", "tasks are")
            ),
            "mason://home",
        );
    }
    if f.release_waits {
        return h(
            Level::Warn,
            "A release waits for you".into(),
            "mason://releases",
        );
    }
    h(Level::Ok, String::new(), "")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(f: impl FnOnce(&mut Facts)) -> Health {
        let mut x = Facts::default();
        f(&mut x);
        health(&x)
    }

    #[test]
    fn nothing_is_ok() {
        let v = with(|_| {});
        assert_eq!(v.level, Level::Ok);
        assert!(v.line.is_empty() && v.open.is_empty());
    }

    #[test]
    fn a_failed_task_is_an_error() {
        let v = with(|f| f.failed = 2);
        assert_eq!(v.level, Level::Error);
        assert_eq!(v.line, "2 tasks failed");
        assert_eq!(v.open, "mason://section/failed");
    }

    #[test]
    fn a_stuck_task_is_an_error() {
        let v = with(|f| f.stuck = 1);
        assert_eq!(v.level, Level::Error);
        assert_eq!(v.line, "1 task is stuck");
    }

    #[test]
    fn a_red_landing_batch_is_an_error() {
        let v = with(|f| f.red_batches = 1);
        assert_eq!(v.level, Level::Error);
        assert!(v.line.contains("landing batch is red"), "{}", v.line);
        assert_eq!(v.open, "mason://landing");
    }

    #[test]
    fn a_red_base_and_a_freeze_are_errors() {
        assert_eq!(with(|f| f.red_base = true).level, Level::Error);
        let v = with(|f| f.frozen = Some("CI red".into()));
        assert_eq!(v.level, Level::Error);
        assert_eq!(v.line, "Develop is frozen: CI red");
    }

    fn release(build: u64, unconfirmed: bool) -> ReleaseFailure {
        ReleaseFailure {
            build,
            unconfirmed,
            line: format!("app 1.0 build {build}"),
        }
    }

    #[test]
    fn a_failed_release_is_an_error_that_names_and_opens_the_build() {
        let v = with(|f| f.releases = vec![release(31, false)]);
        assert_eq!(v.level, Level::Error);
        assert_eq!(v.line, "app 1.0 build 31");
        assert_eq!(v.open, "mason://release/31");
    }

    #[test]
    fn an_unconfirmed_release_is_a_warning_and_no_problem_row() {
        let f = Facts {
            releases: vec![release(7, true)],
            holds: vec!["paused".into()],
            ..Facts::default()
        };
        let v = health(&f);
        assert_eq!(v.level, Level::Warn);
        assert_eq!(v.line, "app 1.0 build 7");
        assert_eq!(v.open, "mason://release/7");
        assert!(problems(&f).is_empty());
    }

    #[test]
    fn a_testing_pause_is_a_warning() {
        let v = with(|f| f.testing_pause = true);
        assert_eq!(v.level, Level::Warn);
        assert!(v.line.contains("testing pause"));
    }

    #[test]
    fn a_held_landing_is_a_warning_naming_the_hold() {
        let v = with(|f| f.holds = vec!["paused".into(), "batch cap".into()]);
        assert_eq!(v.level, Level::Warn);
        assert_eq!(v.line, "Landing is held: paused");
    }

    #[test]
    fn debt_slow_tasks_and_a_waiting_release_warn() {
        assert_eq!(with(|f| f.known_red = 3).level, Level::Warn);
        assert_eq!(with(|f| f.slow = 1).level, Level::Warn);
        assert_eq!(with(|f| f.release_waits = true).level, Level::Warn);
        assert_eq!(with(|f| f.drain_hold = true).level, Level::Warn);
    }

    #[test]
    fn the_worst_rule_wins_and_the_line_names_it() {
        let v = with(|f| {
            f.failed = 1;
            f.testing_pause = true;
            f.holds = vec!["paused".into()];
            f.slow = 4;
        });
        assert_eq!(v.level, Level::Error);
        assert_eq!(v.line, "1 task failed");
        let v = with(|f| {
            f.frozen = Some(String::new());
            f.failed = 1;
        });
        assert_eq!(v.line, "Develop is frozen");
    }

    fn red(f: &mut Facts) {
        f.project = "p".into();
        f.frozen = Some("CI red".into());
        f.freeze_id = "77".into();
        f.red_base = true;
        f.base_ref = "abc1234".into();
        f.red_batches = 1;
        f.red_batch_ids = vec![(9, vec![4, 5])];
        f.failed = 1;
        f.failed_tasks = vec![(12, 100)];
        f.stuck = 1;
        f.stuck_tasks = vec![(13, 200)];
        f.releases = vec![release(31, false)];
    }

    #[test]
    fn every_error_rule_is_its_own_problem() {
        let mut f = Facts::default();
        red(&mut f);
        let p = problems(&f);
        let kinds: Vec<&str> = p.iter().map(|x| x.kind).collect();
        assert_eq!(
            kinds,
            [
                "frozen",
                "red_base",
                "red_batch",
                "failed_task",
                "stuck_task",
                "release_failed"
            ]
        );
        assert_eq!(p[2].tasks, vec![4, 5]);
        assert_eq!(p[5].line, "app 1.0 build 31");
        assert_eq!(p[3].line, "Task 12 failed");
        assert!(problems(&Facts::default()).is_empty());
        // Warn rules are not problems.
        let w = Facts {
            testing_pause: true,
            slow: 2,
            ..Facts::default()
        };
        assert!(problems(&w).is_empty());
    }

    #[test]
    fn problem_keys_change_with_a_new_build_and_stay_for_the_same_one() {
        let mut f = Facts::default();
        red(&mut f);
        let a = problems(&f);
        assert_eq!(problems(&f), a);
        let keys: Vec<&str> = a.iter().map(|x| x.key.as_str()).collect();
        assert_eq!(
            keys,
            [
                "freeze:p:77",
                "base:p:abc1234",
                "batch:p:9",
                "task:12:100",
                "task:13:200",
                "release:p:31"
            ]
        );
        let mut g = f.clone();
        g.releases = vec![release(32, false)];
        g.base_ref = "def5678".into();
        g.failed_tasks = vec![(12, 150)];
        let b = problems(&g);
        for i in [1, 3, 5] {
            assert_ne!(a[i].key, b[i].key, "{}", a[i].kind);
        }
        for i in [0, 2, 4] {
            assert_eq!(a[i].key, b[i].key, "{}", a[i].kind);
        }
        // A base that stays red over two commits is one problem, a job added or not.
        let unit = |name: &str, since: &str, at: &str| RedUnit {
            name: name.into(),
            since_sha: since.into(),
            at_sha: at.into(),
            ..RedUnit::default()
        };
        let key = |c: &RedCause| {
            let mut f = f.clone();
            f.base_ref = c.id.clone();
            problems(&f)[1].key.clone()
        };
        let first = push_cause(None, &[unit("ci/a", "c1", "c1")], "red", "c1").unwrap();
        let two = [unit("ci/a", "c1", "c2"), unit("ci/b", "c2", "c2")];
        let second = push_cause(Some(&first), &two, "red", "c2").unwrap();
        assert_eq!(key(&first), key(&second));
        assert_eq!(second.runs, ["c2"]);
        // While the next commit's runs go on, it stays; after a green, a red is a new one.
        assert_eq!(
            push_cause(Some(&second), &two, "running", "c3"),
            Some(second.clone())
        );
        assert_eq!(push_cause(Some(&second), &[], "green", "c3"), None);
        let again = push_cause(None, &[unit("ci/a", "c4", "c4")], "red", "c4").unwrap();
        assert_ne!(key(&first), key(&again));
        assert!(!again.id.contains([':', '/']), "{}", again.id);
    }

    #[test]
    fn more_than_three_failed_tasks_group_into_one_row() {
        let mut f = Facts {
            project: "p".into(),
            failed: 3,
            failed_tasks: vec![(1, 1), (2, 2), (3, 3)],
            ..Facts::default()
        };
        assert_eq!(problems(&f).len(), 3);
        f.failed = 4;
        f.failed_tasks.push((4, 4));
        let p = problems(&f);
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].line, "4 tasks failed");
        assert_eq!(p[0].key, "tasks:p:failed_task:1,2,3,4");
        assert_eq!(p[0].tasks, vec![1, 2, 3, 4]);
    }

    #[test]
    fn health_line_is_the_first_problem() {
        let mut f = Facts::default();
        red(&mut f);
        let first = problems(&f).remove(0);
        let v = health(&f);
        assert_eq!(v.line, first.line);
        assert_eq!(v.open, first.open);
        f.frozen = None;
        let first = problems(&f).remove(0);
        assert_eq!(health(&f).line, first.line);
        assert_eq!(first.kind, "red_base");
    }
}
