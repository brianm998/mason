// SPDX-License-Identifier: GPL-3.0-or-later

//! The CI jobs a landing batch found red for a task (decision 1329). The batch's CI runs jobs
//! the project's suites do not, so a send-back for `red in batch #N: <job>` used to be proved
//! only by the next landing. Now the jobs are kept in the task's directory, the task's next test
//! step runs them on GitHub (the project's CI, for the task's own commit) and is red while any
//! is, and the agent's `run_check` can run them by name.
//!
//! A later landing that is red for something else, or green, replaces or removes the file, and
//! so does a green proof: a job is never carried past the round that proved it.

use crate::config::ProjectCfg;
use crate::daemon::{now_ms, Daemon};
use mason_adapter_api::service::JobVerdict;
use mason_core::TaskId;
use mason_landing::git;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The file in a task's directory, one job name per line.
pub const FILE: &str = "batch-ci-red.txt";

/// Failed lookups in a row that end a wait.
const ERRORS_IN_A_ROW: u32 = 5;

/// The jobs the task's last send-back was for; none when it was not for a CI job.
pub fn owed(dir: &Path) -> Vec<String> {
    std::fs::read_to_string(dir.join(FILE))
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(String::from)
        .collect()
}

/// Remember `jobs` as owed, or, with none, forget what was.
pub fn record(dir: &Path, jobs: &[String]) {
    if jobs.is_empty() {
        let _ = std::fs::remove_file(dir.join(FILE));
    } else {
        let _ = std::fs::create_dir_all(dir);
        let _ = std::fs::write(dir.join(FILE), format!("{}\n", jobs.join("\n")));
    }
}

/// The suites and tests a landing round was red in, as the rows the test step reads: every
/// failed suite with the tests of it that failed (none when the red named no test: the suite
/// then runs whole). Suites and tests only; sorted by suite.
pub fn landing_reds(
    failed: &BTreeSet<String>,
    failing: &BTreeMap<String, Vec<String>>,
) -> Vec<(String, Vec<String>)> {
    let suites: BTreeSet<&String> = failed.iter().chain(failing.keys()).collect();
    suites
        .into_iter()
        .map(|s| (s.clone(), failing.get(s).cloned().unwrap_or_default()))
        .collect()
}

/// Landing sends `task` back for a red (not a conflict, not a reviewer's request): keep the red
/// set `R` for the task's next test step. The step runs its own narrowed pick plus these tests
/// (the store's red-since-green rows, which the narrowing already carries, #1289), so the task
/// cannot come back with the same red. The rows go when the next test step is green, and with
/// the task when it lands or is canceled. `failed` and `failing` are the round's
/// `OverRun::failed` and `OverRun::failing`.
pub fn record_landing_red(
    d: &Daemon,
    task: TaskId,
    failed: &BTreeSet<String>,
    failing: &BTreeMap<String, Vec<String>>,
) {
    for (suite, tests) in landing_reds(failed, failing) {
        if let Err(e) = d.store.put_task_step_red(task.0, &suite, &tests) {
            tracing::warn!(task = task.0, %suite, "the landing red could not be kept: {e}");
        }
    }
}

/// Select every suite the task has a recorded red in, whatever the impact map says about its
/// change: a red suite has to run again to come back green. The test step calls it on its plan.
pub fn force_red_suites(sels: &mut [crate::suites::Sel], reds: &[(String, Vec<String>)]) {
    for s in sels.iter_mut().filter(|s| !s.selected) {
        if reds.iter().any(|(r, _)| *r == s.suite.name) {
            s.selected = true;
            s.why = "it was red when the task was last sent back".into();
        }
    }
}

/// What running the jobs said.
#[derive(Debug, PartialEq, Eq)]
pub enum Proof {
    Green(String),
    Red(String),
    /// No answer (no remote, the CI unreachable, a timeout): the jobs proved nothing.
    Unknown(String),
}

