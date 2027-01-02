// SPDX-License-Identifier: GPL-3.0-or-later

//! What the CI of a commit says, for the release gate (task 2594). The runs of the sha come from
//! the project's `[ci]` adapter; [`judge_runs`] folds them into green, red or unknown and says
//! why, so a refusal can name the run. Pure over the runs, so it is tested on fixtures.

use mason_adapter_api::service::{ApiError, BuildSystemAdapter, CommitRun, ErrorKind, JobFailure};
use mason_adapters::ci_infra::all_infra;
use mason_releases::release_run::Ci;
use std::collections::HashSet;
use std::sync::Mutex;

/// The CI of a sha, with the reason and the runs that were judged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CiReading {
    pub ci: Ci,
    /// Unknown for a passing reason: runs are still queued, in progress or being rerun, or a
    /// rate limit or outage refused the question. Worth asking again later.
    pub pending: bool,
    /// Why, for the refusal text ("still running (CI)"); empty when green.
    pub why: String,
    /// One line per judged run (`CI: success`).
    pub runs: Vec<String>,
    /// Lines for the build's notes: what MASON did while reading (a rerun it asked for).
    pub notes: Vec<String>,
}

impl CiReading {
    pub fn plain(ci: Ci) -> CiReading {
        CiReading {
            ci,
            pending: false,
            why: String::new(),
            runs: vec![],
            notes: vec![],
        }
    }

    pub fn with_why(mut self, why: impl Into<String>) -> CiReading {
        self.why = why.into();
        self
    }

    fn unknown(why: impl Into<String>) -> CiReading {
        CiReading {
            why: why.into(),
            ..CiReading::plain(Ci::Unknown)
        }
    }
}

/// Why a question will be answered later: a rate limit (with the wait, when known) or an
/// outage. `None`: asking again changes nothing.
fn passing(e: &ApiError) -> Option<String> {
    match e.kind {
        ErrorKind::RateLimited {
            retry_after_s: Some(s),
        } if s >= 120 => Some(format!("GitHub's rate limit, {} min left", s.div_ceil(60))),
        ErrorKind::RateLimited {
            retry_after_s: Some(s),
        } => Some(format!("GitHub's rate limit, {s} s left")),
        ErrorKind::RateLimited {
            retry_after_s: None,
        } => Some("GitHub's rate limit".into()),
        ErrorKind::Unavailable => {
            let line = e.detail.lines().next().unwrap_or_default();
            let short: String = line.chars().take(200).collect();
            Some(format!("the CI service is unavailable ({short})"))
        }
        ErrorKind::NotFound | ErrorKind::Invalid | ErrorKind::Auth => None,
    }
}

/// The reading when the runs of a sha could not be listed.
fn unread(e: &ApiError) -> CiReading {
    match passing(e) {
        Some(why) => CiReading {
            pending: true,
            ..CiReading::unknown(format!("not readable yet: {why}"))
        },
        None => CiReading::unknown(format!("the CI could not be read: {e}")),
    }
}

/// Which runs count.
#[derive(Clone, Debug, Default)]
pub struct Which {
    /// Workflow names or files that count (`[ci] workflow`, and the workflows `[ci] required`
    /// names). Empty: every run triggered by `push`.
    pub only: Vec<String>,
    /// Workflow files that never count (the train's release workflows).
    pub never: Vec<String>,
}

fn file_matches(path: &str, w: &str) -> bool {
    let file = path.split('@').next().unwrap_or(path);
    !file.is_empty() && (file == w || file.rsplit('/').next() == Some(w))
}

pub fn counts(r: &CommitRun, which: &Which) -> bool {
    if which.never.iter().any(|w| file_matches(&r.path, w)) {
        return false;
    }
    if which.only.is_empty() {
        return r.event == "push";
    }
    which
        .only
        .iter()
        .any(|w| r.workflow == *w || file_matches(&r.path, w))
}

/// Fold the runs of a commit.
pub fn judge_runs(runs: &[CommitRun], which: &Which) -> CiReading {
    let mine: Vec<&CommitRun> = runs.iter().filter(|r| counts(r, which)).collect();
    if mine.is_empty() {
        return CiReading::unknown("no CI runs on it");
    }
    let lines: Vec<String> = mine
        .iter()
        .map(|r| {
            format!(
                "{}: {}",
                r.workflow,
                r.conclusion.as_deref().unwrap_or(&r.status)
            )
        })
        .collect();
    let mut red = vec![];
    let mut going = vec![];
    for r in &mine {
        if r.status != "completed" {
            going.push(r.workflow.clone());
            continue;
        }
        match r.conclusion.as_deref() {
            Some("success" | "neutral" | "skipped") => {}
            _ => red.push(r.workflow.clone()),
        }
    }
    let mut out = if !red.is_empty() {
        CiReading {
            why: format!("failed ({})", red.join(", ")),
            ..CiReading::plain(Ci::Red)
        }
    } else if !going.is_empty() {
        CiReading {
            pending: true,
            ..CiReading::unknown(format!("still running ({})", going.join(", ")))
        }
    } else {
        CiReading::plain(Ci::Green)
    };
    out.runs = lines;
    out
}

