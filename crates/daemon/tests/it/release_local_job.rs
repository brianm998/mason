// SPDX-License-Identifier: GPL-3.0-or-later

//! A release job GitHub dropped is built on this Mac (task 4335). The release command,
//! `security` and `xcodebuild` are small shell scripts: no real keychain, no signing.

// Shell scripts and file modes: the recipes run on a Mac only.
#![cfg(unix)]

use crate::release_runner::{Rig, PROJECT};
use crate::support::release_fake::Scenario;
use mason_adapter_api::release_provider::*;
use mason_core::*;
use mason_daemon::landing::Landing;
use mason_daemon::releases::alerts;
use mason_daemon::releases::local_job::*;
use mason_store::Store;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const SECRET: &str = "s3cr3t-signing-value";
const KEYCHAINS: &str = "    \"/Users/x/Library/Keychains/login.keychain-db\"\n";

struct Free;
impl Ticket for Free {
    fn granted(&mut self) -> bool {
        true
    }
}
impl Room for Free {
    fn request(&self, _label: &str) -> Box<dyn Ticket> {
        Box::new(Free)
    }
}

fn executable(path: &Path, text: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, text).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// The fake tools and credentials under `root`, and the builds that use them.
fn builds(root: &Path, origin: &Path, jobs: &[(&str, Recipe)], slot: Arc<Slot>) -> LocalBuilds {
    let keychains = root.join("keychains");
    if !keychains.exists() {
        std::fs::write(&keychains, KEYCHAINS).unwrap();
    }
    let security = root.join("security");
    executable(
        &security,
        &format!(
            "#!/bin/sh\nf='{}'\nif [ \"$4\" = -s ]; then shift 4; printf '    \"%s\"\\n' \"$@\" > \"$f\"; \
             else cat \"$f\"; fi\n",
            keychains.display()
        ),
    );
    let xcodebuild = root.join("xcodebuild");
    executable(&xcodebuild, "#!/bin/sh\necho 'Xcode 27.3'\n");
    let env_file = root.join("release.env");
    std::fs::write(
        &env_file,
        format!("# keys\nexport SIGNING_KEY='{SECRET}'\n"),
    )
    .unwrap();
    mode(&env_file, 0o600);
    LocalBuilds {
        cfg: LocalCfg {
            env_file,
            jobs: jobs
                .iter()
                .map(|(n, r)| (n.to_string(), r.clone()))
                .collect::<BTreeMap<_, _>>(),
        },
        releases: root.join("releases"),
        project: "scratch".into(),
        source: origin.display().to_string(),
        remote: None,
        branches: vec!["main".into()],
        security,
        xcodebuild,
        room: Arc::new(Free),
        slot,
    }
}

/// A recipe whose command notes that it ran (`ran` under `root`) and then does `then`.
fn recipe(root: &Path, then: &str) -> Recipe {
    Recipe {
        command: format!("echo ran >> '{}'; {then}", root.join("ran").display()),
        files: vec![],
        time_limit: Duration::from_secs(120),
        ..Recipe::default()
    }
}

fn times_ran(root: &Path) -> usize {
    std::fs::read_to_string(root.join("ran")).map_or(0, |t| t.lines().count())
}

/// The rerun on GitHub ends green, on a second attempt.
fn passes_on_rerun(rig: &Rig) {
    let second = RunFailures {
        runs: vec![AttemptedRun {
            id: "7".into(),
            attempt: 2,
            failed: vec![],
        }],
    };
    rig.fake.script_attempt(Scenario::Ready, second);
}

fn dropped(job: &str, attempt: u32) -> RunFailures {
    RunFailures {
        runs: vec![AttemptedRun {
            id: "7".into(),
            attempt,
            failed: vec![FailedJob {
                name: job.into(),
                infra: Some(NEVER_GOT_A_RUNNER.into()),
                ..FailedJob::default()
            }],
        }],
    }
}

