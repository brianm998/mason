// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 1699 (decision 1847): a train builds by itself, nightly and when its queue drains. A
//! scratch project with an origin, the fake provider and a clock the test moves; nothing
//! sleeps. The `exit_` tests are run by scripts/exit/s2072.sh. The `after_run` tests (decision
//! 3988) give the workflow's runs from a list in place of GitHub.

use crate::support::lw::*;
use crate::support::release_fake::{FakeRelease, Scenario};
use crate::support::*;
use mason_adapters::github::WorkflowRun;
use mason_core::*;
use mason_daemon::config::ProjectCfg;
use mason_daemon::release_schedule;
use mason_daemon::releases::ci_read::CiReading;
use mason_daemon::releases::commands::Kit;
use mason_daemon::releases::githost::Judge;
use mason_daemon::schedule::{self, Spec};
use mason_releases::release_run::Ci;
use mason_releases::Train;
use mason_store::ScheduleRow;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub(crate) const MIN: u64 = 60_000;
pub(crate) const HOUR: u64 = 60 * MIN;
pub(crate) const DAY: u64 = 24 * HOUR;

const TRAIN: &str = r#"# SPDX-License-Identifier: GPL-3.0-or-later
schema = 1

[[train]]
name = "scratch"
tag = "v{version}-{build}"
provider = "github-actions"
destinations = [{ kind = "github-draft" }]

[train.version]
scheme = "semver"
files = [{ path = "VERSION", pattern = '^(\d+\.\d+\.\d+)$' }]

[train.build]
files = [{ path = "BUILD", pattern = '^(\d+)$' }]

[train.github]
workflows = [{ file = ".github/workflows/release.yml", required = true }]
"#;

pub(crate) const SCHEDULES: &str = r#"
[schedule.night]
kind = "release"
at = "02:30"

[schedule.drain]
kind = "release"
when_drained = true
settle = "10m"
min_gap = "1h"
"#;

/// CI is green on every commit but those listed.
#[derive(Default)]
pub(crate) struct Green {
    pub(crate) not: Mutex<Vec<(String, Ci)>>,
    pub(crate) base_red: Mutex<bool>,
    /// CI is still running on every commit.
    pub(crate) pending: Mutex<bool>,
    /// CI is still running on these commits.
    pub(crate) running: Mutex<Vec<String>>,
    pub(crate) listings: Mutex<Vec<Vec<String>>>,
}

impl Judge for Green {
    fn base_red(&self) -> Result<bool, String> {
        Ok(*self.base_red.lock().unwrap())
    }
    fn ci(&self, sha: &str) -> Result<Ci, String> {
        let not = self.not.lock().unwrap();
        Ok(not
            .iter()
            .find(|(s, _)| s == sha)
            .map_or(Ci::Green, |(_, c)| c.clone()))
    }
    fn ci_reading(&self, sha: &str) -> Result<CiReading, String> {
        if *self.pending.lock().unwrap() || self.running.lock().unwrap().iter().any(|s| s == sha) {
            let mut r = CiReading::plain(Ci::Unknown).with_why("still running (CI)");
            r.pending = true;
            return Ok(r);
        }
        self.ci(sha).map(CiReading::plain)
    }
    fn branch_ci(&self, branch: &str, shas: &[String]) -> Result<Vec<CiReading>, String> {
        assert_eq!(branch, "main");
        self.listings.lock().unwrap().push(shas.to_vec());
        shas.iter().map(|s| self.ci_reading(s)).collect()
    }
    fn secret_missing(&self, _t: &Train) -> Result<Option<String>, String> {
        Ok(None)
    }
}

pub(crate) struct T {
    pub(crate) w: W,
    pub(crate) fake: Arc<FakeRelease>,
    pub(crate) judge: Arc<Green>,
    /// The simulated midnight (UTC) the test's days start from.
    pub(crate) t0: u64,
}

fn rig() -> T {
    rig_of(SCHEDULES, &["night", "drain"])
}

fn rig_of(schedules: &'static str, names: &[&str]) -> T {
    rig_with(schedules, names, &|_| {})
}

