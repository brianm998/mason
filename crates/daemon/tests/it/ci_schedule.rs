// SPDX-License-Identifier: GPL-3.0-or-later

//! Scheduled CI runs (s175, decision 0170): the follow flow against a fake CI host. Time is a
//! parameter of every step, so the three-day give-up needs no waiting.

use crate::support;
use crate::support::lw;
use mason_adapters::github::{ActionsJob, WorkflowRun};
use mason_core::ci_schedule::{Follow, Phase, GIVE_UP_MS};
use mason_core::*;
use mason_daemon::ci_schedule::{decode, dispatch, encode, follow, Host, Repo};
use mason_daemon::schedule::CiSpec;
use mason_daemon::Daemon;
use mason_store::ScheduleRow;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use support::*;

/// A CI host whose runs and jobs the test edits. A rerun swaps in the second attempt's jobs.
#[derive(Default)]
struct Fake {
    runs: Mutex<Vec<WorkflowRun>>,
    jobs: Mutex<BTreeMap<u64, Vec<ActionsJob>>>,
    second: Mutex<BTreeMap<u64, Vec<ActionsJob>>>,
    calls: Mutex<Vec<String>>,
    refuse_rerun: Mutex<bool>,
    /// The log of a job, where a test says more than the default.
    logs: Mutex<BTreeMap<u64, String>>,
}

fn job(id: u64, name: &str, c: &str) -> ActionsJob {
    ActionsJob {
        id,
        name: name.into(),
        conclusion: (!c.is_empty()).then(|| c.to_string()),
        status: if c.is_empty() {
            "in_progress"
        } else {
            "completed"
        }
        .into(),
    }
}

