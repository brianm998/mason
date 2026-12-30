// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 4298 (decision 4198): the nightly scheduler does not repeat the same failure every
//! night. The rig of `release_auto`: the fake provider and a clock the test moves; nothing
//! sleeps. An owner's `first` request has no source yet, so it is given to the rule itself.

use crate::release_auto::{rig_with, sync, DAY, HOUR, MIN, T};
use crate::support::release_fake::Scenario;
use crate::support::*;
use mason_adapter_api::release_provider::{
    AttemptedRun, FailedJob, RunFailures, NEVER_GOT_A_RUNNER,
};
use mason_core::release_night::Request;
use mason_core::*;
use mason_daemon::config::ReleaseWindowMode as Mode;
use mason_daemon::release_night::failures::{judge, Judged};
use mason_daemon::release_night::{self, record};
use mason_daemon::releases::commands::{self, StartReq};

const NIGHT: &str = r#"
[schedule.night]
kind = "release"
at = "02:30"
"#;

const JOB: &str = "macOS App Store";

fn rig() -> T {
    let t = rig_with(NIGHT, &["night"], &|c| c.release_window.mode = Mode::On);
    mason_daemon::attention::pause(&t.w.d, "", "claims", "test", 3600).unwrap();
    t
}

/// A ticket lands, so there is something to build and the failed build is no longer held.
fn ticket(t: &T, n: u64) {
    let file = format!("t{n}.txt");
    let subject = format!("Merge branch 'mason/scratch/t{n}'");
    t.w.s.push_files(&[(&file, "x\n")], &subject);
    sync(&t.w);
}

/// The next build fails: at `JOB`, or with `infra` for a reason that is not its own.
fn script_failure(t: &T, infra: Option<&str>) {
    t.fake.script(Scenario::FailedBeforeUpload);
    t.fake.set_failures(RunFailures {
        runs: vec![AttemptedRun {
            id: "900".into(),
            attempt: 1,
            failed: vec![FailedJob {
                name: JOB.into(),
                infra: infra.map(String::from),
                ..Default::default()
            }],
        }],
    });
}

fn tick(t: &T, night: u64, after: u64) {
    release_night::tick(&t.w.d, t.t0 - HOUR + night * DAY + after, 0);
}

/// Night `night` builds `build`, which fails; a second look follows its end.
fn failed_night(t: &T, night: u64, build: u64) {
    ticket(t, night + 1);
    script_failure(t, None);
    tick(t, night, 0);
    t.until(build, ReleaseOutcome::FailedBeforeUpload);
    tick(t, night, MIN);
}

fn alerts(t: &T) -> Vec<String> {
    let all = t.w.d.landing().attention().into_iter();
    all.filter(|a| a.0.contains(":release-repeat:"))
        .map(|a| a.2)
        .collect()
}

fn judged(t: &T, request: Request) -> Judged {
    let pid = t.w.d.project_id_by_name("scratch").unwrap();
    judge(&t.w.d.world().unwrap(), pid, "scratch", request)
}

fn fix_task(t: &T, build: u64) -> TaskId {
    let id = t.records()[build as usize - 1].id.0;
    let body = format!("Fix it.\n\nrelease-fix-of: {id}\n");
    file_task_as(&t.w.d, "fix", &body, false, TrustSource::Owner, false)
}

fn line(t: &T) -> String {
    let row = t.w.d.store.schedule(release_night::ROW).unwrap();
    row.expect("the night's row").last_status
}

#[test]
fn an_open_fix_task_skips_the_project_and_names_it() {
    let t = rig();
    failed_night(&t, 0, 1);
    let task = fix_task(&t, 1);
    ticket(&t, 2);
    script_failure(&t, None);
    tick(&t, 1, 0);
    assert_eq!(t.records().len(), 1);
    let want = format!("skipped: build 1 failed at {JOB}; #{} is fixing it", task.0);
    assert!(line(&t).ends_with(&want), "{}", line(&t));
    // Nothing can start, so the line says nothing about the unread runner counts.
    assert!(!line(&t).contains("runner counts"), "{}", line(&t));
    // The fix lands: an ordinary candidate again.
    t.w.d
        .emit(EventKind::ClosedNoChange {
            task,
            reason: "fixed".into(),
        })
        .unwrap();
    assert_eq!(judged(&t, Request::None), Judged::default());
    tick(&t, 2, 0);
    t.until(2, ReleaseOutcome::FailedBeforeUpload);
    // Even after two equal failures, a fix takes precedence over the repeat rule.
    let second = fix_task(&t, 2);
    tick(&t, 2, MIN);
    assert!(alerts(&t).is_empty());
    t.w.d
        .emit(EventKind::ClosedNoChange {
            task: second,
            reason: "fixed".into(),
        })
        .unwrap();
    tick(&t, 2, 2 * MIN);
    assert_eq!(judged(&t, Request::None), Judged::default());
    assert!(alerts(&t).is_empty());
}