/// Run the CI's `jobs` for the commit at `wt`'s HEAD: push it under a `mason/ci/` name, start the
/// project's CI on it, wait until the jobs have an answer, cancel what is left and delete the
/// name. `say` is told what is being waited for. The whole CI workflow starts, as it does for a
/// landing; only the named jobs decide. While it waits, the CI run is an open remote run of the
/// task, of `kind` (`test_step` or `check`), so the wait is not taken for silence (#4417).
pub fn prove(
    d: &Arc<Daemon>,
    p: &ProjectCfg,
    wt: &Path,
    task: TaskId,
    jobs: &[String],
    kind: &str,
    say: &dyn Fn(&str),
) -> Proof {
    let (ci, cfg) = match crate::services::ci(p) {
        Ok(Some(c)) => c,
        Ok(None) => return Proof::Unknown("the project has no [ci] section any more".into()),
        Err(e) => return Proof::Unknown(e),
    };
    let Some(remote) = p.remote.clone() else {
        return Proof::Unknown("the project has no remote to run CI on".into());
    };
    let sha = match git::rev_parse(wt, "HEAD") {
        Ok(s) => s,
        Err(e) => return Proof::Unknown(e.to_string()),
    };
    let name = format!("mason/ci/{}-t{}-{}", p.id, task.0, now_ms());
    let ref_id = d.store.add_ref(0, &p.id, "ci", &name, None, now_ms()).ok();
    let finish = |run: &str| {
        let _ = ci.cancel(run, &name);
        if git::run(wt, &["push", "--porcelain", &remote, "--delete", &name]).is_ok() {
            if let Some(id) = ref_id {
                let _ = d.store.remove_ref(id);
            }
        }
    };
    if let Err(e) = git::run(
        wt,
        &[
            "push",
            "--porcelain",
            &remote,
            &format!("{sha}:refs/heads/{name}"),
        ],
    ) {
        finish("");
        return Proof::Unknown(format!("could not push {name}: {e}"));
    }
    say(&format!("waiting for CI on {name}: {}", jobs.join(", ")));
    let run = match ci.trigger(&name, &sha) {
        Ok(r) => r,
        Err(e) => {
            finish("");
            return Proof::Unknown(format!("CI could not be started on {name}: {}", e.detail));
        }
    };
    let mut open = OpenRun::new(d, p, task, jobs, kind, cfg.timeout_s);
    let started = Instant::now();
    let poll = Duration::from_secs(cfg.poll_s.max(1));
    let limit = Duration::from_secs(cfg.timeout_s);
    let mut errors = 0;
    let out = loop {
        let verdict = ci.job_verdict(&run, &name, jobs);
        // Only an answer keeps the wait alive: a poll loop that gets none is still found.
        match &verdict {
            Ok(_) => open.polled(),
            Err(e) => crate::remote_runs::poll_failed(&open.record, &e.detail, now_ms()),
        }
        match verdict {
            Ok(JobVerdict::Green) => {
                break Proof::Green(format!("CI on {name}: {} green", jobs.join(", ")))
            }
            Ok(JobVerdict::Red(red)) => {
                break Proof::Red(format!(
                    "CI on {name}: {} red (the job you were sent back for)",
                    red.join(", ")
                ))
            }
            Ok(JobVerdict::Pending) => errors = 0,
            Err(e) => {
                errors += 1;
                if errors >= ERRORS_IN_A_ROW {
                    break Proof::Unknown(format!("CI on {name} did not answer: {}", e.detail));
                }
            }
        }
        if started.elapsed() >= limit {
            break Proof::Unknown(format!(
                "CI on {name} gave no answer for the jobs in {} s",
                cfg.timeout_s
            ));
        }
        std::thread::sleep(poll);
    };
    open.outcome = match out {
        Proof::Green(_) => Some("green"),
        Proof::Red(_) => Some("red"),
        Proof::Unknown(_) => None,
    };
    finish(&run);
    out
}

/// The CI run of a proof in [`crate::remote_runs`], finished when dropped. It has no record file:
/// `record` only names the entry to its polls.
struct OpenRun {
    hosts: PathBuf,
    id: String,
    record: PathBuf,
    /// When CI took the run: its limit (`[ci] timeout_s`) counts from here.
    since_ms: u64,
    outcome: Option<&'static str>,
}

impl OpenRun {
    fn new(
        d: &Daemon,
        p: &ProjectCfg,
        task: TaskId,
        jobs: &[String],
        kind: &str,
        timeout_s: u64,
    ) -> Self {
        let since_ms = now_ms();
        let hosts = d.cfg.hosts_dir();
        let id = format!("ci-{}-t{}-{since_ms}", p.id, task.0);
        let record = d.task_dir(task).join(format!("{id}.ci-proof"));
        crate::remote_runs::started(
            &hosts,
            &id,
            &format!("task {}", task.0),
            kind,
            &jobs.join(", "),
            "GitHub CI",
            1,
            &record,
            timeout_s.saturating_mul(1000),
        );
        OpenRun {
            hosts,
            id,
            record,
            since_ms,
            outcome: None,
        }
    }