impl Fake {
    fn run(&self, id: u64, status: &str, conclusion: &str, sha: &str, event: &str) {
        let mut runs = self.runs.lock().unwrap();
        runs.retain(|r| r.id != id);
        runs.insert(
            0,
            WorkflowRun {
                id,
                workflow: "CI".into(),
                sha: sha.into(),
                url: format!("https://github.com/o/r/actions/runs/{id}"),
                created_ms: id,
                status: status.into(),
                conclusion: (!conclusion.is_empty()).then(|| conclusion.to_string()),
                event: event.into(),
                title: "Full".into(),
                attempt: 1,
            },
        );
    }
    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

impl Host for Fake {
    fn runs(&self, _w: &str, _b: &str) -> Result<Vec<WorkflowRun>, String> {
        self.calls.lock().unwrap().push("runs".into());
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
        let said = self.logs.lock().unwrap().get(&job).cloned();
        Some(said.unwrap_or_else(|| format!("log of job {job}\nFAILED test_x")))
    }
    fn rerun_failed(&self, run: u64) -> Result<(), String> {
        self.calls.lock().unwrap().push(format!("rerun {run}"));
        if *self.refuse_rerun.lock().unwrap() {
            return Err("refused".into());
        }
        if let Some(j) = self.second.lock().unwrap().remove(&run) {
            self.jobs.lock().unwrap().insert(run, j);
        }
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

struct FakeRepo {
    tip: String,
    changed: Option<Vec<String>>,
    paths_file: Option<String>,
}

impl Repo for FakeRepo {
    fn fetch(&self) -> Result<(), String> {
        Ok(())
    }
    fn tip(&self) -> Result<String, String> {
        Ok(self.tip.clone())
    }
    fn file_at_tip(&self, _p: &str) -> Result<String, String> {
        self.paths_file.clone().ok_or_else(|| "no such file".into())
    }
    fn changed_since(&self, _sha: &str) -> Option<Vec<String>> {
        self.changed.clone()
    }
}

fn start() -> (Scratch, Arc<Daemon>, ProjectId) {
    let s = Scratch::new("true", happy_script());
    // Nothing is admitted, so a filed task stays open.
    let d = s.start_with(|c| c.max_concurrent = 0);
    let pid = d.project_id_by_name("scratch").unwrap();
    (s, d, pid)
}

fn spec(max: usize) -> CiSpec {
    CiSpec {
        workflow: "full.yml".into(),
        run_name: "Full".into(),
        inputs: vec![("features".into(), String::new())],
        group_by: mason_core::ci_schedule::GroupBy::parse("<group>/<leg>").unwrap(),
        max_tickets: max,
        ..Default::default()
    }
}

fn tasks(d: &Arc<Daemon>) -> Vec<Task> {
    d.world().unwrap().tasks.values().cloned().collect()
}

fn row() -> ScheduleRow {
    ScheduleRow {
        name: "scratch/nightly".into(),
        project: "scratch".into(),
        kind: "ci".into(),
        every_ms: 86_400_000,
        ..Default::default()
    }
}

/// The run `id` finished with these first-attempt jobs; the rerun will give `second`.
fn finished(f: &Fake, id: u64, first: &[(&str, &str)], second: &[(&str, &str)]) {
    f.run(id, "completed", "failure", "tipsha", "workflow_dispatch");
    let mk = |base: u64, v: &[(&str, &str)]| {
        v.iter()
            .enumerate()
            .map(|(i, (n, c))| job(base + i as u64, n, c))
            .collect::<Vec<_>>()
    };
    f.jobs.lock().unwrap().insert(id, mk(id * 100, first));
    f.second
        .lock()
        .unwrap()
        .insert(id, mk(id * 100 + 50, second));
}

fn following(id: u64, at: u64) -> String {
    encode(&Follow {
        run_id: id,
        phase: Phase::Await1,
        at,
        before: vec![],
        failures: vec![],
    })
}

/// Follow until the follow state is gone (at most a few ticks), returning each tick's words.
fn follow_all(
    d: &Arc<Daemon>,
    pid: ProjectId,
    ci: &CiSpec,
    f: &Fake,
    r: &mut ScheduleRow,
) -> Vec<String> {
    let mut said = vec![];
    for i in 0..6 {
        said.push(follow(
            d,
            pid,
            ci,
            "nightly",
            f,
            &repo_at("tipsha", None),
            r,
            1_000 + i,
        ));
        if r.follow.is_empty() {
            break;
        }
    }
    said
}

#[test]
fn red_twice_files_one_task_per_group_and_red_then_green_one_flaky_task() {
    let (_s, d, pid) = start();
    let f = Fake::default();
    finished(
        &f,
        7,
        &[
            ("alpha/linux", "failure"),
            ("alpha/mac", "failure"),
            ("beta/linux", "failure"),
            ("gamma/linux", "cancelled"),
            ("delta/linux", "success"),
        ],
        &[
            ("alpha/linux", "failure"),
            ("alpha/mac", "failure"),
            ("beta/linux", "success"),
            ("gamma/linux", "success"),
        ],
    );
    let mut r = row();
    r.follow = following(7, 500);
    let said = follow_all(&d, pid, &spec(6), &f, &mut r);
    assert!(said[0].contains("rerunning"), "{said:?}");
    assert_eq!(
        f.calls().iter().filter(|c| *c == "rerun 7").count(),
        1,
        "rerun once"
    );
    assert!(r.follow.is_empty());
    let t = tasks(&d);
    assert_eq!(
        t.len(),
        2,
        "{:?}",
        t.iter().map(|t| &t.title).collect::<Vec<_>>()
    );
    let red = t.iter().find(|t| t.title.contains("red twice")).unwrap();
    assert!(red.title.contains("CI/alpha/linux") && red.title.contains("CI/alpha/mac"));
    assert_eq!(red.priority, Priority::Normal);
    assert_eq!(red.trust, TrustSource::Owner);
    assert!(red.body.contains("FAILED test_x") && red.body.contains("actions/runs/7"));
    let flaky = t.iter().find(|t| t.title.contains("flaky")).unwrap();
    assert!(flaky.title.contains("CI/beta/linux"));
    assert_eq!(flaky.priority, Priority::Low);
    // The cancelled job was rerun and filed nothing; the green one was not rerun-judged at all.
    assert!(t
        .iter()
        .all(|t| !t.title.contains("gamma") && !t.title.contains("delta")));
}

#[test]
fn an_all_green_run_is_not_rerun_and_files_nothing() {
    let (_s, d, pid) = start();
    let f = Fake::default();
    f.run(3, "completed", "success", "tipsha", "workflow_dispatch");
    f.jobs.lock().unwrap().insert(
        3,
        vec![job(31, "a/x", "success"), job(32, "a/y", "skipped")],
    );
    let mut r = row();
    r.follow = following(3, 500);
    let said = follow_all(&d, pid, &spec(6), &f, &mut r);
    assert!(said[0].contains("green"), "{said:?}");
    assert!(f.calls().iter().all(|c| !c.starts_with("rerun")));
    assert!(tasks(&d).is_empty() && r.follow.is_empty());
}

#[test]
fn the_cap_keeps_reds_before_flakes() {
    let (_s, d, pid) = start();
    let f = Fake::default();
    // Listed flaky first; the cap of 2 must still go to the two reds.
    finished(
        &f,
        8,
        &[
            ("f1/l", "failure"),
            ("f2/l", "failure"),
            ("r1/l", "failure"),
            ("r2/l", "failure"),
            ("r3/l", "failure"),
        ],
        &[
            ("f1/l", "success"),
            ("f2/l", "success"),
            ("r1/l", "failure"),
            ("r2/l", "failure"),
            ("r3/l", "failure"),
        ],
    );
    let mut r = row();
    r.follow = following(8, 500);
    let said = follow_all(&d, pid, &spec(2), &f, &mut r);
    let titles: Vec<String> = tasks(&d).into_iter().map(|t| t.title).collect();
    assert_eq!(titles.len(), 2, "{titles:?}");
    assert!(titles.iter().all(|t| t.contains("red twice")), "{titles:?}");
    assert!(said.last().unwrap().contains("left unfiled"), "{said:?}");
}

#[test]
fn a_job_an_open_task_already_names_is_not_filed_again_and_does_not_use_the_cap() {
    let (_s, d, pid) = start();
    // What the base-branch CI watch files for the same job.
    d.emit(EventKind::TaskFiled {
        project: pid,
        title: "CI/alpha/linux red on main".into(),
        body: "x".into(),
        priority: Priority::Normal,
        trust: TrustSource::Owner,
        explored: false,
        proposed: false,
        blockers: vec![],
        not_before: None,
    })
    .unwrap();
    let f = Fake::default();
    finished(
        &f,
        9,
        &[("alpha/linux", "failure"), ("beta/linux", "failure")],
        &[("alpha/linux", "failure"), ("beta/linux", "failure")],
    );
    let mut r = row();
    r.follow = following(9, 500);
    let said = follow_all(&d, pid, &spec(1), &f, &mut r);
    let titles: Vec<String> = tasks(&d).into_iter().map(|t| t.title).collect();
    assert_eq!(titles.len(), 2, "{titles:?}");
    assert!(
        titles.iter().any(|t| t.contains("CI/beta/linux red twice")),
        "{titles:?}"
    );
    assert!(said.last().unwrap().contains("already named"), "{said:?}");
}

#[test]
fn a_run_that_never_completes_is_dropped_after_the_limit() {
    let (_s, d, pid) = start();
    let f = Fake::default();
    f.run(4, "in_progress", "", "tipsha", "workflow_dispatch");
    let mut r = row();
    r.follow = following(4, 1_000);
    let ci = spec(6);
    let say = follow(
        &d,
        pid,
        &ci,
        "nightly",
        &f,
        &repo_at("tipsha", None),
        &mut r,
        1_000 + GIVE_UP_MS,
    );
    assert!(
        say.contains("following run 4") && !r.follow.is_empty(),
        "{say}"
    );
    let say = follow(
        &d,
        pid,
        &ci,
        "nightly",
        &f,
        &repo_at("tipsha", None),
        &mut r,
        1_000 + GIVE_UP_MS + 1,
    );
    assert!(say.contains("dropped") && r.follow.is_empty(), "{say}");
    assert!(tasks(&d).is_empty());
    // A run that never showed up at all is dropped the same way.
    let mut r = row();
    r.follow = encode(&Follow {
        run_id: 0,
        phase: Phase::Locate,
        at: 1_000,
        before: vec![],
        failures: vec![],
    });
    let say = follow(
        &d,
        pid,
        &ci,
        "nightly",
        &Fake::default(),
        &repo_at("tipsha", None),
        &mut r,
        1_000 + GIVE_UP_MS + 1,
    );
    assert!(say.contains("dropped") && r.follow.is_empty(), "{say}");
}

#[test]
fn a_rerun_that_is_refused_is_tried_again_and_a_run_rerun_by_hand_is_not_classified() {
    let (_s, d, pid) = start();
    let f = Fake::default();
    finished(&f, 5, &[("a/x", "failure")], &[("a/x", "failure")]);
    *f.refuse_rerun.lock().unwrap() = true;
    let mut r = row();
    r.follow = following(5, 500);
    let say = follow(
        &d,
        pid,
        &spec(6),
        "nightly",
        &f,
        &repo_at("tipsha", None),
        &mut r,
        1_000,
    );
    assert!(
        say.contains("will try again") && !r.follow.is_empty(),
        "{say}"
    );
    assert_eq!(decode(&r.follow).unwrap().phase, Phase::Await1);
    // Somebody reran it: attempt 2 while we wait for attempt 1.
    f.runs.lock().unwrap()[0].attempt = 2;
    let say = follow(
        &d,
        pid,
        &spec(6),
        "nightly",
        &f,
        &repo_at("tipsha", None),
        &mut r,
        1_001,
    );
    assert!(say.contains("by hand") && r.follow.is_empty(), "{say}");
    assert!(tasks(&d).is_empty());
}

#[test]
fn dispatch_follows_the_decision_and_the_new_run_is_found_on_a_later_tick() {
    let (_s, d, pid) = start();
    let f = Fake::default();
    let ci = spec(6);
    let repo = FakeRepo {
        tip: "tipsha".into(),
        changed: None,
        paths_file: None,
    };
    let mut r = row();
    // Never green: dispatch with the inputs, on the base branch.
    let say = dispatch(&d, pid, &ci, &f, &repo, &mut r, 100);
    assert!(say.contains("dispatched"), "{say}");
    assert!(f
        .calls()
        .iter()
        .any(|c| c.starts_with("dispatch full.yml main") && c.contains("features")));
    assert_eq!(decode(&r.follow).unwrap().phase, Phase::Locate);
    // The follow state is kept with the row and survives a store round trip.
    d.store.put_schedule(&r).unwrap();
    let back = d.store.schedule("scratch/nightly").unwrap().unwrap();
    assert_eq!(decode(&back.follow), decode(&r.follow));
    // Not in the list yet: wait. Then the new dispatch run appears.
    let mut r = back;
    assert!(follow(
        &d,
        pid,
        &ci,
        "nightly",
        &f,
        &repo_at("tipsha", None),
        &mut r,
        110
    )
    .contains("waiting for the dispatched run"));
    f.run(50, "in_progress", "", "tipsha", "workflow_dispatch");
    f.run(40, "completed", "success", "older", "push");
    let say = follow(
        &d,
        pid,
        &ci,
        "nightly",
        &f,
        &repo_at("tipsha", None),
        &mut r,
        120,
    );
    assert!(say.contains("following run 50"), "{say}");
    assert_eq!(decode(&r.follow).unwrap().run_id, 50);
    // While it is in flight a second schedule run dispatches nothing more.
    let mut again = row();
    let n = f
        .calls()
        .iter()
        .filter(|c| c.starts_with("dispatch"))
        .count();
    let say = dispatch(&d, pid, &ci, &f, &repo, &mut again, 130);
    assert!(
        say.contains("in flight") && again.follow.is_empty(),
        "{say}"
    );
    assert_eq!(
        f.calls()
            .iter()
            .filter(|c| c.starts_with("dispatch"))
            .count(),
        n
    );
}

#[test]
fn dispatch_reads_the_globs_from_the_workflow_at_the_tip_and_refuses_an_empty_list() {
    let (_s, d, pid) = start();
    let f = Fake::default();
    f.run(1, "completed", "success", "green", "workflow_dispatch");
    let mut ci = spec(6);
    ci.paths_from = Some(".github/workflows/smoke.yml".into());
    let yml = "on:\n  pull_request:\n    paths:\n      - 'src/**'\n";
    let mut repo = FakeRepo {
        tip: "tipsha".into(),
        changed: Some(vec!["docs/a.md".into()]),
        paths_file: Some(yml.into()),
    };
    let say = dispatch(&d, pid, &ci, &f, &repo, &mut row(), 100);
    assert!(
        say.contains("not dispatched") && say.contains("none match"),
        "{say}"
    );
    repo.changed = Some(vec!["docs/a.md".into(), "src/lib.rs".into()]);
    let mut r = row();
    assert!(dispatch(&d, pid, &ci, &f, &repo, &mut r, 100).contains("dispatched full.yml"));
    assert!(!r.follow.is_empty());
    // A workflow with no pull_request.paths list is an error, not "everything".
    repo.paths_file = Some("on:\n  push:\n".into());
    let mut r = row();
    let say = dispatch(&d, pid, &ci, &f, &repo, &mut r, 100);
    assert!(
        say.contains("could not dispatch") && r.follow.is_empty(),
        "{say}"
    );
}

#[test]
fn with_no_ci_schedule_configured_the_tick_makes_no_ci_call_and_adds_no_row() {
    let (_s, d, _pid) = start();
    mason_daemon::introspect::tick(&d);
    let rows = d.store.schedules().unwrap();
    assert!(rows.iter().all(|r| r.kind != "ci"), "{rows:?}");
    assert!(d.projects().values().all(|p| p.schedules().is_empty()));
}

// ---- the record of full tests (s782, decision 0775) ----------------------------------------------

fn repo_at(tip: &str, changed: Option<&[&str]>) -> FakeRepo {
    FakeRepo {
        tip: tip.into(),
        changed: changed.map(|c| c.iter().map(|s| s.to_string()).collect()),
        paths_file: None,
    }
}

fn asked(trigger: &str, force: bool) -> mason_daemon::ci_schedule::Go<'_> {
    mason_daemon::ci_schedule::Go {
        schedule: "nightly",
        trigger,
        force,
    }
}

fn dispatches(f: &Fake) -> usize {
    f.calls()
        .iter()
        .filter(|c| c.starts_with("dispatch"))
        .count()
}

#[test]
fn the_record_decides_for_every_trigger_and_a_run_in_flight_is_followed_after_a_reload() {
    use mason_daemon::ci_schedule::dispatch_as;
    let (_s, d, pid) = start();
    let f = Fake::default();
    let ci = spec(6);
    let mut r = row();
    // The quiet trigger starts: nothing is on record. The start is recorded as running.
    let say = dispatch_as(
        &d,
        pid,
        &ci,
        &f,
        &repo_at("tip1", None),
        &mut r,
        100,
        &asked("quiet", false),
    );
    assert!(
        say.contains("dispatched") && say.contains("(quiet)"),
        "{say}"
    );
    let rows = d.store.full_tests("scratch", "nightly").unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        (
            rows[0].commit.as_str(),
            rows[0].trigger.as_str(),
            rows[0].finished_ms
        ),
        ("tip1", "quiet", 0)
    );
    // A restart: the rows are read back, and the run in flight is followed, not started again.
    d.store.put_schedule(&r).unwrap();
    let mut r = d.store.schedule("scratch/nightly").unwrap().unwrap();
    assert_eq!(d.store.full_tests("scratch", "nightly").unwrap(), rows);
    f.run(50, "completed", "success", "tip1", "workflow_dispatch");
    let said = follow_all(&d, pid, &ci, &f, &mut r);
    assert!(said.last().unwrap().contains("green"), "{said:?}");
    assert_eq!(dispatches(&f), 1);
    let rows = d.store.full_tests("scratch", "nightly").unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].verdict, "green");
    assert!(
        rows[0].finished_ms > 0 && rows[0].link.contains("runs/50"),
        "{:?}",
        rows[0]
    );
    // The nightly trigger on the same tip skips, and says why.
    let say = dispatch_as(
        &d,
        pid,
        &ci,
        &f,
        &repo_at("tip1", Some(&[])),
        &mut row(),
        200,
        &asked("nightly", false),
    );
    assert!(
        say.starts_with("not dispatched: the tip tip1")
            && say.contains("fully tested")
            && say.contains("(green)"),
        "{say}"
    );
    // Only the README changed since: skip. A crate file changed: start.
    let say = dispatch_as(
        &d,
        pid,
        &ci,
        &f,
        &repo_at("tip2", Some(&["README.md"])),
        &mut row(),
        200,
        &asked("nightly", false),
    );
    assert!(
        say.contains("not dispatched") && say.contains("select no suite"),
        "{say}"
    );
    assert_eq!(dispatches(&f), 1);
    // Forced on a tested tip: starts anyway, and says it was forced.
    let say = dispatch_as(
        &d,
        pid,
        &ci,
        &f,
        &repo_at("tip1", Some(&[])),
        &mut row(),
        300,
        &asked("manual", true),
    );
    assert!(
        say.contains("dispatched") && say.contains("forced"),
        "{say}"
    );
    assert_eq!(dispatches(&f), 2);
    // A crate file changed since the last finished test: starts (the forced one is lost, cut off).
    let say = dispatch_as(
        &d,
        pid,
        &ci,
        &f,
        &repo_at("tip3", Some(&["README.md", "crates/core/src/lib.rs"])),
        &mut row(),
        400,
        &asked("nightly", false),
    );
    assert!(say.contains("dispatched"), "{say}");
    let rows = d.store.full_tests("scratch", "nightly").unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[1].verdict, "cut off");
}