/// A rig whose run loses `job`, with a recipe for `with` running `then`.
fn rig(job: &str, with: &str, then: &str) -> Rig {
    let mut rig = Rig::new();
    let r = recipe(&rig.root, then);
    let local = builds(&rig.root, &rig.origin, &[(with, r)], Arc::default());
    rig.runner.local = Some(Arc::new(local));
    rig.fake.script(Scenario::FailedBeforeUpload);
    rig.fake.set_failures(dropped(job, 1));
    rig
}

fn edit(rig: &mut Rig, job: &str, f: impl FnOnce(&mut Recipe)) {
    let old = rig.runner.local.take().unwrap();
    let mut recipes: Vec<(String, Recipe)> = old.cfg.jobs.clone().into_iter().collect();
    f(&mut recipes.iter_mut().find(|r| r.0 == job).unwrap().1);
    let named: Vec<(&str, Recipe)> = recipes
        .iter()
        .map(|(n, r)| (n.as_str(), r.clone()))
        .collect();
    rig.runner.local = Some(Arc::new(builds(
        &rig.root,
        &rig.origin,
        &named,
        Arc::default(),
    )));
}

fn local_log(rig: &Rig, job: &str) -> String {
    let local = rig.runner.local.as_ref().unwrap();
    std::fs::read_to_string(local.log_path("v3.0.4-1", job)).unwrap_or_default()
}

fn notes(rig: &Rig) -> String {
    format!("{:?}", rig.records()[0])
}

fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0u32, |mut c, b| {
        c ^= u32::from(*b);
        for _ in 0..8 {
            c = (c >> 1) ^ (0xEDB8_8320 & (c & 1).wrapping_neg());
        }
        c
    })
}

/// A zip of one stored file.
fn zip(name: &str, body: &[u8]) -> Vec<u8> {
    let (n, size, crc) = (name.len() as u16, body.len() as u32, crc32(body));
    let mut z = vec![];
    let common = |z: &mut Vec<u8>| {
        z.extend([20u16, 0, 0, 0, 0].iter().flat_map(|x| x.to_le_bytes()));
        for x in [crc, size, size] {
            z.extend(x.to_le_bytes());
        }
        z.extend(n.to_le_bytes());
        z.extend(0u16.to_le_bytes());
    };
    z.extend(b"PK\x03\x04");
    common(&mut z);
    z.extend(name.as_bytes());
    z.extend(body);
    let central = z.len() as u32;
    z.extend(b"PK\x01\x02");
    z.extend(20u16.to_le_bytes());
    common(&mut z);
    // Comment length, disk, internal and external attributes, offset of the local header.
    z.extend([0u8; 14]);
    z.extend(name.as_bytes());
    let size_of_central = z.len() as u32 - central;
    z.extend(b"PK\x05\x06");
    z.extend([0u16, 0, 1, 1].iter().flat_map(|x| x.to_le_bytes()));
    z.extend(size_of_central.to_le_bytes());
    z.extend(central.to_le_bytes());
    z.extend(0u16.to_le_bytes());
    z
}

#[test]
fn a_dropped_job_with_a_recipe_is_built_here_and_the_draft_completes() {
    let mut rig = rig(
        "macOS App",
        "macOS App",
        "mkdir dist && echo \"$VERSION-$BUILD_NUMBER\" > dist/App-$VERSION.dmg",
    );
    edit(&mut rig, "macOS App", |r| {
        r.files = vec!["dist/App-{version}.dmg".into()];
    });
    rig.train.assets.patterns = vec!["App-{version}.dmg".into(), "App-{version}.tar.gz".into()];
    rig.fake.set_archive(zip("App-3.0.4.tar.gz", b"linux"));
    let fin = rig.runner.start(&rig.job()).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::Ready, "{fin:?}");
    let mut up = rig.fake.uploads();
    up.sort();
    assert_eq!(
        up,
        [
            ("App-3.0.4.dmg".to_string(), b"3.0.4-1\n".to_vec()),
            ("App-3.0.4.tar.gz".to_string(), b"linux".to_vec()),
        ]
    );
    assert_eq!(rig.fake.reruns(), 0);
    let r = &rig.records()[0];
    let shown = mason_daemon::releases::record_json(&rig.store.world().unwrap(), r);
    let step = shown["steps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["name"] == "job:macOS App")
        .unwrap();
    assert_eq!(step["reason"], "built on this Mac (Xcode 27.3)");
}