#[test]
fn the_same_step_failing_twice_goes_last_with_one_alert() {
    let mut t = rig();
    failed_night(&t, 0, 1);
    assert!(alerts(&t).is_empty() && !judged(&t, Request::None).go_last);
    failed_night(&t, 1, 2);
    assert!(judged(&t, Request::None).go_last);
    tick(&t, 1, 2 * MIN);
    let said = alerts(&t);
    assert_eq!(said.len(), 1, "{said:?}");
    let want = format!("build 2 failed at {JOB}, 2 builds in a row");
    assert!(said[0].contains(&want), "{said:?}");
    // Beside another project of lower priority it still goes last.
    ticket(&t, 9);
    crate::release_night::second_project(&t);
    crate::release_night::restart(&mut t, &|c| {
        c.release_window.mode = Mode::Watch;
        c.release_window.priority.insert("scratch".into(), 2);
        c.release_window.priority.insert("other".into(), 1);
    });
    tick(&t, 2, 0);
    let order = record::load(&t.w.d).nights.last().unwrap().order.clone();
    assert_eq!(order, ["other/scratch", "scratch/scratch"]);
    assert_eq!(alerts(&t).len(), 1);
}

#[test]
fn a_ready_build_clears_the_alert() {
    let t = rig();
    failed_night(&t, 0, 1);
    failed_night(&t, 1, 2);
    assert_eq!(alerts(&t).len(), 1);
    ticket(&t, 3);
    t.fake.script(Scenario::Ready);
    tick(&t, 2, 0);
    t.until(3, ReleaseOutcome::Ready);
    tick(&t, 2, MIN);
    assert!(alerts(&t).is_empty(), "{:?}", alerts(&t));
    assert_eq!(judged(&t, Request::None), Judged::default());
    // The owner's clearing does the same, and starts the count again.
    failed_night(&t, 3, 4);
    failed_night(&t, 4, 5);
    assert_eq!(alerts(&t).len(), 1);
    commands::clear_failed(&t.w.d, "scratch", None).unwrap();
    tick(&t, 4, 2 * MIN);
    assert!(alerts(&t).is_empty(), "{:?}", alerts(&t));
    assert!(!judged(&t, Request::None).go_last);
}

#[test]
fn no_runner_and_gate_refusals_are_not_counted() {
    let t = rig();
    failed_night(&t, 0, 1);
    // No runner takes the next build.
    ticket(&t, 2);
    t.fake.refuse_rerun();
    script_failure(&t, Some(NEVER_GOT_A_RUNNER));
    tick(&t, 1, 0);
    t.until(2, ReleaseOutcome::FailedBeforeUpload);
    // The gate refuses the one after it.
    *t.judge.base_red.lock().unwrap() = true;
    let req = StartReq {
        project: "scratch".into(),
        ..Default::default()
    };
    assert!(commands::start(&t.w.d, &req).is_err());
    t.until(3, ReleaseOutcome::FailedBeforeUpload);
    *t.judge.base_red.lock().unwrap() = false;
    tick(&t, 1, MIN);
    assert_eq!(judged(&t, Request::None), Judged::default());
    assert!(alerts(&t).is_empty(), "{:?}", alerts(&t));
    // Neither broke the run: the next failure at the same job is the second.
    failed_night(&t, 2, 4);
    assert!(judged(&t, Request::None).go_last);
    let said = alerts(&t);
    assert!(said[0].contains("2 builds in a row"), "{said:?}");
}

#[test]
fn a_first_request_overrides_the_hold() {
    let t = rig();
    failed_night(&t, 0, 1);
    failed_night(&t, 1, 2);
    assert!(judged(&t, Request::None).go_last);
    assert_eq!(judged(&t, Request::First(0)), Judged::default());
    fix_task(&t, 2);
    assert!(judged(&t, Request::None).skip.is_some());
    assert_eq!(judged(&t, Request::First(0)), Judged::default());
}
