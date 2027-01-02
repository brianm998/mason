// SPDX-License-Identifier: GPL-3.0-or-later

//! A red base branch no longer stops landing: a candidate whose only failing tests also fail
//! on the base's latest run is excused (`RedOnBase`, which landing now counts as green); one
//! that fails another test is still blamed. A base red that names no test excuses nothing
//! (the hard freeze for it is covered in `mason-core`'s CI-watch tests). No timing assertions.

use mason_adapter_api::service::JobFailure;
use mason_adapters::github::{ActionsJob, ActionsRun};
use mason_core::red_base::Verdict;
use mason_daemon::ci_watch::{assess, Source};
use std::collections::BTreeMap;

struct Base {
    runs: Vec<ActionsRun>,
    jobs: BTreeMap<u64, Vec<ActionsJob>>,
    logs: BTreeMap<u64, String>,
}

impl Source for Base {
    fn runs(&self, _branch: &str) -> Result<Vec<ActionsRun>, String> {
        Ok(self.runs.clone())
    }
    fn jobs(&self, run: u64) -> Result<Vec<ActionsJob>, String> {
        Ok(self.jobs.get(&run).cloned().unwrap_or_default())
    }
    fn log_tail(&self, job: u64) -> Option<String> {
        self.logs.get(&job).cloned()
    }
}

fn develop(log: &str) -> Base {
    Base {
        runs: vec![ActionsRun {
            id: 7,
            workflow: "pr-gate".into(),
            sha: "a".repeat(40),
            url: String::new(),
            created_ms: 1,
            conclusion: Some("failure".into()),
            event: "push".into(),
        }],
        jobs: BTreeMap::from([(
            7,
            vec![ActionsJob {
                id: 71,
                name: "tests".into(),
                conclusion: Some("failure".into()),
                status: "completed".into(),
            }],
        )]),
        logs: BTreeMap::from([(71, log.to_string())]),
    }
}

fn candidate(log: &str) -> Vec<JobFailure> {
    vec![JobFailure {
        workflow: "pr-gate".into(),
        job: "tests".into(),
        infra: None,
        log: Some(log.into()),
        url: None,
        ..Default::default()
    }]
}

const WRONG: &str = "suite/tests/test_a.py::test_wrong_expectation";
const OTHER: &str = "suite/tests/test_b.py::test_mine";

fn log(tests: &[&str]) -> String {
    let mut s = String::from("collecting\n");
    for t in tests {
        s.push_str(&format!("FAILED {t} - AssertionError: boom\n"));
    }
    s.push_str("1 failed, 40 passed");
    s
}

#[test]
fn a_candidate_red_only_in_the_develop_red_test_is_excused() {
    let b = develop(&log(&[WRONG]));
    let v = assess(&b, "develop", &candidate(&log(&[WRONG])));
    assert_eq!(v, Verdict::RedOnBase("pr-gate/tests".into()));
}

#[test]
fn a_candidate_red_in_another_test_is_still_blamed() {
    let b = develop(&log(&[WRONG]));
    assert_eq!(
        assess(&b, "develop", &candidate(&log(&[OTHER]))),
        Verdict::Blame
    );
    // Its own failure next to the base's is the batch's too.
    assert_eq!(
        assess(&b, "develop", &candidate(&log(&[WRONG, OTHER]))),
        Verdict::Blame
    );
}

#[test]
fn a_develop_red_that_names_no_test_excuses_nothing() {
    let b = develop("error: could not compile `x`\n");
    assert_eq!(
        assess(&b, "develop", &candidate(&log(&[WRONG]))),
        Verdict::Blame
    );
}
