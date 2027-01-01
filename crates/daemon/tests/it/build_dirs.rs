// SPDX-License-Identifier: GPL-3.0-or-later

//! The build directories beside `task_cache`: a comparison run's goes with the run, `mason disk`
//! counts them by kind, and stale data goes before build output still wanted.

use crate::e2e::libtest_script;
use crate::support;
use mason_core::*;
use mason_daemon::daemon::{now_ms, Daemon};
use mason_daemon::disk::FakeDisk;
use mason_daemon::sweep::sweep_once;
use mason_daemon::worktrees;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use support::*;

fn cache_root(s: &Scratch) -> PathBuf {
    s.root.path().join("cache")
}

fn extra(s: &Scratch) -> String {
    format!("task_cache = \"{}/{{task}}\"", cache_root(s).display())
}

fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

#[test]
fn a_comparison_runs_build_directory_goes_with_the_run() {
    let s = Scratch::new("true", happy_script());
    let cache = cache_root(&s);
    let seen = s.root.path().join("built-in");
    let (_, _, cmd) = libtest_script(
        &s,
        &format!(
            "n=$(basename \"$PWD\"); mkdir -p {c}/$n; echo x > {c}/$n/artifact; echo \"$n ${{CARGO_INCREMENTAL:-unset}}\" >> {seen}; \
             if [ -f README ]; then echo 'test a ... FAILED'; exit 1; fi",
            c = cache.display(),
            seen = seen.display()
        ),
    );
    s.write_project("scratch", &cmd, &format!("test_reruns = 1\n{}", extra(&s)));
    let d = s.start();
    let t = file_task(&d, "A change beside a red base");
    wait_state(&d, t, State::Landed, 120);
    let ran = std::fs::read_to_string(&seen).unwrap();
    assert!(
        ran.lines().any(|l| l.starts_with("base-r")),
        "no base check ran: {ran}"
    );
    // Its build is thrown away, so it writes no incremental data.
    assert!(
        ran.lines()
            .filter(|l| l.starts_with("base-r"))
            .all(|l| l.ends_with(" 0")),
        "{ran}"
    );
    wait_for("the comparison's build directory to go", 30, || {
        !names(&cache).iter().any(|n| n.contains("base-r"))
    });
}

/// A task whose explore run is over and whose develop run is live.
fn developing() -> (Scratch, Arc<Daemon>, TaskId) {
    let develop = json!([{"sh": TASK_SCRIPT_COMMIT}, {"sleep_ms": 60000}]);
    let s = Scratch::new(
        "true",
        json!({"steps": {"explore": [explore_turn()], "develop": [develop]}}),
    );
    s.write_project("scratch", "true", &extra(&s));
    let d = s.start_with(|c| c.disk = Some(FakeDisk::new_gb(500)));
    let t = file_task(&d, "Live");
    wait_state(&d, t, State::Developing, 60);
    (s, d, t)
}

fn plant(dir: &Path) {
    std::fs::create_dir_all(dir.join("debug")).unwrap();
    std::fs::write(dir.join("debug/artifact"), vec![0u8; 1 << 20]).unwrap();
}

#[test]
fn disk_counts_build_directories_and_the_sweep_takes_only_those_of_runs_that_are_over() {
    let (s, d, t) = developing();
    let cache = cache_root(&s);
    let w = d.world().unwrap();
    let live = w.open_run(t).unwrap();
    let over = w
        .step_runs
        .values()
        .find(|r| r.task == t && r.id != live)
        .unwrap()
        .id;
    let (over, live) = (format!("base-r{}", over.0), format!("base-r{}", live.0));
    let planted = [
        over.as_str(),
        live.as_str(),
        "base-r999999",
        "scratch-b0",
        "someones-own",
        &t.0.to_string(),
    ];
    for n in planted {
        plant(&cache.join(n));
    }
    // What a restart left beside the coverage map's target directory, and one the owner set
    // aside by hand.
    let covmap = s.data_dir.join("covmap");
    plant(&covmap.join(".removing-target-1"));
    plant(&covmap.join("target.aside-20261231"));
    let r = worktrees::report(&d, now_ms());
    let count = |state: &str| {
        r["totals"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["kind"] == "build directory" && x["state"] == state)
            .map(|x| {
                assert!(x["bytes"].as_u64().unwrap() >= 1 << 20, "{r}");
                x["count"].as_u64().unwrap()
            })
    };
    assert_eq!(count("task"), Some(1), "{r}");
    assert_eq!(count("landing slot"), Some(1), "{r}");
    assert_eq!(count("comparison run"), Some(3), "{r}");
    assert_eq!(count("other"), Some(1), "{r}");
    let acted: Vec<&Value> = r["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["kind"] == "build" && !i["action"].is_null())
        .collect();
    assert_eq!(acted.len(), 1, "{r}");
    assert!(acted[0]["path"].as_str().unwrap().ends_with(&over), "{r}");

    sweep_once(&d);
    wait_for("the sweep to remove it", 30, || {
        !names(&cache)
            .iter()
            .any(|n| n.ends_with(&over) || n.starts_with(".removing-"))
            && !covmap.join(".removing-target-1").exists()
    });
    assert!(covmap.join("target.aside-20261231/debug/artifact").exists());
    for n in planted.iter().filter(|n| **n != over) {
        assert!(cache.join(n).join("debug/artifact").exists(), "{n}");
    }
}