    /// A poll got an answer.
    fn polled(&mut self) {
        crate::remote_runs::polled(&self.record, Some(self.since_ms), now_ms());
    }
}

impl Drop for OpenRun {
    fn drop(&mut self) {
        crate::remote_runs::finished(&self.hosts, &self.id, self.outcome);
    }
}

/// The test step's part of it: when the task was sent back for CI jobs, run them on its commit.
/// Red sends the task to develop, no answer fails the step (either way the step has concluded and
/// this says `false`); green removes the jobs from what is owed, adds a note, and says `true`.
/// Does nothing, and says `true`, when no job is owed.
pub(crate) fn gate(c: &crate::jobs::Ctx, notes: &mut Vec<String>) -> bool {
    use mason_definition::graph::Outcome;
    let owed = owed(&c.task_dir());
    if owed.is_empty() {
        return true;
    }
    // Nothing local is used while GitHub runs: give the step's slots back.
    drop(c.lease.lock().unwrap_or_else(|e| e.into_inner()).take());
    let say = |t: &str| c.d.progress_message(c.run, t);
    match prove(
        &c.d,
        &c.project,
        &c.wt,
        c.task,
        &owed,
        "test_step",
        &say,
    ) {
        Proof::Green(note) => {
            record(&c.task_dir(), &[]);
            notes.push(note);
            true
        }
        Proof::Red(note) => {
            let reason = format!("CI job red: {}", owed.join(", "));
            let _ = c.d.store.set_closing(
                c.task.0,
                mason_testing::Closing::Unverified.name(),
                &note,
                now_ms(),
            );
            let feedback = format!(
                "The landing batch sent you back because {} was red in its CI. Run on your \
                 branch alone, it is still red.\n{note}\nYour `run_check` can run the job by \
                 name to prove a fix before you submit.",
                owed.join(", ")
            );
            c.conclude(Outcome::Red, reason, Some(feedback));
            false
        }
        Proof::Unknown(why) => {
            c.fail(format!(
                "the CI jobs {} gave no answer: {why}",
                owed.join(", ")
            ));
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jobs_are_kept_one_per_line_and_forgotten_when_none() {
        let dir = std::env::temp_dir().join(format!("batch-jobs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(owed(&dir).is_empty());
        record(&dir, &["trd media".into(), "lint".into()]);
        assert_eq!(
            owed(&dir),
            vec!["trd media".to_string(), "lint".to_string()]
        );
        record(&dir, &["other".into()]);
        assert_eq!(owed(&dir), vec!["other".to_string()]);
        record(&dir, &[]);
        assert!(owed(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_landing_red_keeps_each_failed_suite_with_the_tests_that_named_it() {
        let failed: BTreeSet<String> = ["cargo".to_string(), "exit".to_string()].into();
        let failing: BTreeMap<String, Vec<String>> =
            [("cargo".to_string(), vec!["a::b".to_string()])].into();
        assert_eq!(
            landing_reds(&failed, &failing),
            vec![
                ("cargo".to_string(), vec!["a::b".to_string()]),
                ("exit".to_string(), vec![]),
            ]
        );
        assert!(landing_reds(&BTreeSet::new(), &BTreeMap::new()).is_empty());
    }

    #[test]
    fn a_suite_the_task_was_sent_back_red_in_is_selected_whatever_the_impact_map_says() {
        use crate::suites::Sel;
        use mason_testing::{ParserKind, Suite};
        let sel = |name: &str, selected: bool| Sel {
            suite: Suite::new(name, "x", ParserKind::Tap),
            selected,
            whole: false,
            candidate: false,
            why: "the impact map does not select it".into(),
        };
        let mut sels = vec![sel("cargo", false), sel("exit", false), sel("lint", true)];
        force_red_suites(
            &mut sels,
            &[("cargo".to_string(), vec!["a::b".to_string()])],
        );
        let on: Vec<bool> = sels.iter().map(|s| s.selected).collect();
        assert_eq!(on, vec![true, false, true]);
        assert!(sels[0].why.contains("sent back"));
        assert!(sels[1].why.contains("impact map"));
    }
}
