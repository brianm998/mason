// SPDX-License-Identifier: GPL-3.0-or-later

//! #2898: the nightly full test has a latest start (`max_defer`), its cut-off runs raise one card
//! and file no ticket, its red runs file tickets through the one function every trigger uses, and
//! `MASON_EXIT_SHARDS_FOR` sizes the exit-script shards from the weights. A fake CI host and fixed
//! clock values: nothing here waits for time to pass.

use crate::support::*;
use mason_adapters::github::{ActionsJob, WorkflowRun};
use mason_core::ci_schedule::{Follow, Phase};
use mason_core::full_test as full;
use mason_core::*;
use mason_daemon::ci_schedule::{
    cut_off_cards, decode, dispatch_as, encode, follow, Go, Host, Repo,
};
use mason_daemon::schedule::CiSpec;
use mason_daemon::Daemon;
use mason_store::ScheduleRow;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

const H: u64 = 3_600_000;

#[derive(Default)]
struct Fake {
    runs: Mutex<Vec<WorkflowRun>>,
    jobs: Mutex<BTreeMap<u64, Vec<ActionsJob>>>,
    calls: Mutex<Vec<String>>,
}

impl Fake {
    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
    fn dispatches(&self) -> Vec<String> {
        self.calls()
            .into_iter()
            .filter(|c| c.starts_with("dispatch"))
            .collect()
    }
}

impl Host for Fake {
    fn runs(&self, _w: &str, _b: &str) -> Result<Vec<WorkflowRun>, String> {
        Ok(self.runs.lock().unwrap().clone())
    }
    fn dispatch(&self, w: &str, r: &str, inputs: &[(String, String)]) -> Result<(), String> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("dispatch {w} {r} {inputs:?}"));
        Ok(())
    }
    fn jobs(&self, run: u64) -> Result<Vec<ActionsJob>, String> {
        Ok(self
            .jobs
            .lock()
            .unwrap()
            .get(&run)
            .cloned()
            .unwrap_or_default())
    }
    fn log_tail(&self, job: u64) -> Option<String> {
        Some(format!("log of job {job}\nFAILED test_x"))
    }
    fn rerun_failed(&self, run: u64) -> Result<(), String> {
        self.calls.lock().unwrap().push(format!("rerun {run}"));
        // The rerun ends as the first attempt did.
        for r in self.runs.lock().unwrap().iter_mut().filter(|r| r.id == run) {
            r.attempt = 2;
        }
        Ok(())
    }
    fn cancel_run(&self, run: u64) -> Result<(), String> {
        self.calls.lock().unwrap().push(format!("cancel {run}"));
        Ok(())
    }
}

struct FakeRepo(String);

impl Repo for FakeRepo {
    fn fetch(&self) -> Result<(), String> {
        Ok(())
    }
    fn tip(&self) -> Result<String, String> {
        Ok(self.0.clone())
    }
    fn file_at_tip(&self, _p: &str) -> Result<String, String> {
        Err("no such file".into())
    }
    fn changed_since(&self, _sha: &str) -> Option<Vec<String>> {
        None
    }
}

fn start() -> (Scratch, Arc<Daemon>, ProjectId) {
    let s = Scratch::new("true", happy_script());
    let d = s.start_with(|c| c.max_concurrent = 0);
    let pid = d.project_id_by_name("scratch").unwrap();
    (s, d, pid)
}

fn spec(max_defer: Option<u64>) -> CiSpec {
    CiSpec {
        workflow: "full.yml".into(),
        run_name: "Full".into(),
        group_by: mason_core::ci_schedule::GroupBy::parse("<group>/<leg>").unwrap(),
        max_defer_ms: max_defer,
        ..Default::default()
    }
}

fn row() -> ScheduleRow {
    ScheduleRow {
        name: "scratch/nightly".into(),
        project: "scratch".into(),
        kind: "ci".into(),
        every_ms: 24 * H,
        ..Default::default()
    }
}

fn nightly() -> Go<'static> {
    Go {
        schedule: "nightly",
        trigger: full::NIGHTLY,
        force: false,
    }
}