/// As `rig_of`, with more of the daemon's configuration.
pub(crate) fn rig_with(
    schedules: &str,
    names: &[&str],
    cfg: &dyn Fn(&mut mason_daemon::config::DaemonConfig),
) -> T {
    let w = world_cfg(
        "mode = \"direct\"\nwindow = \"30s\"\n",
        &|_| schedules.to_string(),
        &|c| {
            c.owner_names = vec!["brian".into()];
            cfg(c);
        },
    );
    w.s.push_files(
        &[
            (".mason/release.toml", TRAIN),
            ("VERSION", "0.1.0\n"),
            ("BUILD", "0\n"),
        ],
        "release setup",
    );
    sync(&w);
    let fake = Arc::new(FakeRelease::new());
    let judge = Arc::new(Green::default());
    w.d.release_cmds.set_kit(Some(Kit {
        provider: fake.clone(),
        judge: judge.clone(),
        poll: Duration::from_millis(5),
    }));
    // A UTC midnight at least two hours ahead: the night window opens an hour before `t0`, and it
    // must open after every record the real clock stamps, at any time of day.
    let real = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let t0 = ((real + 2 * HOUR) / DAY + 1) * DAY;
    // The rows the tick would have made when the schedules were first seen.
    for name in names {
        w.d.store
            .put_schedule(&ScheduleRow {
                name: format!("scratch/{name}"),
                project: "scratch".into(),
                kind: "release".into(),
                every_ms: DAY,
                last_run: real,
                ..Default::default()
            })
            .unwrap();
    }
    T { w, fake, judge, t0 }
}

/// What a landing does right after its push (#2587): the local base follows the remote's, by
/// fast-forward. The test's pushes stand in for landings, and the schedule reads the train from
/// the local base before any build runs; the runner's own sync is covered by the gate.
pub(crate) fn sync(w: &W) {
    mason_landing::promote::sync_after_promote(&w.s.repo, Some("origin"), "main");
}

impl T {
    fn spec(&self, name: &str) -> (ProjectCfg, Spec) {
        let pid = self.w.d.project_id_by_name("scratch").unwrap();
        let pc = self.w.d.project(pid).unwrap().clone();
        let spec = pc
            .schedules()
            .into_iter()
            .find(|s| s.name == name)
            .expect("the schedule loaded");
        (pc, spec)
    }

    /// One tick of the schedule at `now`: ask, and run it when it is due, as the tick does.
    pub(crate) fn tick(&self, name: &str, now: u64) -> Option<String> {
        let (pc, spec) = self.spec(name);
        let row = self.w.d.store.schedule(&format!("scratch/{name}")).unwrap();
        let row = row.unwrap();
        release_schedule::look_at(&self.w.d, &pc, &spec, &row, now, 0)?;
        Some(schedule::run_at(&self.w.d, &pc, &spec, now))
    }

    pub(crate) fn outlook(&self, name: &str) -> String {
        let row = self.w.d.store.schedule(&format!("scratch/{name}")).unwrap();
        release_schedule::outlook_of(&self.w.d, &row.unwrap())
            .as_str()
            .unwrap_or_default()
            .to_string()
    }

    pub(crate) fn records(&self) -> Vec<BuildRecord> {
        let mut v: Vec<_> = self
            .w
            .d
            .world()
            .unwrap()
            .releases
            .values()
            .cloned()
            .collect();
        v.sort_by_key(|r| r.build);
        v
    }

    pub(crate) fn until(&self, build: u64, outcome: ReleaseOutcome) {
        wait_for(&format!("build {build} to be {outcome:?}"), 60, || {
            self.records()
                .iter()
                .any(|r| r.build == build && r.outcome == Some(outcome))
        });
    }

    fn land(&self, what: &str) {
        self.w.s.push_files(&[(what, "x\n")], what);
        sync(&self.w);
    }
}

#[test]
fn exit_a_nightly_and_a_drain_build_privately_and_exactly_twice() {
    let t = rig();
    t.fake.script(Scenario::Ready);
    // Before its time, nothing.
    assert_eq!(t.tick("night", t.t0 + 2 * HOUR + 29 * MIN), None);
    // At 02:30 the first build starts, by the nightly trigger.
    let said = t.tick("night", t.t0 + 2 * HOUR + 30 * MIN).expect("due");
    assert!(said.starts_with("started build 1 (nightly)"), "{said}");
    t.until(1, ReleaseOutcome::Ready);
    // Not again that night, and nothing new has landed, so no other trigger builds either.
    assert_eq!(t.tick("night", t.t0 + 2 * HOUR + 35 * MIN), None);
    assert!(
        t.outlook("night").starts_with("nothing new since build 1"),
        "{}",
        t.outlook("night")
    );
    assert_eq!(t.records().len(), 1);
    // Something lands. The queue is empty: it must stay so for the settle time.
    t.land("feature.txt");
    let at = t.t0 + 4 * HOUR;
    assert_eq!(t.tick("drain", at), None);
    assert_eq!(t.outlook("drain"), "next build in about 10 min");
    assert_eq!(t.tick("drain", at + 9 * MIN), None);
    t.fake.script(Scenario::Ready);
    let said = t.tick("drain", at + 10 * MIN).expect("settled");
    assert!(said.starts_with("started build 2 (drained)"), "{said}");
    t.until(2, ReleaseOutcome::Ready);
    // Nothing more, the same night or the same drain.
    assert_eq!(t.tick("drain", at + 30 * MIN), None);
    assert_eq!(t.tick("night", t.t0 + 5 * HOUR), None);
    let recs = t.records();
    let got: Vec<(u64, &str, ReleaseVisibility)> = recs
        .iter()
        .map(|r| (r.build, r.trigger.as_str(), r.visibility))
        .collect();
    assert_eq!(got.len(), 2, "{got:?}");
    assert_eq!((got[0].1, got[1].1), ("nightly", "drained"));
    assert!(
        got.iter().all(|g| g.2 != ReleaseVisibility::Public),
        "{got:?}"
    );
}