#[test]
fn a_dropped_job_without_a_recipe_is_rerun_on_github() {
    let rig = rig("macOS App", "iOS App", "true");
    passes_on_rerun(&rig);
    let fin = rig.runner.start(&rig.job()).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::Ready, "{fin:?}");
    assert_eq!((rig.fake.reruns(), times_ran(&rig.root)), (1, 0));
}

#[test]
fn a_local_failure_before_upload_goes_back_to_github() {
    let rig = rig("macOS App", "macOS App", "exit 1");
    passes_on_rerun(&rig);
    let fin = rig.runner.start(&rig.job()).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::Ready, "{fin:?}");
    assert_eq!((rig.fake.reruns(), times_ran(&rig.root)), (1, 1));
    assert!(notes(&rig).contains("failed · macOS App · the command exited with 1"));
}

#[test]
fn a_destination_job_that_ran_a_step_is_never_run_here() {
    // A second attempt says an earlier one may have run the job's steps.
    let mut rig = rig("iOS App", "iOS App", "true");
    rig.fake
        .set_mapping(&[("iOS App", "destinations:testflight"), ("Draft", "draft")]);
    rig.fake.set_jobs(&["iOS App", "Draft"]);
    rig.fake.set_failures(dropped("iOS App", 2));
    rig.fake.set_ran("iOS App", Ran::Upload);
    rig.train.runner_wait.max_minutes = 0;
    let fin = rig.runner.start(&rig.job()).unwrap();
    assert_ne!(fin.outcome, ReleaseOutcome::Ready, "{fin:?}");
    assert_eq!(times_ran(&rig.root), 0);
}

#[test]
fn an_interrupted_local_upload_is_unconfirmed_and_not_repeated() {
    let mut rig = rig("iOS App", "iOS App", "sleep 60");
    edit(&mut rig, "iOS App", |r| {
        r.uploads = true;
        r.time_limit = Duration::from_secs(1);
    });
    passes_on_rerun(&rig);
    let fin = rig.runner.start(&rig.job()).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::Unconfirmed, "{fin:?}");
    assert!(
        fin.errors.join(" ").contains("look at the store"),
        "{fin:?}"
    );
    assert!(rig.runner.retry(&rig.job(), 1).is_err());
    assert_eq!((times_ran(&rig.root), rig.fake.reruns()), (1, 0));
}

#[test]
fn local_release_jobs_run_one_at_a_time() {
    let base = Rig::new();
    let slot: Arc<Slot> = Arc::default();
    let sha = crate::release_runner::gi(&base.origin, &["rev-parse", "main"])
        .trim()
        .to_string();
    let lock = base.root.join("busy");
    let then = format!(
        "if mkdir '{0}'; then sleep 0.3; rmdir '{0}'; else exit 9; fi",
        lock.display()
    );
    let r = recipe(&base.root, &then);
    crate::release_runner::gi(&base.origin, &["tag", "v1-1", &sha]);
    let built: Vec<Built> = std::thread::scope(|s| {
        let jobs: Vec<_> = ["a", "b"]
            .into_iter()
            .map(|project| {
                let mut local = builds(
                    &base.root,
                    &base.origin,
                    &[("macOS App", r.clone())],
                    slot.clone(),
                );
                local.project = project.into();
                let sha = &sha;
                s.spawn(move || {
                    local.build(
                        &JobRun {
                            job: "macOS App",
                            tag: "v1-1",
                            sha,
                            version: "1",
                            build: 1,
                            destination: false,
                            bounded: true,
                        },
                        &Watch {
                            cancelled: &|| false,
                            now_ms: &|| 0,
                            rest: &|| std::thread::sleep(Duration::from_millis(10)),
                            starting: &|| Ok(()),
                        },
                    )
                })
            })
            .collect();
        jobs.into_iter().map(|j| j.join().unwrap()).collect()
    });
    assert!(
        built.iter().all(|b| matches!(b, Built::Passed { .. })),
        "{built:?}"
    );
    assert_eq!(times_ran(&base.root), 2);
}