#[test]
fn a_red_full_test_is_recorded_red_and_its_tickets_name_the_range() {
    let (_s, d, pid) = start();
    let f = Fake::default();
    // The last green full test is on record; the one in flight is for tipsha.
    let green = d
        .store
        .add_full_test(&mason_store::FullTestRow {
            project: "scratch".into(),
            schedule: "nightly".into(),
            commit: "oldsha".into(),
            trigger: "nightly".into(),
            started_ms: 1,
            ..Default::default()
        })
        .unwrap();
    d.store.finish_full_test(green, 2, "green", "").unwrap();
    d.store
        .add_full_test(&mason_store::FullTestRow {
            project: "scratch".into(),
            schedule: "nightly".into(),
            commit: "tipsha".into(),
            trigger: "quiet".into(),
            started_ms: 3,
            ..Default::default()
        })
        .unwrap();
    finished(
        &f,
        9,
        &[("alpha/linux", "failure")],
        &[("alpha/linux", "failure")],
    );
    let mut r = row();
    r.follow = following(9, 500);
    follow_all(&d, pid, &spec(6), &f, &mut r);
    let rows = d.store.full_tests("scratch", "nightly").unwrap();
    assert_eq!(rows[0].verdict, "red");
    assert!(rows[0].link.contains("runs/9"));
    let t = tasks(&d);
    assert_eq!(t.len(), 1);
    assert!(
        t[0].body.contains("Since the last green full test"),
        "{}",
        t[0].body
    );
}

