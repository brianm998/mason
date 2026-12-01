// SPDX-License-Identifier: GPL-3.0-or-later

//! `xcode_cache` (decision 1406): a step's commands get Xcode's cache settings only when the
//! project asks for them, with one store for every task. No Xcode runs here: the project's test
//! command writes down the environment it was given.

use crate::support;
use mason_core::*;
use support::*;

/// Land a task in a project whose test command writes down its environment and the settings
/// file it names, and return both.
fn environment(extra: impl Fn(&Scratch) -> String) -> (Scratch, Vec<String>, String) {
    let s = Scratch::new("true", happy_script());
    let seen = s.root.path().join("env");
    std::fs::create_dir_all(&seen).unwrap();
    // The settings file is copied while the command runs: the task's directory goes at landing.
    s.write_project(
        "scratch",
        &format!(
            "o={}/$(basename $PWD); env > $o; cat $XCODE_XCCONFIG_FILE > $o.xcconfig || true",
            seen.display()
        ),
        &extra(&s),
    );
    let d = s.start();
    let t = file_task(&d, "Lands");
    wait_state(&d, t, State::Landed, 60);
    wait_for("the job", 15, || d.job_count() == 0);
    let file = seen.join(t.0.to_string());
    let env = std::fs::read_to_string(&file)
        .expect("the test command ran in the task's worktree")
        .lines()
        .map(str::to_string)
        .collect();
    let settings = std::fs::read_to_string(file.with_extension("xcconfig")).unwrap_or_default();
    (s, env, settings)
}

#[test]
fn a_test_command_gets_the_cache_settings_when_the_project_sets_a_store() {
    let store = |s: &Scratch| s.root.path().join("xcode-cas");
    let (s, env, settings) = environment(|s| format!("xcode_cache = \"{}\"", store(s).display()));
    let want = format!("COMPILATION_CACHE_CAS_PATH={}", store(&s).display());
    assert!(env.contains(&want), "{env:?}");
    assert!(
        settings.contains("COMPILATION_CACHE_ENABLE_CACHING = YES"),
        "{settings}"
    );
    assert!(settings.contains("=/^mason-worktree"), "{settings}");
    // Made before the build, and marked as MASON's.
    assert!(store(&s).join(".mason-xcode-cache").is_file());
}

#[test]
fn without_the_setting_a_command_gets_no_xcode_variable() {
    let (_s, env, settings) = environment(|_| String::new());
    let xcode: Vec<&String> = env
        .iter()
        .filter(|l| l.starts_with("COMPILATION_CACHE_") || l.starts_with("XCODE_XCCONFIG_FILE="))
        .collect();
    assert!(xcode.is_empty(), "{xcode:?}");
    assert_eq!(settings, "");
}