#[test]
fn the_credentials_reach_only_the_command_and_no_log() {
    let root_file = "seen";
    let rig = rig("macOS App", "macOS App", "true");
    let seen: PathBuf = rig.root.join(root_file);
    let mut rig = rig;
    edit(&mut rig, "macOS App", |r| {
        r.command = format!(
            "echo \"key is $SIGNING_KEY for $VERSION\"; printf %s \"$SIGNING_KEY\" > '{}'; exit 1",
            seen.display()
        );
    });
    passes_on_rerun(&rig);
    rig.runner.start(&rig.job()).unwrap();
    assert_eq!(std::fs::read_to_string(&seen).unwrap(), SECRET);
    let log = local_log(&rig, "macOS App");
    assert!(log.contains("key is [redacted] for 3.0.4"), "{log}");
    assert!(!log.contains(SECRET));
    let world = rig.store.world().unwrap();
    assert!(!format!("{:?}", world.releases).contains(SECRET));
    assert!(std::env::var("SIGNING_KEY").is_err());
}

#[test]
fn a_readable_credentials_file_is_refused() {
    let rig = rig("macOS App", "macOS App", "true");
    let file = rig.runner.local.as_ref().unwrap().cfg.env_file.clone();
    mode(&file, 0o644);
    let why = env_file_values(&file).unwrap_err();
    assert!(why.contains("others") && !why.contains(SECRET), "{why}");
    passes_on_rerun(&rig);
    let fin = rig.runner.start(&rig.job()).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::Ready, "{fin:?}");
    assert_eq!((rig.fake.reruns(), times_ran(&rig.root)), (1, 0));
}

#[test]
fn the_keychain_list_is_restored_after_a_killed_job() {
    let mut rig = rig("macOS App", "macOS App", "true");
    let security = rig.runner.local.as_ref().unwrap().security.clone();
    let changed = rig.root.join("changed");
    edit(&mut rig, "macOS App", |r| {
        r.command = format!(
            "'{}' list-keychains -d user -s /tmp/build.keychain; touch '{}'; sleep 60",
            security.display(),
            changed.display()
        );
        r.time_limit = Duration::from_secs(5);
    });
    passes_on_rerun(&rig);
    rig.runner.start(&rig.job()).unwrap();
    assert!(changed.exists());
    let now = std::fs::read_to_string(rig.root.join("keychains")).unwrap();
    assert_eq!(now, KEYCHAINS);
}

/// A daemon died while `macOS App` was built here, having left the mark, the running command
/// and a changed keychain list. The build is then taken up again with the recipe `edit` made.
fn restarted_mid_job(edit_recipe: impl FnOnce(&mut Recipe)) -> (Rig, ReleaseOutcome) {
    let mut rig = rig("macOS App", "macOS App", "true");
    edit(&mut rig, "macOS App", edit_recipe);
    let begun = rig.runner.begin(&rig.job()).unwrap();
    for mark in ["tried · macOS App · 1", "started · macOS App · "] {
        rig.store
            .append(Event {
                at: Timestamp(1),
                kind: EventKind::ReleaseProviderRunAttached {
                    project: PROJECT,
                    train: "scratch".into(),
                    build: begun.build,
                    step: "local".into(),
                    provider: "mason-local".into(),
                    run_id: mark.into(),
                    url: String::new(),
                },
            })
            .unwrap();
    }
    let mut orphan = std::process::Command::new("sleep");
    orphan.arg("60");
    let mut orphan = mason_platform::process::spawn_group(&mut orphan).unwrap();
    let pid = orphan.id();
    let releases = rig.root.join("releases");
    std::fs::create_dir_all(&releases).unwrap();
    let running = serde_json::json!({
        "pid": pid,
        "started": started_at(pid),
        "keychains": [KEYCHAINS.trim().trim_matches('"')],
    });
    std::fs::write(releases.join("local-running.json"), running.to_string()).unwrap();
    std::fs::write(rig.root.join("keychains"), "    \"/tmp/build.keychain\"\n").unwrap();
    let reaped = std::thread::spawn(move || orphan.wait().unwrap());
    let fin = rig.runner.run_begun(&rig.job(), begun.build).unwrap();
    assert!(!reaped.join().unwrap().success());
    let now = std::fs::read_to_string(rig.root.join("keychains")).unwrap();
    assert_eq!(now, KEYCHAINS);
    (rig, fin.outcome)
}