/// The run `id` finished with these jobs, on `tipsha`.
fn finished(f: &Fake, id: u64, conclusion: &str, jobs: &[(&str, &str)]) {
    f.runs.lock().unwrap().push(WorkflowRun {
        id,
        workflow: "CI".into(),
        sha: "tipsha".into(),
        url: format!("https://github.com/o/r/actions/runs/{id}"),
        created_ms: id,
        status: "completed".into(),
        conclusion: Some(conclusion.into()),
        event: "workflow_dispatch".into(),
        title: "Full".into(),
        attempt: 1,
    });
    let v = jobs
        .iter()
        .enumerate()
        .map(|(i, (n, c))| ActionsJob {
            id: id * 100 + i as u64,
            name: (*n).into(),
            conclusion: Some((*c).into()),
            status: "completed".into(),
        })
        .collect();
    f.jobs.lock().unwrap().insert(id, v);
}

/// A full test of `tipsha` is on record and running, and the run `id` is followed.
fn following(d: &Arc<Daemon>, r: &mut ScheduleRow, id: u64) {
    d.store
        .add_full_test(&mason_store::FullTestRow {
            project: "scratch".into(),
            schedule: "nightly".into(),
            commit: "tipsha".into(),
            trigger: full::NIGHTLY.into(),
            started_ms: 1,
            ..Default::default()
        })
        .unwrap();
    r.follow = encode(&Follow {
        run_id: id,
        phase: Phase::Await1,
        at: 500,
        before: vec![],
        failures: vec![],
    });
}

fn titles(d: &Arc<Daemon>) -> Vec<String> {
    d.world()
        .unwrap()
        .tasks
        .values()
        .map(|t| t.title.clone())
        .collect()
}

#[test]
fn a_deferred_full_test_starts_once_max_defer_has_passed_since_it_was_due() {
    let (_s, d, pid) = start();
    let f = Fake::default();
    let mut r = row();
    // The pool is held by other workflows beyond the full-CI share (as a waiting task request
    // would hold it); the schedule fell due at `last_run + every` = 24 h.
    d.broker.set_limit("gha_full_share", 0).unwrap();
    d.broker.set_other_jobs(mason_daemon::sched::OtherJobs {
        gha_running: 8,
        ..Default::default()
    });
    let ci = spec(Some(4 * H));
    let repo = FakeRepo("tip1".into());
    // Three hours after it was due: still deferred, nothing dispatched.
    let say = dispatch_as(&d, pid, &ci, &f, &repo, &mut r, 27 * H, &nightly());
    assert!(say.starts_with("deferred: "), "{say}");
    assert!(f.dispatches().is_empty());
    // Five hours after: it starts, once, and says so.
    let say = dispatch_as(&d, pid, &ci, &f, &repo, &mut r, 29 * H, &nightly());
    assert!(say.contains("started after 5 h of deferral"), "{say}");
    assert_eq!(f.dispatches().len(), 1);
    let (_, limit, share) = d.broker.gha_use();
    let cap = mason_daemon::ci_schedule::full_runner_cap(limit, share).map_or(6, |c| c.min(6));
    assert!(
        f.dispatches()[0].contains(&format!("(\"max_runners\", \"{cap}\")")),
        "{:?}",
        f.dispatches()
    );
    assert_eq!(d.store.full_tests("scratch", "nightly").unwrap().len(), 1);
    // Without `max_defer` the same hold defers for ever.
    let (_s2, d2, pid2) = start();
    d2.broker.set_limit("gha_full_share", 0).unwrap();
    d2.broker.set_other_jobs(mason_daemon::sched::OtherJobs {
        gha_running: 8,
        ..Default::default()
    });
    let f2 = Fake::default();
    let say = dispatch_as(
        &d2,
        pid2,
        &spec(None),
        &f2,
        &repo,
        &mut row(),
        500 * H,
        &nightly(),
    );
    assert!(say.starts_with("deferred: "), "{say}");
    assert!(f2.dispatches().is_empty());
}

#[test]
fn a_cut_off_run_files_no_ticket_and_one_card() {
    let (_s, d, pid) = start();
    let f = Fake::default();
    finished(
        &f,
        9,
        "failure",
        &[("exit-scripts (ubuntu-latest, 3)", "cancelled")],
    );
    let mut r = row();
    following(&d, &mut r, 9);
    // Develop has moved past the run's commit: the cut jobs are not rerun and nothing is filed.
    let said = follow(
        &d,
        pid,
        &spec(None),
        "nightly",
        &f,
        &FakeRepo("newsha".into()),
        &mut r,
        1_000,
    );
    assert!(said.contains("cut off"), "{said}");
    assert!(r.follow.is_empty() && decode(&r.follow).is_none());
    assert!(titles(&d).is_empty(), "{:?}", titles(&d));
    let rows = d.store.full_tests("scratch", "nightly").unwrap();
    assert_eq!(rows[0].verdict, full::CUT_OFF);
    let cards = cut_off_cards("scratch", "nightly", &rows);
    assert_eq!(cards.len(), 1, "{cards:?}");
    assert_eq!(cards[0].1, "needs_you");
}

