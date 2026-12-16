// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 2525 (decision 2583): a train's release.toml declares when it builds by itself, and a
//! registration table for the train replaces that. A scratch project with an origin, the fake
//! provider and a clock the test moves; nothing sleeps. Run by scripts/exit/s2827.sh.

use crate::support::lw::*;
use crate::support::release_fake::{FakeRelease, Scenario};
use crate::support::*;
use mason_core::*;
use mason_daemon::config::ProjectCfg;
use mason_daemon::release_schedule;
use mason_daemon::releases::commands::Kit;
use mason_daemon::releases::commands::StartReq;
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

[train.schedule]
at = "03:30"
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

const NAME: &str = "release-scratch";

struct T {
    w: W,
    fake: Arc<FakeRelease>,
    t0: u64,
}

fn rig() -> T {
    let w = world_cfg(
        "mode = \"direct\"\nwindow = \"30s\"\n",
        &|_| String::new(),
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
    mason_landing::promote::sync_after_promote(&w.s.repo, Some("origin"), "main");
    let fake = Arc::new(FakeRelease::new());
    w.d.release_cmds.set_kit(Some(Kit {
        provider: fake.clone(),
        judge: Arc::new(Green),
        poll: Duration::from_millis(5),
    }));
    let real = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let t0 = (real / DAY + 1) * DAY;
    w.d.store
        .put_schedule(&ScheduleRow {
            name: format!("scratch/{NAME}"),
            project: "scratch".into(),
            kind: "release".into(),
            every_ms: DAY,
            last_run: real,
            ..Default::default()
        })
        .unwrap();
    T { w, fake, t0 }
}

impl T {
    fn spec(&self) -> Option<(ProjectCfg, Spec)> {
        let pid = self.w.d.project_id_by_name("scratch").unwrap();
        let pc = self.w.d.project(pid).unwrap().clone();
        let spec = release_schedule::all_specs(&pc)
            .into_iter()
            .find(|s| s.name == NAME)?;
        Some((pc, spec))
    }

    fn tick(&self, now: u64) -> Option<String> {
        let (pc, spec) = self.spec()?;
        let row = self
            .w
            .d
            .store
            .schedule(&format!("scratch/{NAME}"))
            .unwrap()
            .unwrap();
        release_schedule::look_at(&self.w.d, &pc, &spec, &row, now, 0)?;
        Some(schedule::run_at(&self.w.d, &pc, &spec, now))
    }

    fn outlook(&self) -> String {
        let row = self
            .w
            .d
            .store
            .schedule(&format!("scratch/{NAME}"))
            .unwrap()
            .unwrap();
        release_schedule::outlook_of(&self.w.d, &row)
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
}

#[test]
fn exit_a_repository_schedule_builds_after_a_ready_build_and_a_registration_table_stops_it() {
    let t = rig();
    // The release.toml landed, but no build has ended ready: nothing starts, at any hour.
    assert!(t.spec().is_some(), "the repository's schedule is seen");
    assert_eq!(t.tick(t.t0 + 3 * HOUR + 31 * MIN), None);
    assert_eq!(
        t.outlook(),
        "automatic builds start after the first ready build (from .mason/release.toml)"
    );
    assert!(t.records().is_empty());
    // The owner's own first build ends ready.
    t.fake.script(Scenario::Ready);
    let req = StartReq {
        project: "scratch".into(),
        trigger: Some("manual".into()),
        ..Default::default()
    };
    mason_daemon::releases::commands::start(&t.w.d, &req).expect("a manual build starts");
    t.until(1, ReleaseOutcome::Ready);
    // Something new lands, so there is something to build.
    t.w.s.push_files(&[("feature.txt", "x\n")], "feature");
    mason_landing::promote::sync_after_promote(&t.w.s.repo, Some("origin"), "main");
    // Before 03:30 nothing; at 03:31 the nightly build starts.
    assert_eq!(t.tick(t.t0 + 3 * HOUR + 29 * MIN), None);
    assert_eq!(
        t.outlook(),
        "next nightly build at 03:30 (from .mason/release.toml)"
    );
    t.fake.script(Scenario::Ready);
    let said = t.tick(t.t0 + 3 * HOUR + 31 * MIN).expect("due");
    assert!(said.starts_with("started build 2 (nightly)"), "{said}");
    t.until(2, ReleaseOutcome::Ready);
    assert_eq!(t.records()[1].trigger, "nightly");

    // A registration table for the train switches it off; the repository's is replaced.
    t.w.s.push_files(&[("more.txt", "x\n")], "more");
    mason_landing::promote::sync_after_promote(&t.w.s.repo, Some("origin"), "main");
    let file = t.w.d.cfg.config_dir.join("projects/scratch.toml");
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(
        &file,
        format!("{text}\n[schedule.off]\nkind = \"release\"\nenabled = false\n"),
    )
    .unwrap();
    t.w.d.reload_registration("scratch").unwrap();
    assert!(t.spec().is_none(), "the registration table replaced it");
    let (pc, spec) = {
        let pid = t.w.d.project_id_by_name("scratch").unwrap();
        let pc = t.w.d.project(pid).unwrap().clone();
        let spec = pc
            .schedules()
            .into_iter()
            .find(|s| s.name == "off")
            .unwrap();
        (pc, spec)
    };
    let row = ScheduleRow {
        name: "scratch/off".into(),
        project: "scratch".into(),
        kind: "release".into(),
        every_ms: DAY,
        ..Default::default()
    };
    let at = t.t0 + 2 * DAY + 3 * HOUR + 31 * MIN;
    assert!(release_schedule::look_at(&t.w.d, &pc, &spec, &row, at, 0).is_none());
    assert_eq!(t.records().len(), 2);
}