#[test]
fn a_job_a_restart_interrupted_is_started_again_here() {
    let (rig, outcome) = restarted_mid_job(|_| {});
    assert_eq!(outcome, ReleaseOutcome::Ready);
    assert_eq!((times_ran(&rig.root), rig.fake.reruns()), (1, 0));
}

#[test]
fn only_an_upload_job_that_marks_its_upload_is_started_again_after_a_restart() {
    let (rig, outcome) = restarted_mid_job(|r| r.uploads = true);
    assert_eq!(outcome, ReleaseOutcome::Unconfirmed);
    assert_eq!((times_ran(&rig.root), rig.fake.reruns()), (0, 0));
    // It says when it starts to upload, and it had not.
    let (rig, outcome) = restarted_mid_job(|r| {
        r.uploads = true;
        r.marks_upload = true;
    });
    assert_eq!(outcome, ReleaseOutcome::Ready);
    assert_eq!(times_ran(&rig.root), 1);
    // Once it has made the mark, a failure is not tried again.
    let mut marked = self::rig("macOS App", "macOS App", "true");
    edit(&mut marked, "macOS App", |r| {
        r.command = format!("{}; : > \"$MASON_UPLOAD_MARK\"; exit 1", r.command);
        r.uploads = true;
        r.marks_upload = true;
    });
    let fin = marked.runner.start(&marked.job()).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::Unconfirmed, "{fin:?}");
    assert_eq!(times_ran(&marked.root), 1);
}

/// `OpenCV` is dropped, so GitHub skips `Signed release` and `TestFlight`, which need it.
fn chain(testflight: bool) -> Rig {
    let mut rig = Rig::new();
    let ran = rig.root.join("order");
    let note = |name: &str| format!("echo '{name}' >> '{}'", ran.display());
    let opencv = Recipe {
        command: format!("{}; echo cv > opencv.tar.gz", note("OpenCV")),
        files: vec!["opencv.tar.gz".into()],
        artifact: Some("opencv-macos".into()),
        time_limit: Duration::from_secs(120),
        ..Recipe::default()
    };
    let signed = Recipe {
        command: format!(
            "{}; cat \"$MASON_INPUTS/opencv-macos/opencv.tar.gz\" \
             \"$MASON_INPUTS/artifact/linux.txt\" > App-$VERSION.dmg",
            note("Signed release")
        ),
        files: vec!["App-{version}.dmg".into()],
        needs: vec!["OpenCV".into()],
        time_limit: Duration::from_secs(120),
        ..Recipe::default()
    };
    let upload = Recipe {
        command: note("TestFlight"),
        needs: vec!["Signed release".into()],
        time_limit: Duration::from_secs(120),
        uploads: true,
        ..Recipe::default()
    };
    let mut jobs = vec![("OpenCV", opencv), ("Signed release", signed)];
    if testflight {
        jobs.push(("TestFlight", upload));
    }
    let local = builds(&rig.root, &rig.origin, &jobs, Arc::default());
    rig.runner.local = Some(Arc::new(local));
    rig.fake.set_mapping(&[
        ("OpenCV", "build"),
        ("Signed release", "build"),
        ("TestFlight", "destinations:testflight"),
    ]);
    rig.fake
        .set_jobs(&["OpenCV", "Signed release", "TestFlight"]);
    rig.fake.script(Scenario::FailedBeforeUpload);
    rig.fake.set_failures(dropped("OpenCV", 1));
    rig.fake.set_skipped(&["Signed release", "TestFlight"]);
    rig.fake.set_archive(zip("linux.txt", b"linux\n"));
    rig.train.assets.patterns = vec!["App-{version}.dmg".into()];
    rig
}

fn order(rig: &Rig) -> Vec<String> {
    let text = std::fs::read_to_string(rig.root.join("order")).unwrap_or_default();
    text.lines().map(String::from).collect()
}

