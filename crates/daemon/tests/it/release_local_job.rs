// SPDX-License-Identifier: GPL-3.0-or-later

//! A release job GitHub dropped is built on this Mac (task 4335). The release command,
//! `security` and `xcodebuild` are small shell scripts: no real keychain, no signing.

use crate::release_runner::{Rig, PROJECT};
use crate::support::release_fake::Scenario;
use mason_adapter_api::release_provider::*;
use mason_core::*;
use mason_daemon::releases::local_job::*;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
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
        uploads: false,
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

#[test]
fn a_restart_does_not_start_a_local_job_twice() {
    let rig = rig("macOS App", "macOS App", "true");
    passes_on_rerun(&rig);
    let begun = rig.runner.begin(&rig.job()).unwrap();
    // What a daemon that died mid-job left: the mark, the running command and a changed list.
    rig.store
        .append(Event {
            at: Timestamp(1),
            kind: EventKind::ReleaseProviderRunAttached {
                project: PROJECT,
                train: "scratch".into(),
                build: begun.build,
                step: "local".into(),
                provider: "mason-local".into(),
                run_id: "started · macOS App · ".into(),
                url: String::new(),
            },
        })
        .unwrap();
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
    assert_eq!(fin.outcome, ReleaseOutcome::Ready, "{fin:?}");
    assert_eq!((times_ran(&rig.root), rig.fake.reruns()), (0, 1));
    let now = std::fs::read_to_string(rig.root.join("keychains")).unwrap();
    assert_eq!(now, KEYCHAINS);
}
