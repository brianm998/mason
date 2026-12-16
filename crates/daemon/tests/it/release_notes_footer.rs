// SPDX-License-Identifier: GPL-3.0-or-later

//! `[train.notes] footer` (task 2526): a train with a footer file gets a draft whose body ends
//! with the footer, `{version}` filled in, also after a regenerate and an owner edit.

use crate::support::lw::*;
use crate::support::*;
use mason_adapter_api::release_provider::*;
use mason_adapter_api::service::{ApiError, ErrorKind};
use mason_core::*;
use mason_daemon::releases::commands::Kit;
use mason_daemon::releases::githost::Judge;
use mason_daemon::releases::notes;
use mason_releases::release_run::Ci;
use mason_releases::Train;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const TRAIN: &str = r#"# SPDX-License-Identifier: GPL-3.0-or-later
schema = 1

[[train]]
name = "scratch"
tag = "v{version}-{build}"
provider = "script"
scope = { paths = ["src"] }

[train.build]
input = "BUILD"

[train.script]
command = "scripts/release.sh"

[train.notes]
footer = ".mason/notes-footer.md"
"#;

#[derive(Default)]
struct Forge {
    bodies: Mutex<BTreeMap<String, String>>,
}

fn no(what: &str) -> ApiError {
    ApiError::new(ErrorKind::Invalid, format!("the test forge has no {what}"))
}

impl ReleaseProvider for Forge {
    fn name(&self) -> &'static str {
        "test"
    }
    fn plan(&self, _: &ReleaseRef) -> Result<Plan, ApiError> {
        Err(no("plan"))
    }
    fn start(&self, _: &ReleaseRef) -> Result<RunRef, ApiError> {
        Err(no("start"))
    }
    fn locate(&self, _: &str, _: &str) -> Result<Option<RunRef>, ApiError> {
        Ok(None)
    }
    fn poll(&self, _: &RunRef) -> Result<RunSnapshot, ApiError> {
        Err(no("poll"))
    }
    fn artifacts(&self, _: &RunRef) -> Result<Vec<Artifact>, ApiError> {
        Ok(vec![])
    }
    fn outcome(&self, _: &RunRef) -> Result<RunEvidence, ApiError> {
        Err(no("outcome"))
    }
    fn rerun_failed(&self, _: &RunRef) -> Result<RunRef, ApiError> {
        Err(no("rerun"))
    }
    fn cancel(&self, _: &RunRef) -> Result<bool, ApiError> {
        Ok(false)
    }
    fn resume(&self, _: &str) -> Result<Option<RunRef>, ApiError> {
        Ok(None)
    }
    fn create_draft(&self, _: &ReleaseRef) -> Result<Draft, ApiError> {
        Err(no("draft"))
    }
    fn visibility(&self, _: &str) -> Result<Visibility, ApiError> {
        Ok(Visibility::Draft)
    }
    fn set_notes(&self, tag: &str, body: &str) -> Result<(), ApiError> {
        self.bodies.lock().unwrap().insert(tag.into(), body.into());
        Ok(())
    }
    fn delete_draft(&self, _: &str, _: DeleteBy) -> Result<(), ApiError> {
        Err(no("delete"))
    }
}

struct Stub;

impl Judge for Stub {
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

#[test]
fn exit_the_draft_body_ends_with_the_footer_and_the_version_is_filled() {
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
            (
                ".mason/notes-footer.md",
                "Download {version} (build {build})\n",
            ),
            ("src/a.rs", "a\n"),
        ],
        "release setup",
    );
    let repo = w.s.repo.clone();
    sh(&repo, &["fetch", "-q", "origin"]);
    sh(&repo, &["update-ref", "refs/heads/main", "origin/main"]);
    sh(&repo, &["reset", "-q", "--hard", "HEAD"]);
    let pid = w.d.project_id_by_name("scratch").unwrap();
    let forge = Arc::new(Forge::default());
    w.d.release_cmds.set_kit(Some(Kit {
        provider: forge.clone(),
        judge: Arc::new(Stub),
        poll: Duration::from_millis(5),
    }));
    let base = sh(&repo, &["rev-parse", "origin/main"]).trim().to_string();
    sh(&repo, &["tag", "v1.0.0-1", "origin/main"]);
    sh(&repo, &["push", "-q", "origin", "v1.0.0-1"]);
    w.d.emit(EventKind::ReleaseBuildCreated {
        project: pid,
        train: "scratch".into(),
        build: 1,
        version: "1.0.0".into(),
        tag: "v1.0.0-1".into(),
        base_sha: base,
        trigger: "owner".into(),
        previous_build: None,
        last_public: None,
        landed: 0,
        incoming: 0,
        log_path: "/tmp/x.log".into(),
    })
    .unwrap();
    w.d.emit(EventKind::ReleaseOutcomeRecorded {
        project: pid,
        train: "scratch".into(),
        build: 1,
        outcome: ReleaseOutcome::Ready,
        errors: vec![],
    })
    .unwrap();
    let id = w.d.world().unwrap().releases.values().next().unwrap().id;

    notes::generate(&w.d, id, false).unwrap();
    let body = forge.bodies.lock().unwrap()["v1.0.0-1"].clone();
    assert!(body.ends_with("Download 1.0.0 (build 1)"), "{body}");
    // The record holds the generated part only.
    let rec = w.d.world().unwrap().releases[&id].clone();
    assert!(!rec.notes.contains("Download"), "{}", rec.notes);
    // A regenerate and an owner edit each leave exactly one footer.
    notes::generate(&w.d, id, true).unwrap();
    notes::edit(&w.d, id, "My own words").unwrap();
    let body = forge.bodies.lock().unwrap()["v1.0.0-1"].clone();
    assert_eq!(body, "My own words\n\nDownload 1.0.0 (build 1)");
}