#[test]
fn a_red_run_files_its_tickets_by_the_one_function_every_trigger_uses() {
    for trigger in [full::NIGHTLY, full::TESTING_PAUSE] {
        let (_s, d, pid) = start();
        let f = Fake::default();
        finished(&f, 7, "failure", &[("alpha/linux", "failure")]);
        let mut r = row();
        following(&d, &mut r, 7);
        let rows = d.store.full_tests("scratch", "nightly").unwrap();
        if trigger != full::NIGHTLY {
            // The same row, asked for by a testing pause: the filing does not look at it.
            d.store.finish_full_test(rows[0].id, 1, "", "").unwrap();
            d.store
                .add_full_test(&mason_store::FullTestRow {
                    project: "scratch".into(),
                    schedule: "nightly".into(),
                    commit: "tipsha".into(),
                    trigger: trigger.into(),
                    started_ms: 2,
                    ..Default::default()
                })
                .unwrap();
        }
        // Develop moved on: the failed job is rerun at its own commit, then filed.
        for i in 0..4 {
            follow(
                &d,
                pid,
                &spec(None),
                "nightly",
                &f,
                &FakeRepo("newsha".into()),
                &mut r,
                1_000 + i,
            );
            if r.follow.is_empty() {
                break;
            }
        }
        // Only the tasks this red run filed count: other work in the shared daemon's world
        // is not this test's to judge.
        let all = titles(&d);
        let mine: Vec<&String> = all
            .iter()
            .filter(|t| t.contains("CI/alpha/linux"))
            .collect();
        assert_eq!(mine.len(), 1, "{trigger}: {all:?}");
        let other_ci: Vec<&String> = all
            .iter()
            .filter(|t| t.contains("CI/") && !t.contains("CI/alpha/linux"))
            .collect();
        assert!(other_ci.is_empty(), "{trigger}: {all:?}");
    }
}

#[test]
fn the_shard_count_follows_the_weights_between_10_and_40() {
    let dir = tempfile::tempdir().unwrap();
    let scripts = dir.path().join("x");
    std::fs::create_dir_all(&scripts).unwrap();
    // 300 scripts of 30 s weight each: 9000 s in all.
    let mut weights = String::new();
    for i in 1..=300 {
        std::fs::write(
            scripts.join(format!("s{i}.sh")),
            "#!/usr/bin/env bash\nexit 0\n",
        )
        .unwrap();
        weights += &format!("s{i} 30\n");
    }
    let wf = dir.path().join("weights.txt");
    std::fs::write(&wf, weights).unwrap();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let shards = |target: &str| -> u32 {
        let out = std::process::Command::new("bash")
            .arg(root.join("scripts/run-exit-scripts.sh"))
            .env("MASON_EXIT_DIR", &scripts)
            .env("MASON_EXIT_WEIGHTS", &wf)
            .env("MASON_EXIT_SHARDS_FOR", target)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8_lossy(&out.stdout).trim().parse().unwrap()
    };
    // 9000 s under 600 s: 15 shards. Under 100000 s: the floor of 10. Under 60 s: the cap of 40.
    assert_eq!(shards("600"), 15);
    assert_eq!(shards("100000"), 10);
    assert_eq!(shards("60"), 40);
    // Each shard of the plan for 600 s weighs no more than 600 s.
    for i in 1..=15 {
        let out = std::process::Command::new("bash")
            .arg(root.join("scripts/run-exit-scripts.sh"))
            .env("MASON_EXIT_DIR", &scripts)
            .env("MASON_EXIT_WEIGHTS", &wf)
            .env("MASON_EXIT_SHARD", format!("{i}/15"))
            .env("MASON_EXIT_PLAN", "1")
            .output()
            .unwrap();
        let n = String::from_utf8_lossy(&out.stdout).lines().count();
        assert!(n * 30 <= 600, "shard {i} has {n} scripts");
    }
}
