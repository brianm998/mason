// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 4291 (decision 4124): the nightly release scheduler. The rig of `release_auto`: a
//! scratch project with an origin, the fake provider and a clock the test moves; nothing
//! sleeps. The window is the default 23:00 to 05:00 and the zone is UTC.

use crate::release_auto::{rig_with, sync, Green, HOUR, MIN, SCHEDULES, T};
use crate::support::release_fake::Scenario;
use crate::support::*;
use mason_core::*;
use mason_daemon::config::{DaemonConfig, ReleaseWindowMode as Mode};
use mason_daemon::release_night::{self, record};
use mason_daemon::releases::commands::{self, Kit, StartReq};
use std::sync::Arc;
use std::time::Duration;

pub(crate) const NIGHT: &str = r#"
[schedule.night]
kind = "release"
at = "02:30"
"#;

pub(crate) fn window(mode: Mode) -> impl Fn(&mut DaemonConfig) {
    move |c| c.release_window.mode = mode
}

/// A rig with one ticket landed, so there is something to build.
pub(crate) fn rig(mode: Mode) -> T {
    let t = rig_with(NIGHT, &["night"], &window(mode));
    ticket(&t, 1);
    t
}

/// The merge of task `n` lands on the scratch project.
pub(crate) fn ticket(t: &T, n: u64) {
    let file = format!("t{n}.txt");
    let subject = format!("Merge branch 'mason/scratch/t{n}'");
    t.w.s.push_files(&[(&file, "x\n")], &subject);
    sync(&t.w);
}

impl T {
    /// 23:00 before the simulated midnight, when the window opens.
    pub(crate) fn opens(&self) -> u64 {
        self.t0 - HOUR
    }

    pub(crate) fn night_tick(&self, now: u64) -> String {
        release_night::tick(&self.w.d, now, 0)
    }

    pub(crate) fn night_train(&self, key: &str) -> record::Train {
        let r = record::load(&self.w.d);
        r.nights
            .last()
            .expect("a night")
            .trains
            .get(key)
            .cloned()
            .unwrap_or_default()
    }

    pub(crate) fn line(&self) -> String {
        let row = self.w.d.store.schedule(release_night::ROW).unwrap();
        row.expect("the night's row").last_status
    }
}

#[test]
fn a_refusal_for_running_ci_is_tried_again_the_same_night() {
    let t = rig(Mode::On);
    t.fake.script(Scenario::Ready);
    *t.judge.pending.lock().unwrap() = true;
    let at = t.opens();
    // Asking to go first during the window still leaves CI in charge.
    release_night::requests::set(
        &t.w.d,
        release_night::requests::Ask::First,
        &["scratch".into()],
        at,
        0,
    )
    .unwrap();
    // The fixed time starts nothing by itself while the scheduler is on.
    assert_eq!(t.tick("night", t.t0 + 2 * HOUR + 30 * MIN), None);
    t.night_tick(at);
    assert!(t.records().is_empty(), "no number is spent on the refusal");
    assert!(t.line().contains("waiting: CI on"), "{}", t.line());
    assert_eq!(t.tick("night", at + MIN), None);
    assert!(
        t.outlook("night").starts_with("waiting: CI on"),
        "{}",
        t.outlook("night")
    );
    *t.judge.pending.lock().unwrap() = false;
    // Not before ten minutes have passed.
    t.night_tick(at + 9 * MIN);
    assert!(t.records().is_empty());
    t.night_tick(at + 10 * MIN);
    t.until(1, ReleaseOutcome::Ready);
    t.night_tick(at + 20 * MIN);
    let recs = t.records();
    assert_eq!(recs.len(), 1, "{recs:?}");
    assert_eq!((recs[0].build, recs[0].trigger.as_str()), (1, "nightly"));
    assert_eq!(
        t.night_train("scratch/scratch").outcome.as_deref(),
        Some("ready")
    );
}

/// A second project with its own origin, a ticket already landed and a nightly schedule.
pub(crate) fn second_project(t: &T) {
    let root = t.w.s.repo.parent().unwrap().to_path_buf();
    let (origin, repo) = (root.join("other.git"), root.join("other"));
    let path = |p: &std::path::Path| p.to_str().unwrap().to_string();
    sh(
        &root,
        &[
            "clone",
            "-q",
            "--bare",
            &path(&t.w.s.origin),
            &path(&origin),
        ],
    );
    sh(&root, &["clone", "-q", &path(&origin), &path(&repo)]);
    sh(&repo, &["config", "user.email", "t@example.invalid"]);
    sh(&repo, &["config", "user.name", "t"]);
    let file = t.w.s.config_dir.join("projects/scratch.toml");
    let toml = std::fs::read_to_string(file).unwrap();
    let toml = toml.replace(
        &format!("path = \"{}\"", path(&t.w.s.repo)),
        &format!("path = \"{}\"", path(&repo)),
    );
    std::fs::write(t.w.s.config_dir.join("projects/other.toml"), toml).unwrap();
}