/// What to do about the red runs of a sha, judged from their red jobs (task 2804).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RedPlan {
    /// A real failure (or a run whose jobs are not known): red as read.
    Real,
    /// Every red job never got a runner or hit trouble of the runner's, and a rerun was not yet
    /// made for these runs: `(run id, attempt, why-lines)`.
    Rerun(Vec<(String, u32, String)>),
    /// Infrastructure again after a rerun: red, naming the job and the reason.
    InfraAgain(String),
}

/// Judge the red runs by their red jobs. Pure: the runs with their jobs in, the plan out.
pub fn plan_red(reds: &[(&CommitRun, Vec<JobFailure>)]) -> RedPlan {
    if reds.is_empty()
        || reds
            .iter()
            .any(|(r, jobs)| r.id.is_empty() || !all_infra(jobs))
    {
        return RedPlan::Real;
    }
    let line = |r: &CommitRun, jobs: &[JobFailure]| {
        let names: Vec<String> = jobs
            .iter()
            .map(|j| format!("{} {}", j.job, j.infra.as_deref().unwrap_or_default()))
            .collect();
        format!("{}: {}", r.workflow, names.join(", "))
    };
    if reds.iter().any(|(r, _)| r.attempt >= 2) {
        let why: Vec<String> = reds
            .iter()
            .filter(|(r, _)| r.attempt >= 2)
            .map(|(r, jobs)| format!("{} (run {}, attempt {})", line(r, jobs), r.id, r.attempt))
            .collect();
        return RedPlan::InfraAgain(format!(
            "infrastructure again after a rerun: {}",
            why.join("; ")
        ));
    }
    RedPlan::Rerun(
        reds.iter()
            .map(|(r, jobs)| (r.id.clone(), r.attempt.max(1), line(r, jobs)))
            .collect(),
    )
}

/// The completed runs that did not pass, among those that count.
pub fn red_runs<'a>(runs: &'a [CommitRun], which: &Which) -> Vec<&'a CommitRun> {
    runs.iter()
        .filter(|r| counts(r, which))
        .filter(|r| {
            r.status == "completed"
                && !matches!(
                    r.conclusion.as_deref(),
                    Some("success" | "neutral" | "skipped")
                )
        })
        .collect()
}

/// Reruns already requested: `(run id, attempt)`, kept in a file across restarts. GitHub shows
/// the new attempt a moment later, so this keeps the gate from asking twice for the same attempt.
pub type Requested = Mutex<HashSet<(String, u32)>>;

/// The requests recorded in the file at `path`: one `run-id attempt` per line. A missing or
/// unreadable file is an empty record.
pub fn load_requested(path: &std::path::Path) -> HashSet<(String, u32)> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return HashSet::new();
    };
    text.lines()
        .filter_map(|l| {
            let (id, n) = l.split_once(' ')?;
            Some((id.to_string(), n.trim().parse().ok()?))
        })
        .collect()
}

/// Write the record to `path` (task 3060): a restart then neither skips nor repeats a rerun.
pub fn save_requested(path: &std::path::Path, set: &HashSet<(String, u32)>) {
    let mut lines: Vec<String> = set.iter().map(|(id, n)| format!("{id} {n}")).collect();
    lines.sort();
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, lines.join("\n") + "\n").is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

/// [`read_rerunning`] with its record of requested reruns kept in the file at `path`.
pub fn read_rerunning_persisted(
    adapter: Option<&dyn BuildSystemAdapter>,
    which: &Which,
    sha: &str,
    path: &std::path::Path,
) -> CiReading {
    let seen: Requested = Mutex::new(load_requested(path));
    let reading = read_rerunning(adapter, which, sha, &seen);
    if let Ok(s) = seen.lock() {
        save_requested(path, &s);
    }
    reading
}