#[test]
fn a_project_with_only_proposed_tasks_is_quiet_and_a_queued_one_is_busy() {
    let (_s, d, pid) = start();
    assert!(!mason_daemon::introspect::project_busy(&d, "scratch"));
    d.emit(EventKind::TaskFiled {
        project: pid,
        title: "waiting for the owner".into(),
        body: "b".into(),
        priority: Priority::Low,
        trust: TrustSource::OwnerAgent,
        explored: true,
        proposed: true,
        blockers: vec![],
        not_before: None,
    })
    .unwrap();
    assert!(!mason_daemon::introspect::project_busy(&d, "scratch"));
    // Admitted (queued; nothing runs it here): busy.
    d.emit(EventKind::TaskFiled {
        project: pid,
        title: "admitted".into(),
        body: "b".into(),
        priority: Priority::Low,
        trust: TrustSource::OwnerAgent,
        explored: true,
        proposed: false,
        blockers: vec![],
        not_before: None,
    })
    .unwrap();
    assert!(mason_daemon::introspect::project_busy(&d, "scratch"));
}

#[test]
fn a_run_cancelled_by_hand_is_not_rerun_and_files_nothing() {
    let (_s, d, pid) = start();
    let f = Fake::default();
    finished(
        &f,
        7,
        &[("alpha/linux", "cancelled"), ("beta/linux", "cancelled")],
        &[],
    );
    f.run(7, "completed", "cancelled", "tipsha", "workflow_dispatch");
    let mut r = row();
    r.follow = following(7, 500);
    let said = follow_all(&d, pid, &spec(6), &f, &mut r);
    assert!(said[0].contains("cancelled"), "{said:?}");
    assert!(r.follow.is_empty());
    assert!(
        f.calls().iter().all(|c| !c.starts_with("rerun")),
        "{:?}",
        f.calls()
    );
    assert!(tasks(&d).is_empty());
}

