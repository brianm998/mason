// SPDX-License-Identifier: GPL-3.0-or-later

//! The draft's assets, the visibility watcher and the owner's cleanup (task 1696, decision
//! 1822), over a real event store and the fake provider. The `exit_flow` test is run by
//! scripts/exit/s2047.sh.

use crate::support::release_fake::{FakeRelease, Scenario};
use mason_adapter_api::release_provider::ReleaseProvider;
use mason_core::*;
use mason_daemon::releases::runner::*;
use mason_daemon::releases::visibility::{cleanup, pass};
use mason_engine::World;
use mason_releases::release_run::Ci;
use mason_releases::{Plan, Scheme, Train};
use mason_store::Store;
use std::sync::Arc;
use std::time::Duration;

const PROJECT: ProjectId = ProjectId(1);

fn toml(assets: &str) -> String {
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
{assets}"#
    )
}

fn train(assets: &str) -> Train {
    mason_releases::parse(&toml(assets))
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
struct Plain;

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
    fn delete_tag(&self, _tag: &str) -> Result<(), String> {
        Ok(())
    }
}

struct Rig {
    store: Arc<Store>,
    fake: Arc<FakeRelease>,
    runner: Runner,
    train: Train,
    _tmp: tempfile::TempDir,
}

impl Rig {
    fn new(assets: &str) -> Rig {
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
        let provider: Arc<dyn ReleaseProvider> = fake.clone();
        let runner = Runner {
            ledger: Arc::new(StoreLedger(store.clone())),
            host: Arc::new(Plain),
            provider,
            locks: Arc::new(Locks::default()),
            poll: Duration::from_millis(5),
            wait: Duration::from_secs(5),
            hook: Arc::new(|_: &str| {}),
            local: None,
        };
        Rig {
            store,
            fake,
            runner,
            train: train(assets),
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

    fn ledger(&self) -> StoreLedger {
        StoreLedger(self.store.clone())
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

    fn watch(&self) -> Vec<(u64, ReleaseVisibility)> {
        pass(
            &self.ledger(),
            self.fake.as_ref(),
            PROJECT,
            &["scratch".to_string()],
        )
        .unwrap()
        .into_iter()
        .map(|a| (a.build, a.to))
        .collect()
    }

    fn candidates(&self) -> Vec<String> {
        cleanup(&self.ledger(), self.fake.as_ref(), PROJECT, None, false)
            .unwrap()
            .candidates
            .into_iter()
            .map(|c| c.2)
            .collect()
    }
}

const PATTERNS: &str = "[train.assets]\npatterns = [\"App-{version}.dmg\"]\n";
const SIGNED: &str = "[train.assets]\npatterns = [\"App-{version}.dmg\"]\nrequire_signed = true\n";

fn draft_step(r: &BuildRecord) -> &ReleaseStep {
    r.steps.iter().find(|s| s.name == "draft").unwrap()
}

#[test]
fn a_missing_expected_asset_fails_the_draft_step() {
    let rig = Rig::new(PATTERNS);
    rig.fake.set_assets(&["other.zip"]);
    let fin = rig.build("3.0.4");
    assert_eq!(fin.outcome, ReleaseOutcome::FailedAfterUpload, "{fin:?}");
    let r = rig.record(fin.build);
    assert_eq!(draft_step(&r).state, ReleaseStepState::Failed);
    assert!(draft_step(&r).reason.contains("App-3.0.4.dmg"), "{r:?}");
    assert_eq!(r.visibility, ReleaseVisibility::Failed);
}

#[test]
fn an_unsigned_asset_fails_only_when_signatures_are_required() {
    let rig = Rig::new(SIGNED);
    rig.fake.set_assets(&["App-3.0.4.dmg"]);
    let fin = rig.build("3.0.4");
    assert_eq!(fin.outcome, ReleaseOutcome::FailedAfterUpload, "{fin:?}");
    assert!(draft_step(&rig.record(fin.build))
        .reason
        .contains(".minisig"));
    let rig = Rig::new(SIGNED);
    rig.fake
        .set_assets(&["App-3.0.4.dmg", "App-3.0.4.dmg.minisig"]);
    assert_eq!(rig.build("3.0.4").outcome, ReleaseOutcome::Ready);
    let rig = Rig::new(PATTERNS);
    rig.fake.set_assets(&["App-3.0.4.dmg"]);
    assert_eq!(rig.build("3.0.4").outcome, ReleaseOutcome::Ready);
}

#[test]
fn each_asset_is_recorded_with_size_sha256_and_url() {
    let rig = Rig::new(PATTERNS);
    rig.fake.set_assets(&["App-3.0.4.dmg"]);
    let fin = rig.build("3.0.4");
    let r = rig.record(fin.build);
    let a = r
        .artifacts
        .iter()
        .find(|a| a.name == "App-3.0.4.dmg")
        .unwrap();
    assert_eq!(a.size, 10);
    assert_eq!(a.sha256, "ab".repeat(32));
    assert!(a.location.starts_with("fake://"));
}

/// Three ready builds (7, 8, 9 of one train); the first build number is what the store hands
/// out, so builds are numbered 1, 2, 3 here.
fn three(rig: &Rig) {
    for _ in 0..3 {
        assert_eq!(rig.build("3.0.4").outcome, ReleaseOutcome::Ready);
    }
}

#[test]
fn the_watcher_turns_a_published_draft_public_and_older_drafts_superseded() {
    let rig = Rig::new("");
    three(&rig);
    assert!(rig.watch().is_empty(), "nothing published: nothing changes");
    rig.fake.owner_publishes("v3.0.4-2");
    assert_eq!(
        rig.watch(),
        [
            (1, ReleaseVisibility::Superseded),
            (2, ReleaseVisibility::Public)
        ]
    );
    assert_eq!(rig.vis(3), ReleaseVisibility::Draft, "a newer draft stays");
    assert!(rig.watch().is_empty(), "a second pass changes nothing");
}

#[test]
fn a_draft_that_is_gone_is_discarded() {
    let rig = Rig::new("");
    three(&rig);
    rig.fake.owner_deletes("v3.0.4-3");
    assert_eq!(rig.watch(), [(3, ReleaseVisibility::Discarded)]);
}

#[test]
fn cleanup_lists_first_deletes_only_superseded_drafts_and_refuses_a_published_one() {
    let rig = Rig::new("");
    three(&rig);
    rig.fake.owner_publishes("v3.0.4-3");
    rig.watch();
    assert_eq!(rig.vis(1), ReleaseVisibility::Superseded);
    assert_eq!(rig.vis(2), ReleaseVisibility::Superseded);
    assert_eq!(rig.candidates(), ["v3.0.4-1", "v3.0.4-2"]);
    assert!(rig.fake.deleted().is_empty(), "listing deletes nothing");
    // The owner publishes 2 after the last pass: the confirmed cleanup re-asks and keeps it.
    rig.fake.owner_publishes("v3.0.4-2");
    let c = cleanup(&rig.ledger(), rig.fake.as_ref(), PROJECT, None, true).unwrap();
    assert_eq!(rig.fake.deleted(), ["v3.0.4-1"]);
    assert_eq!(c.refused.len(), 1);
    assert_eq!(c.refused[0].0, "v3.0.4-2");
    assert_eq!(rig.vis(1), ReleaseVisibility::Discarded);
    assert_eq!(rig.vis(2), ReleaseVisibility::Public);
    assert_eq!(rig.vis(3), ReleaseVisibility::Public);
}

#[test]
fn cleanup_never_touches_drafts_that_are_not_superseded() {
    let rig = Rig::new("");
    three(&rig);
    let c = cleanup(&rig.ledger(), rig.fake.as_ref(), PROJECT, None, true).unwrap();
    assert!(c.candidates.is_empty() && c.deleted.is_empty());
    assert!(rig.fake.deleted().is_empty());
}

#[test]
fn exit_flow() {
    let rig = Rig::new(PATTERNS);
    rig.fake.set_assets(&["App-3.0.4.dmg"]);
    three(&rig);
    for b in 1..=3 {
        let r = rig.record(b);
        assert_eq!(r.outcome, Some(ReleaseOutcome::Ready));
        assert_eq!(r.visibility, ReleaseVisibility::Draft);
    }
    // The owner publishes the oldest: it is public, the newer two stay drafts, and there is
    // nothing older to clean up.
    rig.fake.owner_publishes("v3.0.4-1");
    assert_eq!(rig.watch(), [(1, ReleaseVisibility::Public)]);
    assert_eq!(rig.vis(1), ReleaseVisibility::Public);
    assert_eq!(rig.vis(2), ReleaseVisibility::Draft);
    assert_eq!(rig.vis(3), ReleaseVisibility::Draft);
    assert!(rig.candidates().is_empty());
    // The owner publishes the newest: the draft under it is superseded and cleanup lists it.
    rig.fake.owner_publishes("v3.0.4-3");
    rig.watch();
    assert_eq!(rig.vis(3), ReleaseVisibility::Public);
    assert_eq!(rig.vis(2), ReleaseVisibility::Superseded);
    assert_eq!(rig.candidates(), ["v3.0.4-2"]);
    assert!(rig.fake.deleted().is_empty());
}
