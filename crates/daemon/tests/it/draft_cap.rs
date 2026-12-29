// SPDX-License-Identifier: GPL-3.0-or-later

//! The cap on a train's drafts (task 2524, decision 2372) over a real event store and the
//! fake provider. `exit_flow` is run by the cargo-workspace suite.

use crate::support::release_fake::{FakeRelease, Scenario};
use mason_adapter_api::release_provider::{ReleaseProvider, Visibility};
use mason_core::*;
use mason_daemon::releases::runner::*;
use mason_engine::World;
use mason_releases::release_run::Ci;
use mason_releases::{Plan, Scheme, Train};
use mason_store::Store;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const PROJECT: ProjectId = ProjectId(1);

fn toml(extra: &str) -> String {
    format!(
        r#"# SPDX-License-Identifier: GPL-3.0-or-later
schema = 1

[[train]]
name = "scratch"
tag = "v{{version}}-{{build}}"
provider = "github-actions"
branch_model = "tag-only"
destinations = [{{ kind = "github-draft" }}]

[train.version]
scheme = "semver"
files = [{{ path = "VERSION", pattern = '^(\d+\.\d+\.\d+)$' }}]

[train.build]
files = [{{ path = "BUILD", pattern = '^(\d+)$' }}]

[train.github]
workflows = [{{ file = ".github/workflows/release.yml", required = true }}]
{extra}"#
    )
}