#[test]
fn jobs_skipped_for_a_dropped_one_are_built_after_it_with_its_files() {
    let rig = chain(true);
    let fin = rig.runner.start(&rig.job()).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::Ready, "{fin:?}");
    assert_eq!(order(&rig), ["OpenCV", "Signed release", "TestFlight"]);
    assert_eq!(
        rig.fake.uploads(),
        [("App-3.0.4.dmg".to_string(), b"cv\nlinux\n".to_vec())]
    );
    assert_eq!(rig.fake.reruns(), 0);
}

#[test]
fn a_skipped_job_without_a_recipe_is_named_as_needing_github() {
    let mut rig = chain(false);
    rig.train.runner_wait.max_minutes = 0;
    let fin = rig.runner.start(&rig.job()).unwrap();
    assert_ne!(fin.outcome, ReleaseOutcome::Ready, "{fin:?}");
    assert_eq!(order(&rig), ["OpenCV", "Signed release"]);
    let why = fin.errors.join(" ");
    assert!(
        why.contains("no recipe here for TestFlight, which still needs GitHub"),
        "{why}"
    );
}

#[test]
fn a_job_dropped_on_a_later_attempt_is_built_here() {
    let rig = rig("macOS App", "macOS App", "true");
    rig.fake.set_failures(dropped("macOS App", 3));
    rig.fake.set_ran("macOS App", Ran::Steps);
    let fin = rig.runner.start(&rig.job()).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::Ready, "{fin:?}");
    assert_eq!((times_ran(&rig.root), rig.fake.reruns()), (1, 0));
}

#[test]
fn a_local_failure_is_tried_again_when_github_cannot_go_on() {
    let mut rig = rig("macOS App", "macOS App", "true");
    let flag = rig.root.join("flag");
    edit(&mut rig, "macOS App", |r| {
        r.command = format!(
            "{0}; test -f '{1}' || {{ touch '{1}'; exit 1; }}",
            r.command,
            flag.display()
        );
    });
    rig.train.runner_wait.max_minutes = 0;
    let fin = rig.runner.start(&rig.job()).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::Ready, "{fin:?}");
    assert_eq!(times_ran(&rig.root), 2);
}

#[test]
fn when_neither_can_go_on_the_reason_names_both() {
    let mut rig = rig("macOS App", "macOS App", "exit 7");
    rig.train.runner_wait.max_minutes = 0;
    let fin = rig.runner.start(&rig.job()).unwrap();
    assert_ne!(fin.outcome, ReleaseOutcome::Ready, "{fin:?}");
    let why = fin.errors.join(" ");
    assert!(why.contains("never got a runner"), "{why}");
    assert!(
        why.contains("building macOS App on this Mac failed: the command exited with 7"),
        "{why}"
    );
    assert_eq!(times_ran(&rig.root), 2);
}

/// Room that comes after `after` looks; it says what the build and its alert read meanwhile.
struct Late {
    looks: Arc<AtomicUsize>,
    after: usize,
    seen: Arc<Mutex<Vec<String>>>,
    store: Arc<Store>,
    landing: Arc<Landing>,
}

struct LateTicket(Late);

impl Ticket for LateTicket {
    fn granted(&mut self) -> bool {
        let l = &self.0;
        let world = l.store.world().unwrap();
        alerts::sync(&world, &l.landing);
        let mut seen = l.seen.lock().unwrap();
        if seen.is_empty() {
            let r = world.releases.values().next().unwrap();
            let shown = mason_daemon::releases::record_json(&world, r);
            let steps = shown["steps"].as_array().unwrap();
            let build = steps.iter().find(|s| s["name"] == "build").unwrap();
            seen.push(build["reason"].as_str().unwrap_or_default().to_string());
            seen.extend(l.landing.attention().into_iter().map(|a| a.2));
        }
        l.looks.fetch_add(1, Ordering::SeqCst) >= l.after
    }
}

