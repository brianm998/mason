// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! #2861: the coverage job sees code that tests run in child processes. A scratch workspace has
//! a helper binary and two tests that start it (as `support::bin` does under the job: from
//! `MASON_COVMAP_BINS`); one stops it with SIGTERM. The job (`masond covmap-job`) must map
//! functions of the helper to both tests. Needs the `llvm-tools` component; without it the test
//! says so and returns. `stop_child` is the path `Masond::drop` takes under `MASON_COVMAP`.

#[cfg(unix)]
use crate::support::{
    explore_turn, stop_child, wait_for, Scratch, Stop, TASK_SCRIPT_COMMIT,
};
use mason_daemon::covmap::{llvm_tools, CoverageMap};
use serde_json::json;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};

fn put(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

const HELPER: &str = r#"
extern "C" {
    fn signal(sig: i32, handler: extern "C" fn(i32)) -> usize;
}

extern "C" fn on_term(_: i32) {
    std::process::exit(0);
}

fn serve() {
    unsafe {
        signal(15, on_term);
    }
    println!("ready");
    loop {
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("wait") {
        serve();
    }
    println!("once");
}
"#;

const TESTS: &str = r#"
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};

fn helper() -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var("MASON_COVMAP_BINS").unwrap()).join("helper")
}

#[test]
fn runs_helper() {
    let o = Command::new(helper()).arg("once").output().unwrap();
    assert!(o.status.success());
}

#[test]
fn stops_helper() {
    let mut c = Command::new(helper())
        .arg("wait")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(c.stdout.take().unwrap()).read_line(&mut line).unwrap();
    Command::new("kill").args(["-TERM", &c.id().to_string()]).status().unwrap();
    c.wait().unwrap();
}
"#;

fn scratch(root: &Path) {
    put(
        root,
        "Cargo.toml",
        "[workspace]\nresolver = \"2\"\nmembers = [\"crates/scratch\", \"crates/helper\"]\n",
    );
    for (n, extra) in [("scratch", ""), ("helper", "")] {
        put(
            root,
            &format!("crates/{n}/Cargo.toml"),
            &format!("[package]\nname = \"{n}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n{extra}"),
        );
    }
    put(
        root,
        "crates/scratch/src/lib.rs",
        "pub fn f() -> u32 { 1 }\n",
    );
    put(root, "crates/scratch/tests/it.rs", TESTS);
    put(root, "crates/helper/src/main.rs", HELPER);
    // A binary is built for the job's `cargo test --no-run` when a test of its package exists.
    put(
        root,
        "crates/helper/tests/smoke.rs",
        "#[test]\nfn smoke() {}\n",
    );
    put(root, ".gitignore", "target/\ncovmap-shard-*.kv\n");
    for args in [
        vec!["init", "-q"],
        vec!["add", "."],
        vec![
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "commit",
            "-q",
            "-m",
            "x",
        ],
    ] {
        let o = Command::new("git")
            .args(&args)
            .current_dir(root)
            .output()
            .unwrap();
        assert!(o.status.success(), "{args:?}");
    }
}

#[test]
fn job_maps_helper_binary_functions() {
    if llvm_tools().is_none() {
        eprintln!("llvm-tools is not installed: the job is not run here");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let wt = d.path().join("wt");
    scratch(&wt);
    let env_root = crate::support::clean::root();
    let st = crate::support::clean::command(env_root.path(), env!("CARGO_BIN_EXE_masond"))
        .arg("covmap-job")
        .current_dir(&wt)
        .env("MASON_COVMAP_COMMIT", "abcdef0123")
        .env("MASON_SHARDS", "1")
        .env("MASON_SHARD", "1")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("RUSTFLAGS")
        .stdin(Stdio::null())
        .status()
        .unwrap();
    assert!(st.success(), "{st:?}");
    let text = std::fs::read_to_string(wt.join("covmap-shard-1.kv")).unwrap();
    let map = CoverageMap::decode(&text).unwrap();
    for name in ["runs_helper", "stops_helper"] {
        let key = map
            .test_keys()
            .find(|k| k.ends_with(name))
            .unwrap_or_else(|| panic!("{name} is not in the map"))
            .to_string();
        assert!(
            map.fns_of(&key)
                .any(|f| f.starts_with("crates/helper/src/main.rs::")),
            "{name} holds no function of the helper: {:?}",
            map.fns_of(&key).collect::<Vec<_>>()
        );
    }
}

#[cfg(unix)]
fn ignoring_sigterm() -> std::process::Child {
    let mut c = Command::new("sh")
        .args(["-c", "trap '' TERM; echo ready; exec sleep 60"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    // Once it says so the signal is ignored, and stays so across the `exec`.
    let mut line = String::new();
    BufReader::new(c.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    c
}

#[test]
#[cfg(unix)]
fn stop_child_kills_only_after_the_polls() {
    let mut c = ignoring_sigterm();
    let mut ticks = 0u32;
    let how = stop_child(&mut c, 7, &mut || ticks += 1);
    assert_eq!(how, Stop::Killed);
    assert_eq!(ticks, 7);
    assert!(c.try_wait().unwrap().is_some());
}

#[test]
#[cfg(unix)]
fn stop_child_lets_a_child_that_obeys_sigterm_exit() {
    let mut c = Command::new("sleep").arg("60").spawn().unwrap();
    // The default action ends it; the polls only wait for that.
    let how = stop_child(&mut c, 100_000, &mut || {
        std::thread::sleep(std::time::Duration::from_millis(1))
    });
    assert_eq!(how, Stop::Exited);
}

/// What an instrumented program does when its profile variable is lost: it writes the profile
/// into its current directory. Then the directory's state goes to `status`, and it is cleaned so
/// that the task goes on either way. No quotes: the command is also a project's `test` string.
#[cfg(unix)]
fn like_an_instrumented_program(status: &Path) -> String {
    let status = status.display();
    format!(
        "test x$LLVM_PROFILE_FILE != x || : > default_0_1.profraw; \
         git status --porcelain --untracked-files=all > {status}.tmp; rm -f default_0_1.profraw; \
         mv {status}.tmp {status}"
    )
}

#[test]
#[cfg(unix)]
fn a_step_and_an_agent_leave_no_profile_in_the_worktree() {
    let out = tempfile::tempdir().unwrap();
    let agent = out.path().join("agent.status");
    let step = out.path().join("step.status");
    let script = json!({"steps": {"explore": [explore_turn()], "develop": [[
        {"sh": like_an_instrumented_program(&agent)},
        {"sh": TASK_SCRIPT_COMMIT},
        {"call": {"tool": "submit_change", "args": {"summary": "added hello.txt", "head": "$HEAD"}}}
    ]]}});
    let s = Scratch::new(&like_an_instrumented_program(&step), script);
    let profile = out.path().join("p-%p-%m.profraw").display().to_string();
    let mut m = s.masond(
        &[],
        &[("MASON_COVMAP", "1"), ("LLVM_PROFILE_FILE", &profile)],
    );
    s.wait_daemon(&mut m);
    s.mason_ok(&["task", "add", "One", "--body", "Do it.", "--explored"]);
    wait_for("the agent and the suite step ran", 120, || {
        agent.exists() && step.exists()
    });
    for f in [&agent, &step] {
        let left = std::fs::read_to_string(f).unwrap();
        assert!(!left.contains("profraw"), "{}: {left}", f.display());
    }
}