fn train(extra: &str) -> Train {
    mason_releases::parse(&toml(extra))
        .unwrap_or_else(|e| panic!("{e:?}"))
        .trains
        .remove(0)
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

struct StoreLedger(Arc<Store>);

impl Ledger for StoreLedger {
    fn emit(&self, kind: EventKind) -> Result<(), String> {
        self.0
            .append(Event {
                at: Timestamp(now()),
                kind,
            })
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    fn world(&self) -> Result<Arc<World>, String> {
        self.0.world().map_err(|e| e.to_string())
    }
}

/// A host with nothing behind it: every gate is green and a tag push always works.
struct Plain {
    tags_deleted: Mutex<Vec<String>>,
}

impl Host for Plain {
    fn base_red(&self) -> Result<bool, String> {
        Ok(false)
    }
    fn local_sha(&self) -> Result<String, String> {
        Ok("1".repeat(40))
    }
    fn remote_sha(&self) -> Result<Option<String>, String> {
        Ok(Some("1".repeat(40)))
    }
    fn ci(&self, _sha: &str) -> Result<Ci, String> {
        Ok(Ci::Green)
    }
    fn secret_missing(&self, _t: &Train) -> Result<Option<String>, String> {
        Ok(None)
    }
    fn plan(&self, t: &Train, w: &World) -> Result<Plan, String> {
        Ok(Plan {
            scheme: Scheme::Semver,
            train: t.name.clone(),
            tag_pattern: t.tag.clone(),
            last_public: None,
            newest: None,
            default_version: Some("3.0.4".into()),
            next_build: w.next_build_number(PROJECT, &t.name),
            taken: vec![],
        })
    }
    fn bump_branch(&self, _t: &Train) -> Option<String> {
        None
    }
    fn bump(&self, _: &Train, _: &str, _: u64, _: &str, _: &str) -> Result<Option<String>, String> {
        Err("no bump".into())
    }
    fn revert_bump(&self, _c: &str) -> Result<(), String> {
        Ok(())
    }
    fn push_tag(&self, _tag: &str, _sha: &str) -> Result<(), String> {
        Ok(())
    }
    fn delete_tag(&self, tag: &str) -> Result<(), String> {
        self.tags_deleted.lock().unwrap().push(tag.into());
        Ok(())
    }
}

struct Rig {
    store: Arc<Store>,
    host: Arc<Plain>,
    fake: Arc<FakeRelease>,
    runner: Runner,
    train: Train,
    _tmp: tempfile::TempDir,
}

impl Rig {
    fn new(extra: &str) -> Rig {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(tmp.path().join("events.db")).unwrap());
        store
            .append(Event {
                at: Timestamp(now()),
                kind: EventKind::ProjectRegistered {
                    project: PROJECT,
                    name: "scratch".into(),
                },
            })
            .unwrap();
        let fake = Arc::new(FakeRelease::new());
        let host = Arc::new(Plain {
            tags_deleted: Mutex::new(vec![]),
        });
        let provider: Arc<dyn ReleaseProvider> = fake.clone();
        let runner = Runner {
            ledger: Arc::new(StoreLedger(store.clone())),
            host: host.clone(),
            provider,
            locks: Arc::new(Locks::default()),
            poll: Duration::from_millis(5),
            wait: Duration::from_secs(5),
            hook: Arc::new(|_: &str| {}),
            local: None,
        };
        Rig {
            store,
            host,
            fake,
            runner,
            train: train(extra),
            _tmp: tmp,
        }
    }

    fn job(&self, version: &str) -> Job {
        Job {
            project: PROJECT,
            train: self.train.clone(),
            trigger: "test".into(),
            version: Some(version.into()),
            ci_override: None,
            pinned: None,
        }
    }

    fn build(&self, version: &str) -> Finished {
        self.fake.script(Scenario::Ready);
        self.runner.start(&self.job(version)).unwrap()
    }

    fn record(&self, build: u64) -> BuildRecord {
        self.store
            .world()
            .unwrap()
            .release_of(PROJECT, "scratch", build)
            .cloned()
            .unwrap()
    }

    fn vis(&self, build: u64) -> ReleaseVisibility {
        self.record(build).visibility
    }
}

fn drafts(keep: u32) -> String {
    format!("[train.drafts]\nkeep = {keep}\n")
}

#[test]
fn exit_flow() {
    // Nine drafts built while the cap was high, then the cap is 8.
    let mut rig = Rig::new(&drafts(50));
    rig.fake.foreign_draft("someone-elses-draft");
    for _ in 0..9 {
        assert_eq!(rig.build("3.0.4").outcome, ReleaseOutcome::Ready);
    }
    assert!(rig.fake.deleted().is_empty());
    rig.train.drafts.keep = 8;
    assert_eq!(rig.build("3.0.4").outcome, ReleaseOutcome::Ready);
    assert_eq!(rig.fake.deleted(), ["v3.0.4-1", "v3.0.4-2"]);
    assert_eq!(
        *rig.host.tags_deleted.lock().unwrap(),
        ["v3.0.4-1", "v3.0.4-2"]
    );
    for b in [1, 2] {
        let r = rig.record(b);
        assert_eq!(r.visibility, ReleaseVisibility::Discarded);
        assert_eq!(r.observed, "over the draft cap of 8");
    }
    for b in 3..=10 {
        assert_eq!(rig.vis(b), ReleaseVisibility::Draft, "build {b}");
    }
    assert_eq!(
        rig.fake.visibility("someone-elses-draft").unwrap(),
        Visibility::Draft
    );
    // The build number stays spent.
    assert_eq!(rig.build("3.0.4").build, 11);
}

#[test]
fn a_draft_published_since_is_kept_and_recorded_public() {
    let rig = Rig::new(&drafts(2));
    for _ in 0..2 {
        rig.build("3.0.4");
    }
    rig.fake.owner_publishes("v3.0.4-1");
    rig.build("3.0.4");
    assert_eq!(rig.vis(1), ReleaseVisibility::Public);
    assert!(rig.fake.deleted().is_empty());
    assert!(rig.host.tags_deleted.lock().unwrap().is_empty());
}

#[test]
fn a_draft_gone_from_the_forge_only_loses_its_tag() {
    let rig = Rig::new(&drafts(1));
    rig.build("3.0.4");
    // The second build puts build 1 over the cap.
    rig.fake.owner_deletes("v3.0.4-1");
    let fin = rig.build("3.0.4");
    assert_eq!(fin.outcome, ReleaseOutcome::Ready);
    // The draft was already gone: only its tag is deleted, and the build is discarded.
    assert_eq!(rig.vis(1), ReleaseVisibility::Discarded);
    assert_eq!(*rig.host.tags_deleted.lock().unwrap(), ["v3.0.4-1"]);
}