impl Room for Late {
    fn request(&self, _label: &str) -> Box<dyn Ticket> {
        Box::new(LateTicket(Late {
            looks: self.looks.clone(),
            after: self.after,
            seen: self.seen.clone(),
            store: self.store.clone(),
            landing: self.landing.clone(),
        }))
    }
}

#[test]
fn with_no_room_and_github_done_the_release_waits_and_says_why() {
    let mut rig = rig("macOS App", "macOS App", "true");
    rig.train.runner_wait.max_minutes = 0;
    // Its first run fails: the wait for room before it must not have used up a try.
    let fails_once = format!(
        "test -f '{0}' || {{ touch '{0}'; exit 1; }}",
        rig.root.join("flag").display()
    );
    let mut local = builds(
        &rig.root,
        &rig.origin,
        &[("macOS App", recipe(&rig.root, &fails_once))],
        Arc::default(),
    );
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let landing: Arc<Landing> = Arc::default();
    // Each look is a minute of the fake clock: more than the 30 of one bounded wait.
    local.room = Arc::new(Late {
        looks: Arc::default(),
        after: 70,
        seen: seen.clone(),
        store: rig.store.clone(),
        landing: landing.clone(),
    });
    rig.runner.local = Some(Arc::new(local));
    let fin = rig.runner.start(&rig.job()).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::Ready, "{fin:?}");
    assert_eq!(times_ran(&rig.root), 2);
    let said = "GitHub had no Mac; building macOS App on this Mac";
    let seen = seen.lock().unwrap();
    assert_eq!(seen[0], said);
    assert!(seen.iter().skip(1).any(|a| a.ends_with(said)), "{seen:?}");
    alerts::sync(&rig.store.world().unwrap(), &landing);
    assert!(landing.attention().is_empty());
}

#[test]
fn a_job_dropped_beside_a_real_failure_is_built_here_after_the_retry() {
    let mut rig = rig("macOS App", "macOS App", "true");
    rig.train.runner_wait.max_minutes = 0;
    let mut beside = dropped("macOS App", 1);
    beside.runs[0].failed.push(FailedJob {
        name: "Server".into(),
        step: Some("Build".into()),
        ..FailedJob::default()
    });
    rig.fake.script(Scenario::FailedAfterUpload);
    rig.fake.set_failures(beside);
    let fin = rig.runner.start(&rig.job()).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::FailedAfterUpload, "{fin:?}");
    assert_eq!(times_ran(&rig.root), 0);
    // `Server` passes on the retry, and the other is dropped again.
    rig.fake
        .script_attempt(Scenario::FailedBeforeUpload, dropped("macOS App", 2));
    let fin = rig.runner.retry(&rig.job(), 1).unwrap();
    assert_eq!(fin.outcome, ReleaseOutcome::Ready, "{fin:?}");
    assert_eq!(times_ran(&rig.root), 1);
}

#[test]
fn a_moved_tag_and_a_sha_off_the_branches_are_refused() {
    use crate::release_runner::gi;
    let base = Rig::new();
    let at = |args: &[&str]| gi(&base.origin, args).trim().to_string();
    let main = at(&["rev-parse", "main"]);
    let side = at(&[
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@t",
        "commit-tree",
        "main^{tree}",
        "-p",
        "main",
        "-m",
        "side",
    ]);
    at(&["tag", "v1-1", &side]);
    let r = recipe(&base.root, "true");
    let local = builds(
        &base.root,
        &base.origin,
        &[("macOS App", r)],
        Arc::default(),
    );
    let build = |sha: &str| {
        local.build(
            &JobRun {
                job: "macOS App",
                tag: "v1-1",
                sha,
                version: "1",
                build: 1,
                destination: false,
                bounded: true,
            },
            &Watch {
                cancelled: &|| false,
                now_ms: &|| 0,
                rest: &|| {},
                starting: &|| Ok(()),
            },
        )
    };
    let why = |b: Built| match b {
        Built::NotBuilt(why) => why,
        other => panic!("{other:?}"),
    };
    let moved = why(build(&main));
    assert!(moved.contains("not at the released"), "{moved}");
    let off = why(build(&side));
    assert!(off.contains("on none of the branches"), "{off}");
    assert_eq!(times_ran(&base.root), 0);
}
