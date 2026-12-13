// SPDX-License-Identifier: GPL-3.0-or-later

//! What the CI of a commit says, for the release gate (task 2594). The runs of the sha come from
//! the project's `[ci]` adapter; [`judge_runs`] folds them into green, red or unknown and says
//! why, so a refusal can name the run. Pure over the runs, so it is tested on fixtures.

use mason_adapter_api::service::{BuildSystemAdapter, CommitRun};
use mason_releases::release_run::Ci;

/// The CI of a sha, with the reason and the runs that were judged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CiReading {
    pub ci: Ci,
    /// Unknown because runs are still queued or in progress: worth asking again later.
    pub pending: bool,
    /// Why, for the refusal text ("still running (CI)"); empty when green.
    pub why: String,
    /// One line per judged run (`CI: success`).
    pub runs: Vec<String>,
}

impl CiReading {
    pub fn plain(ci: Ci) -> CiReading {
        CiReading {
            ci,
            pending: false,
            why: String::new(),
            runs: vec![],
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

fn counts(r: &CommitRun, which: &Which) -> bool {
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

/// Read the CI of `sha` through the adapter. No adapter, or one that cannot answer, is unknown
/// with the reason.
pub fn read(adapter: Option<&dyn BuildSystemAdapter>, which: &Which, sha: &str) -> CiReading {
    let Some(a) = adapter else {
        return CiReading::unknown("no `[ci]` in the registration");
    };
    match a.commit_runs(sha) {
        Ok(runs) => judge_runs(&runs, which),
        Err(e) => CiReading::unknown(format!("the CI could not be read: {e}")),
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
        }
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