/// Like [`read`], but a red whose every red job is infrastructure is rerun once (the failed jobs
/// of the run, through the adapter) and read as pending. A second infrastructure red names the
/// job and reason; a real failure reads as before. A question or rerun refused by a rate limit
/// or an outage reads as pending too.
pub fn read_rerunning(
    adapter: Option<&dyn BuildSystemAdapter>,
    which: &Which,
    sha: &str,
    seen: &Requested,
) -> CiReading {
    let Some(a) = adapter else {
        return CiReading::unknown("no `[ci]` in the registration");
    };
    let runs = match a.commit_runs(sha) {
        Ok(r) => r,
        Err(e) => return unread(&e),
    };
    let mut reading = judge_runs(&runs, which);
    if reading.ci != Ci::Red {
        return reading;
    }
    let mut reds = vec![];
    for r in red_runs(&runs, which) {
        match a.red_jobs(&r.id, &r.workflow) {
            Ok(jobs) => reds.push((r, jobs)),
            // Not knowing why it is red is no verdict while the question can be asked again.
            Err(e) => {
                let Some(why) = passing(&e) else {
                    return reading;
                };
                return CiReading {
                    pending: true,
                    runs: reading.runs,
                    ..CiReading::unknown(format!(
                        "not settled: {}; the failed jobs could not be read yet: {why}",
                        reading.why
                    ))
                };
            }
        }
    }
    match plan_red(&reds) {
        RedPlan::Real => reading,
        RedPlan::InfraAgain(why) => {
            reading.why = format!("{}: {why}", reading.why);
            reading
        }
        RedPlan::Rerun(list) => {
            let mut notes = vec![];
            for (run, attempt, line) in &list {
                let key = (run.clone(), *attempt);
                let fresh = seen
                    .lock()
                    .map(|mut s| s.insert(key.clone()))
                    .unwrap_or(false);
                if !fresh {
                    continue;
                }
                if let Err(e) = a.rerun_failed_jobs(run) {
                    if let Ok(mut s) = seen.lock() {
                        s.remove(&key);
                    }
                    let Some(why) = passing(&e) else {
                        reading.why =
                            format!("{}: {line}; the rerun was refused: {e}", reading.why);
                        reading.notes = notes;
                        return reading;
                    };
                    return CiReading {
                        pending: true,
                        notes,
                        runs: reading.runs,
                        ..CiReading::unknown(format!(
                            "not settled: {}: {line}; the rerun could not be asked for yet: {why}",
                            reading.why
                        ))
                    };
                }
                notes.push(format!(
                    "CI run {run}: {line}; rerunning its failed jobs (attempt {})",
                    attempt + 1
                ));
            }
            let what: Vec<String> = list.iter().map(|(_, _, l)| l.clone()).collect();
            CiReading {
                pending: true,
                notes,
                runs: reading.runs,
                ..CiReading::unknown(format!("waiting: CI rerunning ({})", what.join("; ")))
            }
        }
    }
}

/// Read the CI of `sha` through the adapter. No adapter, or one that cannot answer, is unknown
/// with the reason.
pub fn read(adapter: Option<&dyn BuildSystemAdapter>, which: &Which, sha: &str) -> CiReading {
    let Some(a) = adapter else {
        return CiReading::unknown("no `[ci]` in the registration");
    };
    match a.commit_runs(sha) {
        Ok(runs) => judge_runs(&runs, which),
        Err(e) => unread(&e),
    }
}