#[test]
fn a_real_failure_on_the_current_head_is_rerun_once() {
    let (_s, d, pid) = start();
    let f = Fake::default();
    finished(
        &f,
        7,
        &[("alpha/linux", "failure")],
        &[("alpha/linux", "failure")],
    );
    let mut r = row();
    r.follow = following(7, 500);
    let said = follow_all(&d, pid, &spec(6), &f, &mut r);
    assert!(said[0].contains("rerunning"), "{said:?}");
    assert_eq!(f.calls().iter().filter(|c| *c == "rerun 7").count(), 1);
}

#[test]
fn failures_on_a_commit_develop_has_left_are_superseded_and_a_new_run_is_dispatched() {
    use mason_daemon::ci_schedule::dispatch_as;
    let (_s, d, pid) = start();
    let f = Fake::default();
    finished(
        &f,
        7,
        &[("alpha/linux", "failure")],
        &[("alpha/linux", "failure")],
    );
    let mut r = row();
    r.follow = following(7, 500);
    let new_head = repo_at("newsha", None);
    let say = follow(&d, pid, &spec(6), "nightly", &f, &new_head, &mut r, 1_000);
    assert!(say.contains("superseded"), "{say}");
    assert!(r.follow.is_empty());
    assert!(
        f.calls().iter().all(|c| !c.starts_with("rerun")),
        "{:?}",
        f.calls()
    );
    assert!(tasks(&d).is_empty());
    let said = dispatch_as(
        &d,
        pid,
        &spec(6),
        &f,
        &new_head,
        &mut r,
        2_000,
        &asked("nightly", false),
    );
    assert!(said.contains("dispatched"), "{said}");
    assert_eq!(dispatches(&f), 1);
}

#[test]
fn a_manual_run_cancels_the_rerun_of_an_outdated_commit_but_respects_one_of_the_head() {
    use mason_daemon::ci_schedule::take_over_outdated;
    let (_s, d, pid) = start();
    let f = Fake::default();
    f.run(7, "in_progress", "", "tipsha", "workflow_dispatch");
    let mut r = row();
    r.follow = encode(&Follow {
        run_id: 7,
        phase: Phase::Await2,
        at: 500,
        before: vec![],
        failures: vec![],
    });
    let ci = spec(6);
    // The rerun is of the current head: left alone ("already running").
    let head = repo_at("tipsha", None);
    assert!(take_over_outdated(&d, pid, &ci, "nightly", &f, &head, &mut r).is_none());
    assert!(!r.follow.is_empty());
    assert!(f.calls().iter().all(|c| !c.starts_with("cancel")));
    // Develop has moved: the rerun is cancelled and the follow dropped.
    let moved = repo_at("newsha", None);
    let said = take_over_outdated(&d, pid, &ci, "nightly", &f, &moved, &mut r).unwrap();
    assert!(said.contains("cancelled the rerun"), "{said}");
    assert!(r.follow.is_empty());
    assert!(f.calls().contains(&"cancel 7".to_string()));
}

#[test]
fn a_full_run_is_deferred_while_the_pool_is_over_its_share_and_a_forced_run_is_not() {
    use mason_daemon::ci_schedule::dispatch_as;
    let (_s, d, pid) = start();
    let f = Fake::default();
    let ci = spec(6);
    let mut r = row();
    // Other workflows hold 8 of the pool's units; the share is 0%.
    d.broker.set_limit("gha_full_share", 0).unwrap();
    d.broker.set_other_jobs(mason_daemon::sched::OtherJobs {
        gha_running: 8,
        ..Default::default()
    });
    let say = dispatch_as(
        &d,
        pid,
        &ci,
        &f,
        &repo_at("tip1", None),
        &mut r,
        100,
        &asked("nightly", false),
    );
    assert!(say.starts_with("deferred: "), "{say}");
    assert_eq!(dispatches(&f), 0);
    assert!(d.store.full_tests("scratch", "nightly").unwrap().is_empty());
    assert!(r.follow.is_empty());
    // Forced: dispatched regardless.
    let say = dispatch_as(
        &d,
        pid,
        &ci,
        &f,
        &repo_at("tip1", None),
        &mut r,
        200,
        &asked("manual", true),
    );
    assert!(say.contains("dispatched"), "{say}");
    assert_eq!(dispatches(&f), 1);
    assert_eq!(d.store.full_tests("scratch", "nightly").unwrap().len(), 1);
}