/// Stop the daemon and start another over the same store and configuration.
pub(crate) fn restart(t: &mut T, extra: &dyn Fn(&mut DaemonConfig)) {
    t.w.d.shut_down();
    t.w.d = t.w.s.start_with(|c| {
        c.owner_names = vec!["brian".into()];
        extra(c);
    });
    mason_daemon::attention::pause(&t.w.d, "", "claims", "test", 3600).unwrap();
    t.w.d.release_cmds.set_kit(Some(Kit {
        provider: t.fake.clone(),
        judge: t.judge.clone() as Arc<Green>,
        poll: Duration::from_millis(5),
    }));
}

#[test]
fn two_projects_build_one_after_the_other_in_order() {
    let mut t = rig(Mode::On);
    second_project(&t);
    restart(&mut t, &|c| {
        c.release_window.mode = Mode::On;
        c.release_window.priority.insert("scratch".into(), 1);
        c.release_window.priority.insert("other".into(), 2);
    });
    t.fake.script(Scenario::Running);
    let at = t.opens();
    t.night_tick(at);
    t.night_tick(at + MIN);
    let order = record::load(&t.w.d).nights.last().unwrap().order.clone();
    assert_eq!(order, ["other/scratch", "scratch/scratch"]);
    let pid = |name: &str| t.w.d.project_id_by_name(name).unwrap();
    let recs = t.records();
    assert_eq!(recs.len(), 1, "one at a time: {recs:?}");
    assert_eq!(recs[0].project, pid("other"));
    // The first ends; the second takes its turn.
    t.fake.script(Scenario::Ready);
    wait_for("the first build to end", 60, || t.records()[0].finished());
    t.night_tick(at + 2 * MIN);
    wait_for("the second build", 60, || {
        t.records()
            .iter()
            .any(|r| r.project == pid("scratch") && r.finished())
    });
    assert_eq!(t.records().len(), 2);
}

#[test]
fn watch_records_and_starts_nothing() {
    let t = rig(Mode::Watch);
    let at = t.opens();
    t.night_tick(at);
    t.night_tick(at + 30 * MIN);
    assert!(t.records().is_empty());
    let seen = t.night_train("scratch/scratch");
    assert_eq!(
        (seen.would_at, seen.started_at, seen.tickets),
        (Some(at), None, 1)
    );
    assert_eq!(
        t.line(),
        "watch, tonight: scratch/scratch would start at 23:00"
    );
    // The fixed time still starts its build.
    t.fake.script(Scenario::Ready);
    assert!(t.tick("night", t.t0 + 2 * HOUR + 30 * MIN).is_some());
    t.until(1, ReleaseOutcome::Ready);
}

#[test]
fn off_keeps_the_fixed_times() {
    let t = rig_with(SCHEDULES, &["night", "drain"], &window(Mode::Off));
    ticket(&t, 1);
    t.fake.script(Scenario::Ready);
    t.night_tick(t.opens());
    assert!(t.records().is_empty());
    assert!(record::load(&t.w.d).nights.is_empty());
    assert!(t.w.d.store.schedule(release_night::ROW).unwrap().is_none());
    let said = t.tick("night", t.t0 + 2 * HOUR + 30 * MIN).expect("due");
    assert!(said.starts_with("started build 1 (nightly)"), "{said}");
    t.until(1, ReleaseOutcome::Ready);
}

#[test]
fn a_restart_neither_repeats_nor_forgets_the_night() {
    let mut t = rig(Mode::On);
    t.fake.script(Scenario::Ready);
    let at = t.opens();
    t.night_tick(at);
    t.until(1, ReleaseOutcome::Ready);
    restart(&mut t, &window(Mode::On));
    // More lands: the train has had its turn all the same.
    ticket(&t, 2);
    t.night_tick(at + HOUR);
    assert_eq!(t.records().len(), 1);
    let r = record::load(&t.w.d);
    assert_eq!(r.nights.last().unwrap().order, ["scratch/scratch"]);
    let seen = t.night_train("scratch/scratch");
    assert_eq!((seen.started_at, seen.build), (Some(at), Some(1)));
    assert_eq!(seen.outcome.as_deref(), Some("ready"));
    assert_eq!(t.line(), "on, tonight: scratch/scratch build 1 ready");
}

#[test]
fn tickets_are_counted_from_the_last_ready_build() {
    let t = rig(Mode::Watch);
    let start = || {
        let req = StartReq {
            project: "scratch".into(),
            ..Default::default()
        };
        commands::start(&t.w.d, &req).expect("started");
    };
    t.fake.script(Scenario::Ready);
    start();
    t.until(1, ReleaseOutcome::Ready);
    ticket(&t, 2);
    t.fake.script(Scenario::FailedAfterUpload);
    start();
    t.until(2, ReleaseOutcome::FailedAfterUpload);
    ticket(&t, 3);
    t.night_tick(t.opens());
    // Tickets 2 and 3: the failed build between them took nothing off the count.
    assert_eq!(t.night_train("scratch/scratch").tickets, 2);
}