#[test]
fn exit_a_failed_build_is_held_until_something_lands() {
    let t = rig();
    t.fake.script(Scenario::FailedBeforeUpload);
    let said = t.tick("night", t.t0 + 2 * HOUR + 30 * MIN).expect("due");
    assert!(said.starts_with("started build 1 (nightly)"), "{said}");
    t.until(1, ReleaseOutcome::FailedBeforeUpload);
    // The hold is read from the records in the World, not kept in memory, so a restart keeps it
    // (not exercised with a real restart here).
    // The next night nothing is retried: nothing new.
    let night2 = t.t0 + DAY + 2 * HOUR + 31 * MIN;
    assert_eq!(t.tick("night", night2), None);
    assert!(
        t.outlook("night").starts_with("last build failed at "),
        "{}",
        t.outlook("night")
    );
    assert_eq!(t.tick("drain", night2 + HOUR), None);
    assert_eq!(t.tick("drain", night2 + 3 * HOUR), None);
    assert_eq!(t.records().len(), 1);
    // New work lands: the failed changes go out with it, on the next trigger.
    t.land("fix.txt");
    t.fake.script(Scenario::Ready);
    let said = t
        .tick("night", t.t0 + 2 * DAY + 2 * HOUR + 31 * MIN)
        .expect("due");
    assert!(said.starts_with("started build 2 (nightly)"), "{said}");
    t.until(2, ReleaseOutcome::Ready);
}

pub(crate) const AFTER: &str = r#"
[schedule.after]
kind = "release"
after_run = { workflow = "gherkin.yml", run_name = "Gherkin: full" }
min_gap = "1h"
"#;

const FULL: &str = "Gherkin: full";

/// The runs of `gherkin.yml`, as GitHub would list them.
#[derive(Default)]
pub(crate) struct List(Mutex<Vec<WorkflowRun>>, Mutex<Option<String>>);

impl release_schedule::Runs for List {
    fn runs(&self, workflow: &str, branch: &str) -> Result<Vec<WorkflowRun>, String> {
        assert_eq!((workflow, branch), ("gherkin.yml", "main"));
        match self.1.lock().unwrap().clone() {
            Some(why) => Err(why),
            None => Ok(self.0.lock().unwrap().clone()),
        }
    }
}

impl List {
    fn add(&self, sha: &str, title: &str, conclusion: Option<&str>) {
        let mut v = self.0.lock().unwrap();
        let id = v.len() as u64 + 1;
        v.push(WorkflowRun {
            id,
            sha: sha.into(),
            status: if conclusion.is_some() {
                "completed".into()
            } else {
                "in_progress".into()
            },
            conclusion: conclusion.map(String::from),
            title: title.into(),
            ..Default::default()
        });
    }

    pub(crate) fn green(&self, sha: &str) {
        self.add(sha, FULL, Some("success"));
    }
}

fn after_rig() -> (T, Arc<List>) {
    let t = rig_of(AFTER, &["after"]);
    let list = Arc::new(List::default());
    t.w.d.release_cmds.after_run.set_source(list.clone());
    (t, list)
}

impl T {
    pub(crate) fn origin(&self, args: &[&str]) -> String {
        sh(&self.w.s.origin, args).trim().to_string()
    }

    pub(crate) fn head(&self) -> String {
        self.origin(&["rev-parse", "main"])
    }
}

