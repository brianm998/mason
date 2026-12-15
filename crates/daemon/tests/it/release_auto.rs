// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 1699 (decision 1847): a train builds by itself, nightly and when its queue drains. A
//! scratch project with an origin, the fake provider and a clock the test moves; nothing
//! sleeps. The `exit_` tests are run by scripts/exit/s2072.sh.

use crate::support::lw::*;
use crate::support::release_fake::{FakeRelease, Scenario};
use crate::support::*;
use mason_core::*;
use mason_daemon::config::ProjectCfg;
use mason_daemon::release_schedule;
use mason_daemon::releases::commands::Kit;
use mason_daemon::releases::githost::Judge;
use mason_daemon::schedule::{self, Spec};
use mason_releases::release_run::Ci;
use mason_releases::Train;
use mason_store::ScheduleRow;
use std::sync::Arc;
use std::time::Duration;

const MIN: u64 = 60_000;
const HOUR: u64 = 60 * MIN;
const DAY: u64 = 24 * HOUR;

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

const SCHEDULES: &str = r#"
[schedule.night]
kind = "release"
at = "02:30"

[schedule.drain]
kind = "release"
when_drained = true
settle = "10m"
min_gap = "1h"
"#;

struct Green;

impl Judge for Green {
    fn base_red(&self) -> Result<bool, String> {
        Ok(false)
    }
    fn ci(&self, _sha: &str) -> Result<Ci, String> {
        Ok(Ci::Green)
    }
    fn secret_missing(&self, _t: &Train) -> Result<Option<String>, String> {
        Ok(None)
    }
}

struct T {
    w: W,
    fake: Arc<FakeRelease>,
    /// The simulated midnight (UTC) the test's days start from.
    t0: u64,
}

fn rig() -> T {
    let w = world_cfg(
        "mode = \"direct\"\nwindow = \"30s\"\n",
        &|_| SCHEDULES.to_string(),
        &|c| {
            c.owner_names = vec!["brian".into()];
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
    w.d.release_cmds.set_kit(Some(Kit {
        provider: fake.clone(),
        judge: Arc::new(Green),
        poll: Duration::from_millis(5),
    }));
    // The next UTC midnight: after every record the real clock stamps, so gaps are positive.
    let real = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let t0 = (real / DAY + 1) * DAY;
    // The rows the tick would have made when the schedules were first seen.
    for name in ["night", "drain"] {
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
    T { w, fake, t0 }
}

/// What a landing does right after its push (#2587): the local base follows the remote's, by
/// fast-forward. The test's pushes stand in for landings, and the schedule reads the train from
/// the local base before any build runs; the runner's own sync is covered by the gate.
fn sync(w: &W) {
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
    fn tick(&self, name: &str, now: u64) -> Option<String> {
        let (pc, spec) = self.spec(name);
        let row = self.w.d.store.schedule(&format!("scratch/{name}")).unwrap();
        let row = row.unwrap();
        release_schedule::look_at(&self.w.d, &pc, &spec, &row, now, 0)?;
        Some(schedule::run_at(&self.w.d, &pc, &spec, now))
    }

    fn outlook(&self, name: &str) -> String {
        let row = self.w.d.store.schedule(&format!("scratch/{name}")).unwrap();
        release_schedule::outlook_of(&self.w.d, &row.unwrap())
            .as_str()
            .unwrap_or_default()
            .to_string()
    }

    fn records(&self) -> Vec<BuildRecord> {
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

    fn until(&self, build: u64, outcome: ReleaseOutcome) {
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
