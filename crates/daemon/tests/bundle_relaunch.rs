// SPDX-License-Identifier: GPL-3.0-or-later

//! A start through a launchd loader that predates the bundle (it execs `runtimes/<sha>/masond`)
//! ends up running the coordinator bundle's `masond` (s1688). `relaunch_in_bundle` execs; this
//! runs the choice it makes before the exec, in a scratch data directory with its own `app_dir`
//! and no launchd. Fake runtimes are ad-hoc signed copies of Apple's own binaries.

#![cfg(target_os = "macos")]

use mason_daemon::config::DaemonConfig;
use mason_daemon::stable_app;
use mason_daemon::update::{decide, sign_installed, Boots, Candidate, Decision, Runtimes};
use std::path::{Path, PathBuf};
use std::process::Command;

fn runtime(rt: &Runtimes, sha: &str, binary: &str) {
    let dir = rt.dir(sha);
    std::fs::create_dir_all(&dir).unwrap();
    for name in ["masond", "step-host"] {
        let to = dir.join(name);
        std::fs::copy(binary, &to).unwrap();
        sign_installed(&to, None).unwrap();
    }
    std::fs::write(dir.join("SHA"), sha).unwrap();
    std::fs::write(dir.join("READY"), "").unwrap();
}

fn verifies(app: &Path) -> bool {
    Command::new("/usr/bin/codesign")
        .args(["--verify", "--strict"])
        .arg(app)
        .status()
        .unwrap()
        .success()
}

/// A scratch coordinator: config with `app_dir`, one runtime `aaaa`, `runtime_sha` set as the
/// loader's `--runtime-sha` would.
fn scratch(d: &Path, app_dir: &str) -> (DaemonConfig, Runtimes, PathBuf) {
    let (data, config, apps) = (d.join("data"), d.join("c"), d.join("apps"));
    std::fs::create_dir_all(&config).unwrap();
    let dir = if app_dir == "apps" {
        apps.display().to_string()
    } else {
        app_dir.to_string()
    };
    std::fs::write(
        config.join("update.toml"),
        format!("repo = \"/nonexistent\"\napp_dir = \"{dir}\"\n"),
    )
    .unwrap();
    let mut cfg = DaemonConfig::new(
        &data,
        &config,
        "/nonexistent/step-host".into(),
        "/nonexistent/mcp".into(),
    );
    cfg.runtime_sha = Some("aaaa".into());
    let rt = Runtimes::new(&data);
    runtime(&rt, "aaaa", "/usr/bin/true");
    (cfg, rt, apps)
}

#[test]
fn a_start_from_the_runtime_path_moves_into_the_bundle() {
    let d = tempfile::tempdir().unwrap();
    let (cfg, rt, apps) = scratch(d.path(), "apps");
    // What an old loader execs.
    let old = rt.masond("aaaa");
    assert!(stable_app::off_bundle_at(&cfg, &old));
    let (to, staged) = stable_app::relaunch_target(&cfg, &old).expect("it must move");
    assert!(staged.is_some());
    assert_eq!(
        to,
        apps.join(stable_app::BUNDLE_NAME)
            .join("Contents/MacOS/masond")
    );
    assert!(verifies(&apps.join(stable_app::BUNDLE_NAME)));
    assert!(
        Command::new(&to).status().unwrap().success(),
        "the bundle's masond runs"
    );
    // Now running from the bundle: nothing to do, and no finding.
    assert!(stable_app::relaunch_target(&cfg, &to).is_none());
    assert!(!stable_app::off_bundle_at(&cfg, &to));
}

#[test]
fn without_a_bundle_nothing_moves_and_no_finding_is_raised() {
    let d = tempfile::tempdir().unwrap();
    let (cfg, rt, apps) = scratch(d.path(), "off");
    assert!(stable_app::relaunch_target(&cfg, &rt.masond("aaaa")).is_none());
    assert!(!stable_app::off_bundle_at(&cfg, &rt.masond("aaaa")));
    assert!(!apps.exists());
}

#[test]
fn a_runtime_that_cannot_be_installed_stays_where_it_is() {
    let d = tempfile::tempdir().unwrap();
    let (cfg, rt, _apps) = scratch(d.path(), "apps");
    std::fs::write(rt.masond("aaaa"), "#!/bin/sh\n").unwrap();
    assert!(stable_app::relaunch_target(&cfg, &rt.masond("aaaa")).is_none());
}

#[test]
fn a_runtime_started_through_the_old_loader_that_keeps_crashing_still_rolls_back() {
    let d = tempfile::tempdir().unwrap();
    let (cfg, rt, _apps) = scratch(d.path(), "apps");
    // The loader records each start before it execs; the relaunch adds nothing to the log.
    let boots = Boots::new(&rt);
    let mut now = 1_000_000;
    for _ in 0..3 {
        boots.record(now, "aaaa", "start");
        let _ = stable_app::relaunch_target(&cfg, &rt.masond("aaaa"));
        now += 1000;
    }
    let prev = Candidate {
        sha: "zzzz".into(),
        ready: true,
        bad: false,
        compat: None,
    };
    match decide("aaaa", Some("zzzz"), &boots.all(), now, None, &[prev], None) {
        Decision::RollBack { from, to } => {
            assert_eq!((from.as_str(), to.as_str()), ("aaaa", "zzzz"))
        }
        _ => panic!("three crashes must roll back"),
    }
}
