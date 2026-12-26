// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]
// Unix-only: step hosts and shell commands. Windows coverage comes with the later port tasks.

//! `[nodes] coordinator_only`: this Mac only coordinates. A check with no node and no GitHub to
//! take it does not run here: it waits (and a stop ends the wait), and holds no slot of this
//! Mac, whatever the project's mode or the limits say. Nothing here asserts a duration: each
//! wait is on the run's own state.

use crate::support::*;
use mason_daemon::hostedcheck::{run, CheckSpec};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

fn grant() -> mason_daemon::remote::Grant {
    mason_daemon::remote::Grant::attached()
}

fn spec(
    cwd: &Path,
    log: &Path,
    cmd: &str,
    stop: Option<mason_daemon::hostedcheck::StopFn>,
) -> CheckSpec {
    CheckSpec {
        id_prefix: "t0r1-check".into(),
        log_dir: log.to_path_buf(),
        cmd: cmd.into(),
        build: None,
        cwd: cwd.to_path_buf(),
        env: vec![],
        limit: Duration::from_secs(60),
        tree: "tree-a".into(),
        stop,
        holds: Default::default(),
        label: String::new(),
        place: None,
        global: false,
        reuse_delivered: false,
    }
}

fn coordinator(s: &Scratch) {
    std::fs::write(
        s.config_dir.join("daemon.toml"),
        "[nodes]\nenabled = true\ncoordinator_only = true\n",
    )
    .unwrap();
}

#[test]
fn the_switch_is_read_from_daemon_toml_and_is_off_by_default() {
    use mason_daemon::config::parse_nodes;
    assert!(!parse_nodes("").unwrap().coordinator_only);
    assert!(
        !parse_nodes("[nodes]\nenabled = true\n")
            .unwrap()
            .coordinator_only
    );
    assert!(
        parse_nodes("[nodes]\ncoordinator_only = true\n")
            .unwrap()
            .coordinator_only
    );
    let e = parse_nodes("[nodes]\ncoordinator_only = \"yes\"\n").unwrap_err();
    assert!(e.contains("coordinator_only"), "{e}");
}

#[test]
fn a_check_with_no_node_and_no_github_waits_and_never_runs_here() {
    let s = Scratch::new("true", happy_script());
    coordinator(&s);
    let d = s.start();
    let work = tempfile::tempdir().unwrap();
    let marker = work.path().join("ran");
    let stopped = Arc::new(AtomicBool::new(false));
    let stop: mason_daemon::hostedcheck::StopFn = {
        let stopped = stopped.clone();
        Arc::new(move || {
            stopped
                .load(Ordering::SeqCst)
                .then(|| "stopped by the test".to_string())
        })
    };
    let sp = spec(
        &s.repo,
        &work.path().join("logs"),
        &format!("touch {}", marker.display()),
        Some(stop),
    );
    // It asks the broker for nothing of this Mac, even where the step's own slots are named.
    let uses = std::collections::BTreeMap::from([
        ("compile".to_string(), 1u32),
        ("test-suite".to_string(), 1u32),
    ]);
    let want = mason_daemon::jobs::want_of(&d, &sp);
    assert!(
        !matches!(want, mason_daemon::jobs::Want::Slots),
        "a check for a coordinator takes this Mac's slots"
    );
    let asked = want.asks(&uses);
    assert!(
        !asked.contains_key("compile") && !asked.contains_key("test-suite"),
        "{asked:?}"
    );
    let r = std::thread::scope(|sc| {
        let h = sc.spawn(|| run(&d, &sp, &grant()));
        wait_for("the check to wait for a node", 60, || {
            !mason_daemon::nodewait::waits_with_prefix("t0r1-check").is_empty()
        });
        assert!(!marker.exists(), "the check ran on this Mac");
        stopped.store(true, Ordering::SeqCst);
        h.join().unwrap()
    });
    let o = r.expect("a stopped wait is a result, not an error");
    assert!(!o.passed && o.stopped.is_some(), "{o:?}");
    assert!(!marker.exists(), "the check ran on this Mac");
}

#[test]
fn a_project_set_to_favor_remote_with_a_local_fallback_still_stays_off_this_mac() {
    let (url, _n, _server) = crate::landing::silent_github();
    std::env::set_var("MASON_COORD_ONLY_TOKEN", "x");
    let s = Scratch::new("true", happy_script());
    s.write_project(
        "scratch",
        "true",
        &format!(
            "[remote_runs]\nkind = \"github-actions\"\napi = \"{url}\"\nrepo = \"o/r\"\n\
             token = \"env:MASON_COORD_ONLY_TOKEN\"\nruns_on = \"ubuntu-latest\"\n\
             mode = \"favor-remote\"\n"
        ),
    );
    let d = s.start();
    // Without the switch this project falls back to this Mac.
    let site = mason_daemon::remote::site_for(&d, "scratch", &s.repo).expect("a remote project");
    assert!(site.fallback_local);
    assert!(!site.default_label_free);
    // `favor-local` takes a run back too, whatever the project's default runner label (#3971).
    mason_daemon::place::set_project_mode(&d, "scratch", mason_daemon::place::Mode::FavorLocal)
        .unwrap();
    let site = mason_daemon::remote::site_for(&d, "scratch", &s.repo).unwrap();
    assert!(site.fallback_local && site.default_label_free);
    mason_daemon::place::set_global(&d, mason_daemon::place::Mode::Local, "test").unwrap();
    coordinator(&s);
    wait_for("the switch to be read", 30, || {
        mason_daemon::place::coordinator_only(&d)
    });
    let site = mason_daemon::remote::site_for(&d, "scratch", &s.repo).unwrap();
    assert!(!site.fallback_local, "a coordinator takes no run back");
    let exec = mason_daemon::remote::executor_global(&d, "scratch");
    assert!(exec.is_off_machine(), "{exec:?}");
}
