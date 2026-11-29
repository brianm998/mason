// SPDX-License-Identifier: GPL-3.0-or-later

//! `xcode_cache` (decision 1406): a step's commands get Xcode's cache settings only when the
//! project asks for them, with one store for every task. No Xcode runs here: the project's test
//! command writes down the environment it was given.

use crate::support;
use mason_core::*;
use support::*;

/// Land two tasks in a project whose test command appends its environment to a file, and return
/// what each of the two runs of that command saw.
fn environments(extra: impl Fn(&Scratch) -> String) -> (Scratch, Vec<Vec<String>>) {
    let s = Scratch::new("true", happy_script());
    let seen = s.root.path().join("env");
    std::fs::create_dir_all(&seen).unwrap();
    s.write_project(
        "scratch",
        &format!("env > {}/$(basename \"$PWD\")", seen.display()),
        &extra(&s),
    );
    let d = s.start();
    let t = file_task(&d, "Lands");
    wait_state(&d, t, State::Landed, 60);
    wait_for("the job", 15, || d.job_count() == 0);
    let file = seen.join(t.0.to_string());
    let envs = std::fs::read_to_string(&file)
        .map(|text| vec![text.lines().map(str::to_string).collect()])
        .unwrap_or_default();
    (s, envs)
}

#[test]
fn a_test_command_gets_the_cache_settings_when_the_project_sets_a_store() {
    let store = |s: &Scratch| s.root.path().join("xcode-cas");
    let (s, envs) = environments(|s| format!("xcode_cache = \"{}\"", store(s).display()));
    let env = envs
        .first()
        .expect("the test command ran in the task's worktree");
    let want = format!("COMPILATION_CACHE_CAS_PATH={}", store(&s).display());
    assert!(env.contains(&want), "{env:?}");
    assert!(env.contains(&"COMPILATION_CACHE_ENABLE_CACHING=YES".to_string()));
    assert!(env
        .iter()
        .any(|l| l.starts_with("SWIFT_OTHER_PREFIX_MAPPINGS=") && l.contains("=/^mason-worktree")));
    // Made before the build, and marked as MASON's.
    assert!(store(&s).join(".mason-xcode-cache").is_file());
}

#[test]
fn without_the_setting_a_command_gets_no_xcode_variable() {
    let (_s, envs) = environments(|_| String::new());
    let env = envs
        .first()
        .expect("the test command ran in the task's worktree");
    let xcode: Vec<&String> = env
        .iter()
        .filter(|l| l.starts_with("COMPILATION_CACHE_") || l.contains("_PREFIX_MAPPING"))
        .collect();
    assert!(xcode.is_empty(), "{xcode:?}");
}