#[test]
fn after_run_builds_the_commit_that_passed_not_the_tip() {
    let (t, list) = after_rig();
    let a = t.head();
    list.green(&a);
    t.land("feature.txt");
    let b = t.head();
    // The base's red is about the tip; the pinned commit's own CI is green.
    *t.judge.base_red.lock().unwrap() = true;
    t.fake.script(Scenario::Ready);
    let said = t.tick("after", t.t0 + HOUR).expect("due");
    assert!(said.starts_with("started build 1 (after-run)"), "{said}");
    assert_eq!(
        t.outlook("after"),
        format!("starting a build of {}, which passed {FULL}", &a[..10])
    );
    t.until(1, ReleaseOutcome::Ready);
    let r = &t.records()[0];
    assert_eq!(
        (r.base_sha.as_str(), r.trigger.as_str()),
        (&*a, "after-run")
    );
    // The tag is on a bump commit whose only parent is A; only the tag reaches it.
    let parents = t.origin(&["rev-list", "--parents", "-n", "1", &r.tag]);
    let parents: Vec<&str> = parents.split_whitespace().collect();
    assert_eq!((parents.len(), parents[1]), (2, a.as_str()), "{parents:?}");
    assert_eq!(t.origin(&["show", &format!("{}:BUILD", r.tag)]), "1");
    assert_eq!(t.head(), b, "the base gets no commit");
    assert_eq!(t.origin(&["for-each-ref", "refs/mason"]), "");
}

#[test]
fn after_run_ignores_a_run_with_another_title_and_a_red_run() {
    let (t, list) = after_rig();
    let a = t.head();
    list.add(&a, "Gherkin: uiOutlierClickKeeps", Some("success"));
    list.add(&a, FULL, Some("failure"));
    list.add(&a, FULL, None);
    // Green, but not a commit of the base.
    list.green(&"0".repeat(40));
    assert_eq!(t.tick("after", t.t0 + HOUR), None);
    assert_eq!(t.outlook("after"), "waiting for a green Gherkin: full run");
    // An unreadable list waits and says so.
    *list.1.lock().unwrap() = Some("HTTP 502".into());
    assert_eq!(t.tick("after", t.t0 + 2 * HOUR), None);
    assert_eq!(
        t.outlook("after"),
        "waiting: cannot read the runs of gherkin.yml: HTTP 502"
    );
    assert!(t.records().is_empty());
}

#[test]
fn after_run_starts_one_build_per_green_commit() {
    let (t, list) = after_rig();
    list.green(&t.head());
    t.fake.script(Scenario::Ready);
    t.tick("after", t.t0 + HOUR).expect("due");
    t.until(1, ReleaseOutcome::Ready);
    sync(&t.w);
    let nothing = "nothing newer than build 1 has passed Gherkin: full";
    assert_eq!(t.tick("after", t.t0 + 3 * HOUR), None);
    assert_eq!(t.outlook("after"), nothing);
    // The release's own bump commit is nothing new, even when a run passes on it.
    list.green(&t.head());
    assert_eq!(t.tick("after", t.t0 + 4 * HOUR), None);
    assert_eq!(t.outlook("after"), nothing);
    // Something lands: not before a run passes on it.
    t.land("feature.txt");
    assert_eq!(t.tick("after", t.t0 + 5 * HOUR), None);
    let b = t.head();
    list.green(&b);
    t.fake.script(Scenario::FailedBeforeUpload);
    let said = t.tick("after", t.t0 + 6 * HOUR).expect("due");
    assert!(said.starts_with("started build 2 (after-run)"), "{said}");
    t.until(2, ReleaseOutcome::FailedBeforeUpload);
    assert_eq!(t.records()[1].base_sha, b);
    // A failed build is not tried again on its commit.
    assert_eq!(t.tick("after", t.t0 + 9 * HOUR), None);
    assert_eq!(t.records().len(), 2);
}

#[test]
fn a_pinned_build_is_refused_when_its_own_ci_is_not_green_and_spends_no_number() {
    let (t, list) = after_rig();
    let a = t.head();
    list.green(&a);
    for (ci, at, what) in [(Ci::Red, HOUR, "red"), (Ci::Unknown, 2 * HOUR, "unknown")] {
        *t.judge.not.lock().unwrap() = vec![(a.clone(), ci)];
        let said = t.tick("after", t.t0 + at).expect("due");
        let why = format!("not started: CI on {} is {what}", &a[..10]);
        assert!(said.contains(&why), "{said}");
        assert!(t.outlook("after").contains(&why), "{}", t.outlook("after"));
        assert!(t.records().is_empty());
    }
    // The next green run, on a commit whose CI is green, takes build 1.
    t.land("fix.txt");
    list.green(&t.head());
    t.fake.script(Scenario::Ready);
    let said = t.tick("after", t.t0 + 3 * HOUR).expect("due");
    assert!(said.starts_with("started build 1 (after-run)"), "{said}");
    t.until(1, ReleaseOutcome::Ready);
}