#[test]
fn a_full_run_goes_without_its_macos_legs_while_the_macos_pool_is_taken_and_says_why() {
    use mason_daemon::ci_schedule::dispatch_as;
    let (_s, d, pid) = start();
    let f = Fake::default();
    let ci = spec(6);
    let mut r = row();
    // No macOS runner is free: the run still goes, without its macOS legs.
    d.broker.set_other_jobs(mason_daemon::sched::OtherJobs {
        macos_running: 5,
        ..Default::default()
    });
    let say = dispatch_as(
        &d,
        pid,
        &ci,
        &f,
        &repo_at("tip1", None),
        &mut r,
        100,
        &asked("nightly", false),
    );
    assert!(say.contains("dispatched"), "{say}");
    let call = f
        .calls()
        .into_iter()
        .find(|c| c.starts_with("dispatch"))
        .unwrap();
    assert!(call.contains("\"macos\", \"false\""), "{call}");
    assert!(call.contains("\"max_macos_runners\", \"2\""), "{call}");
    let rows = d.store.full_tests("scratch", "nightly").unwrap();
    assert!(
        rows[0]
            .note
            .contains("macOS legs left out: a task waits for a macOS runner"),
        "{}",
        rows[0].note
    );
}

#[test]
fn a_full_run_keeps_its_macos_legs_when_the_macos_pool_is_free() {
    use mason_daemon::ci_schedule::dispatch_as;
    let (_s, d, pid) = start();
    let f = Fake::default();
    let mut r = row();
    let say = dispatch_as(
        &d,
        pid,
        &spec(6),
        &f,
        &repo_at("tip1", None),
        &mut r,
        100,
        &asked("nightly", false),
    );
    assert!(say.contains("dispatched"), "{say}");
    let call = f
        .calls()
        .into_iter()
        .find(|c| c.starts_with("dispatch"))
        .unwrap();
    assert!(call.contains("\"macos\", \"true\""), "{call}");
    assert!(call.contains("\"max_macos_runners\", \"2\""), "{call}");
    assert!(d.store.full_tests("scratch", "nightly").unwrap()[0]
        .note
        .is_empty());
}

// ---- narrowing past a ticketed red (s1323) -------------------------------------------------

/// Echoes the cargo words it is run with into the log named by `$1`.
const NARROW: &str = r#"#!/bin/sh
log="$1"; shift
echo "$*" >> "$log"
echo "1..1"
echo "ok 1 - ran"
"#;

/// A project whose batch tier narrows `cargo` over a two-crate workspace, with a full-test
/// schedule behind it. `log` collects what each run of the suite was asked to run.
fn narrowing_world(log: &std::path::Path) -> lw::W {
    narrowing_world_on(
        log,
        "[schedule.nightly]\nkind = \"ci\"\nworkflow = \"full.yml\"\nrun_name = \"Full\"\nwhen_quiet = \"24h\"\n",
    )
}

/// As [`narrowing_world`] with this schedule.
fn narrowing_world_on(log: &std::path::Path, text: &str) -> lw::W {
    let def = format!(
        r#"schema = 1
start = "develop"

[step.develop]
type = "agent"
category = "developing"
next = "land"

[step.land]
type = "landing"
category = "landing"
on_red = "develop"
max_rounds = 3

[impact]
"crates/**" = ["cargo"]

[suite.cargo]
command = "sh narrow.sh {log} whole"
dev_command = "sh narrow.sh {log} {{tests_for_change}}"
parser = "tap"
min_tests = 1
level = "unit"
"#,
        log = log.display()
    );
    let landing =
        "window = \"1s\"\n[[tier]]\nname = \"batch\"\nsuites = [\"cargo\"]\nnarrow = true\n";
    let schedule = |_: &Scratch| text.to_string();
    let manifest =
        |n: &str| format!("[package]\nname = \"{n}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
    let (a, b) = (manifest("a"), manifest("b"));
    lw::world_with(
        landing,
        &schedule,
        &[
            (".mason/mason.toml", &def),
            ("narrow.sh", NARROW),
            (
                "Cargo.toml",
                "[workspace]\nresolver = \"2\"\nmembers = [\"crates/*\"]\n",
            ),
            ("crates/a/Cargo.toml", &a),
            ("crates/a/src/lib.rs", ""),
            ("crates/b/Cargo.toml", &b),
            ("crates/b/src/lib.rs", ""),
        ],
    )
}

/// A full test of `tipsha` whose jobs `test/linux` and `windows` are red on both attempts.
fn red_full_test(d: &Arc<Daemon>, pid: ProjectId) {
    d.store
        .add_full_test(&mason_store::FullTestRow {
            project: "scratch".into(),
            schedule: "nightly".into(),
            commit: "tipsha".into(),
            trigger: "nightly".into(),
            started_ms: 1,
            ..Default::default()
        })
        .unwrap();
    let f = Fake::default();
    let red = [("test/linux", "failure"), ("windows", "failure")];
    finished(&f, 9, &red, &red);
    // The rerun's jobs are 950 and 951.
    f.logs.lock().unwrap().insert(
        950,
        "test tests::broke ... FAILED\nerror: test failed, to rerun pass `-p b --lib`".into(),
    );
    let mut r = row();
    r.follow = following(9, 500);
    follow_all(d, pid, &spec(6), &f, &mut r);
}

fn gate(d: &Arc<Daemon>, pid: ProjectId) -> mason_core::full_test::Gate {
    let cfg = mason_daemon::landing::load_config(d, pid).unwrap();
    mason_daemon::landing::batch_gate(d, d.project(pid).unwrap(), &cfg).unwrap()
}

#[test]
fn a_batch_past_a_ticketed_red_runs_the_narrowed_selection_plus_the_red_tests() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("ran");
    let w = narrowing_world(&log);
    let pid = w.d.project_id_by_name("scratch").unwrap();
    red_full_test(&w.d, pid);
    let rows = w.d.store.full_tests("scratch", "nightly").unwrap();
    assert_eq!(rows[0].verdict, "red");
    assert!(rows[0].red.contains("-p b --lib"), "{}", rows[0].red);
    let filed: Vec<u64> = tasks(&w.d).iter().map(|t| t.id.0).collect();
    assert_eq!(filed.len(), 2, "one ticket a red group");
    let t = w.task("one", &[("crates/a/src/lib.rs", "// changed\n")]);
    wait_for("the task to land", 120, || w.landed(t));
    let ran = std::fs::read_to_string(&log).unwrap();
    assert!(!ran.contains("whole"), "{ran}");
    assert!(ran.lines().any(|l| l.contains("-p a")), "{ran}");
    assert!(
        ran.lines().any(|l| l == "-p b --lib -- tests::broke"),
        "{ran}"
    );
    wait_for("the batch note", 30, || {
        w.d.store
            .batches(Some("scratch"), 10)
            .unwrap()
            .iter()
            .any(|b| {
                b.note.contains("every red job has an open ticket")
                    && filed.iter().all(|n| b.note.contains(&format!("(#{n})")))
            })
    });
}