/// The text the gate's refusal and the dry run add after "CI on <sha> is <what>".
pub fn suffix(r: &CiReading) -> String {
    if r.why.is_empty() {
        String::new()
    } else {
        format!(": {}", r.why)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(wf: &str, path: &str, event: &str, status: &str, conc: Option<&str>) -> CommitRun {
        CommitRun {
            workflow: wf.into(),
            path: path.into(),
            event: event.into(),
            status: status.into(),
            conclusion: conc.map(String::from),
            url: String::new(),
            ..Default::default()
        }
    }
    fn red_run(id: &str, attempt: u32) -> CommitRun {
        CommitRun {
            id: id.into(),
            attempt,
            ..done("CI", "failure")
        }
    }
    fn job(name: &str, infra: Option<&str>) -> JobFailure {
        JobFailure {
            workflow: "CI".into(),
            job: name.into(),
            infra: infra.map(String::from),
            log: None,
            url: None,
            ..Default::default()
        }
    }

    #[test]
    fn an_infra_only_red_wants_a_rerun() {
        let r = red_run("7", 1);
        let p = plan_red(&[(&r, vec![job("macOS App", Some("never got a runner"))])]);
        let RedPlan::Rerun(list) = p else {
            panic!("{p:?}")
        };
        assert_eq!(list.len(), 1);
        assert_eq!((list[0].0.as_str(), list[0].1), ("7", 1));
        assert!(list[0].2.contains("macOS App never got a runner"));
    }

    #[test]
    fn a_mixed_red_stays_real() {
        let r = red_run("7", 1);
        let jobs = vec![
            job("macOS App", Some("never got a runner")),
            job("unit", None),
        ];
        assert_eq!(plan_red(&[(&r, jobs)]), RedPlan::Real);
        assert_eq!(plan_red(&[(&r, vec![])]), RedPlan::Real);
        assert_eq!(plan_red(&[]), RedPlan::Real);
    }

    #[test]
    fn infra_again_on_attempt_two_is_red_with_the_reason() {
        let r = red_run("7", 2);
        let p = plan_red(&[(&r, vec![job("macOS App", Some("never got a runner"))])]);
        let RedPlan::InfraAgain(why) = p else {
            panic!("{p:?}")
        };
        assert!(why.contains("macOS App never got a runner") && why.contains("attempt 2"));
    }

    fn done(wf: &str, c: &str) -> CommitRun {
        run(wf, "", "push", "completed", Some(c))
    }

    #[test]
    fn all_green_is_green() {
        let r = judge_runs(
            &[done("CI", "success"), done("Android CI", "success")],
            &Which::default(),
        );
        assert_eq!(r.ci, Ci::Green);
        assert_eq!(r.runs, vec!["CI: success", "Android CI: success"]);
    }

    #[test]
    fn one_red_is_red_and_named() {
        let r = judge_runs(
            &[done("CI", "success"), done("Android CI", "failure")],
            &Which::default(),
        );
        assert_eq!(r.ci, Ci::Red);
        assert!(r.why.contains("Android CI"));
        for c in ["cancelled", "timed_out"] {
            assert_eq!(judge_runs(&[done("CI", c)], &Which::default()).ci, Ci::Red);
        }
    }

    #[test]
    fn in_progress_is_unknown_and_pending() {
        let r = judge_runs(
            &[
                done("CI", "success"),
                run("Android CI", "", "push", "in_progress", None),
            ],
            &Which::default(),
        );
        assert_eq!(r.ci, Ci::Unknown);
        assert!(r.pending);
        assert_eq!(r.why, "still running (Android CI)");
    }

    #[test]
    fn red_wins_over_running() {
        let r = judge_runs(
            &[
                done("CI", "failure"),
                run("Android CI", "", "push", "queued", None),
            ],
            &Which::default(),
        );
        assert_eq!(r.ci, Ci::Red);
        assert!(!r.pending);
    }

    #[test]
    fn skipped_and_neutral_count_as_success() {
        let r = judge_runs(
            &[
                done("CI", "success"),
                done("Docs", "skipped"),
                done("X", "neutral"),
            ],
            &Which::default(),
        );
        assert_eq!(r.ci, Ci::Green);
    }

    #[test]
    fn no_runs_is_unknown() {
        let r = judge_runs(&[], &Which::default());
        assert_eq!(r.ci, Ci::Unknown);
        assert!(!r.pending);
        assert_eq!(r.why, "no CI runs on it");
    }

    #[test]
    fn a_dispatched_release_run_never_counts() {
        let runs = [
            done("CI", "success"),
            run(
                "Release",
                ".github/workflows/release.yml",
                "workflow_dispatch",
                "completed",
                Some("failure"),
            ),
        ];
        assert_eq!(judge_runs(&runs, &Which::default()).ci, Ci::Green);
        // Even when it is a push run, its file is excluded.
        let pushed = [
            done("CI", "success"),
            run(
                "Release",
                ".github/workflows/release.yml",
                "push",
                "completed",
                Some("failure"),
            ),
        ];
        let w = Which {
            only: vec![],
            never: vec![".github/workflows/release.yml".into()],
        };
        assert_eq!(judge_runs(&pushed, &w).ci, Ci::Green);
    }

    #[test]
    fn configured_workflows_decide() {
        let runs = [
            done("CI", "success"),
            run(
                "Nightly",
                ".github/workflows/nightly.yml",
                "schedule",
                "completed",
                Some("failure"),
            ),
        ];
        let w = Which {
            only: vec!["CI".into()],
            never: vec![],
        };
        assert_eq!(judge_runs(&runs, &w).ci, Ci::Green);
        let w = Which {
            only: vec!["nightly.yml".into()],
            never: vec![],
        };
        assert_eq!(judge_runs(&runs, &w).ci, Ci::Red);
    }

    #[test]
    fn no_adapter_says_so() {
        let r = read(None, &Which::default(), "abc");
        assert_eq!(r.ci, Ci::Unknown);
        assert_eq!(r.why, "no `[ci]` in the registration");
    }
}