#[test]
fn a_red_job_is_ticketed_by_an_open_task_the_ci_watch_or_a_quarantine_and_else_runs_whole() {
    use mason_core::full_test::Gate;
    let dir = tempfile::tempdir().unwrap();
    let w = narrowing_world(&dir.path().join("ran"));
    let pid = w.d.project_id_by_name("scratch").unwrap();
    // A red with its jobs recorded and nothing filed for them.
    let id =
        w.d.store
            .add_full_test(&mason_store::FullTestRow {
                project: "scratch".into(),
                schedule: "nightly".into(),
                commit: "tipsha".into(),
                trigger: "nightly".into(),
                started_ms: 1,
                ..Default::default()
            })
            .unwrap();
    w.d.store
        .set_full_test_red(
            id,
            r#"[{"workflow":"CI","job":"windows","group":"windows","signatures":[]},
                {"workflow":"CI","job":"test/linux","group":"test","signatures":["-p b --lib","tests::broke"]}]"#,
        )
        .unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    w.d.store.finish_full_test(id, now, "red", "").unwrap();
    let whole = |why: &str| match gate(&w.d, pid) {
        Gate::Whole(w) => assert!(w.contains(why), "{w}"),
        g => panic!("not whole: {g:?}"),
    };
    whole("no open ticket for CI/windows, CI/test/linux");
    // The CI watch holds an open task for one job.
    let held = file_task(&w.d, "the windows build");
    let state = format!(
        r#"{{"workflows":{{"CI":{{"last_run":1,"jobs":{{"windows":{{"red":true,"ticket":{}}}}}}}}}}}"#,
        held.0
    );
    w.d.store
        .put_ci_watch_state("scratch", &state, now)
        .unwrap();
    whole("no open ticket for CI/test/linux");
    // The other job's one failing test is quarantined.
    w.d.store
        .put_quarantine("cargo", "tests::broke", "owner", now + 3_600_000, "", now)
        .unwrap();
    let Gate::NarrowPlus(jobs) = gate(&w.d, pid) else {
        panic!("not NarrowPlus: {:?}", gate(&w.d, pid));
    };
    let held = format!("#{}", held.0);
    assert_eq!(jobs[0].ticket.as_deref(), Some(held.as_str()));
    assert_eq!(
        jobs[1].ticket.as_deref(),
        Some("quarantine of tests::broke")
    );
    // Without the quarantine, an open task whose title names the test stands behind it.
    w.d.store
        .remove_quarantine("cargo", "tests::broke")
        .unwrap();
    whole("no open ticket for CI/test/linux");
    file_task(&w.d, "tests::broke fails on main");
    assert!(matches!(gate(&w.d, pid), Gate::NarrowPlus(_)));
}

// ---- a batch asks for the full test that would let it narrow (s1471) ------------------------

const SUITES_SCHEDULE: &str =
    "[schedule.nightly]\nkind = \"suites\"\nsuites = [\"cargo\"]\nwhen_quiet = \"24h\"\n";

/// A finished red full test of an older commit, with `red` as its red jobs ("" for none).
fn old_red(d: &Arc<Daemon>, red: &str) {
    old_red_aged(d, red, 0);
}

/// As [`old_red`], finished `age_ms` ago.
fn old_red_aged(d: &Arc<Daemon>, red: &str, age_ms: u64) {
    let id = d
        .store
        .add_full_test(&mason_store::FullTestRow {
            project: "scratch".into(),
            schedule: "nightly".into(),
            commit: "oldsha".into(),
            trigger: "nightly".into(),
            started_ms: 1,
            ..Default::default()
        })
        .unwrap();
    if !red.is_empty() {
        d.store.set_full_test_red(id, red).unwrap();
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    d.store
        .finish_full_test(id, now - age_ms, "red", "")
        .unwrap();
}

fn asked_rows(d: &Arc<Daemon>) -> Vec<mason_store::FullTestRow> {
    let mut rows = d.store.full_tests("scratch", "nightly").unwrap();
    rows.retain(|r| r.trigger == "batch");
    rows
}

fn batch_noted(w: &lw::W, say: &str) -> bool {
    w.d.store
        .batches(Some("scratch"), 10)
        .unwrap()
        .iter()
        .any(|b| b.note.contains(say))
}

#[test]
fn a_red_with_no_jobs_on_record_asks_for_one_full_test_of_a_tip() {
    use mason_daemon::ci_schedule::request_full;
    let dir = tempfile::tempdir().unwrap();
    let w = narrowing_world_on(&dir.path().join("ran"), SUITES_SCHEDULE);
    let pid = w.d.project_id_by_name("scratch").unwrap();
    old_red(&w.d, "");
    assert!(matches!(
        gate(&w.d, pid),
        mason_core::full_test::Gate::WholeUntilNewer(_)
    ));
    let p = w.d.project(pid).unwrap();
    let first = request_full(&w.d, p).unwrap();
    assert!(first.starts_with("requested a full test of"), "{first}");
    let second = request_full(&w.d, p).unwrap();
    assert!(!second.starts_with("requested"), "{second}");
    wait_for("the requested full test", 120, || {
        asked_rows(&w.d).iter().any(|r| r.finished_ms > 0)
    });
    let third = request_full(&w.d, p).unwrap();
    assert!(third.contains("ended green"), "{third}");
    assert_eq!(asked_rows(&w.d).len(), 1);
}

#[test]
fn forming_a_batch_past_an_unrecorded_red_starts_a_full_test_and_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let w = narrowing_world_on(&dir.path().join("ran"), SUITES_SCHEDULE);
    old_red(&w.d, "");
    let t = w.task("one", &[("crates/a/src/lib.rs", "// changed\n")]);
    wait_for("the task to land", 120, || w.landed(t));
    wait_for("the batch note", 30, || {
        batch_noted(&w, "requested a full test of the base tip")
    });
    wait_for("the requested full test", 120, || {
        asked_rows(&w.d).iter().any(|r| r.finished_ms > 0)
    });
    assert_eq!(asked_rows(&w.d).len(), 1);
}

#[test]
fn a_batch_past_an_old_unticketed_red_asks_for_a_full_test() {
    let dir = tempfile::tempdir().unwrap();
    let w = narrowing_world_on(&dir.path().join("ran"), SUITES_SCHEDULE);
    old_red_aged(
        &w.d,
        r#"[{"workflow":"CI","job":"windows","group":"windows","signatures":[]}]"#,
        40 * 3_600_000,
    );
    let t = w.task("one", &[("crates/a/src/lib.rs", "// changed\n")]);
    wait_for("the task to land", 120, || w.landed(t));
    wait_for("the batch note", 30, || {
        batch_noted(&w, "requested a full test of the base tip")
    });
    wait_for("the requested full test", 120, || {
        asked_rows(&w.d).iter().any(|r| r.finished_ms > 0)
    });
}

#[test]
fn a_batch_past_an_unticketed_red_asks_for_no_full_test() {
    let dir = tempfile::tempdir().unwrap();
    let w = narrowing_world_on(&dir.path().join("ran"), SUITES_SCHEDULE);
    old_red(
        &w.d,
        r#"[{"workflow":"CI","job":"windows","group":"windows","signatures":[]}]"#,
    );
    let t = w.task("one", &[("crates/a/src/lib.rs", "// changed\n")]);
    wait_for("the task to land", 120, || w.landed(t));
    wait_for("the batch note", 30, || {
        batch_noted(&w, "no open ticket for CI/windows")
    });
    assert!(!batch_noted(&w, "requested"));
    assert!(asked_rows(&w.d).is_empty());
}

fn open_row_of(d: &Arc<Daemon>, commit: &str, started: u64) -> u64 {
    d.store
        .add_full_test(&mason_store::FullTestRow {
            project: "scratch".into(),
            schedule: "nightly".into(),
            commit: commit.into(),
            trigger: "nightly".into(),
            started_ms: started,
            ..Default::default()
        })
        .unwrap()
}

#[test]
fn a_red_run_superseded_by_a_moved_tip_is_a_finished_red_full_test_with_its_jobs() {
    let (_s, d, pid) = start();
    open_row_of(&d, "tipsha", 1);
    let f = Fake::default();
    let red = [("alpha/linux", "failure"), ("beta/linux", "failure")];
    finished(&f, 7, &red, &red);
    let mut r = row();
    r.follow = following(7, 500);
    let said = follow(
        &d,
        pid,
        &spec(6),
        "nightly",
        &f,
        &repo_at("newsha", None),
        &mut r,
        1_000,
    );
    assert!(said.contains("superseded"), "{said}");
    assert!(f.calls().iter().all(|c| !c.starts_with("rerun")));
    assert!(tasks(&d).is_empty());
    let rows = d.store.full_tests("scratch", "nightly").unwrap();
    assert_eq!(rows[0].verdict, "red");
    assert!(rows[0].finished_ms > 0);
    assert!(rows[0].link.ends_with("/7"), "{}", rows[0].link);
    assert!(rows[0].note.contains("not rerun"), "{}", rows[0].note);
    assert!(rows[0].red.contains("alpha/linux"), "{}", rows[0].red);
    assert!(rows[0].red.contains("beta/linux"), "{}", rows[0].red);
}

#[test]
fn a_cancelled_run_still_ends_cut_off_and_says_why() {
    let (_s, d, pid) = start();
    open_row_of(&d, "tipsha", 1);
    let f = Fake::default();
    finished(&f, 7, &[("alpha/linux", "cancelled")], &[]);
    f.run(7, "completed", "cancelled", "tipsha", "workflow_dispatch");
    let mut r = row();
    r.follow = following(7, 500);
    follow_all(&d, pid, &spec(6), &f, &mut r);
    let rows = d.store.full_tests("scratch", "nightly").unwrap();
    assert_eq!(rows[0].verdict, "cut off");
    assert!(rows[0].note.contains("cancelled"), "{}", rows[0].note);
}

#[test]
fn finishing_the_older_run_leaves_a_newer_open_row_open() {
    let (_s, d, pid) = start();
    open_row_of(&d, "tipsha", 1);
    let newer = open_row_of(&d, "newersha", 2);
    let f = Fake::default();
    let red = [("alpha/linux", "failure")];
    finished(&f, 7, &red, &red);
    let mut r = row();
    r.follow = following(7, 500);
    follow(
        &d,
        pid,
        &spec(6),
        "nightly",
        &f,
        &repo_at("newsha", None),
        &mut r,
        1_000,
    );
    let rows = d.store.full_tests("scratch", "nightly").unwrap();
    let n = rows.iter().find(|x| x.id == newer).unwrap();
    assert_eq!(n.finished_ms, 0);
    assert!(n.verdict.is_empty());
    let o = rows.iter().find(|x| x.commit == "tipsha").unwrap();
    assert_eq!(o.verdict, "red");
}
