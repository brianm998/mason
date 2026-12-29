// SPDX-License-Identifier: GPL-3.0-or-later

//! #2857: the coverage shard job ends by itself and leaves nothing a test started. A scratch
//! workspace has one test that moves a child to a session of its own and one that hangs; the job
//! (`masond covmap-job`) must exit with its `covmap-shard-1.kv` written, with the child gone, and
//! with the hung test left pending. Needs the `llvm-tools` component (as `covmap_job`); without it
//! the test says so and returns.
//!
//! The child's parent exits at once, so only the job's environment tag finds it: read from
//! `/proc` on Linux and from `ps -E` on macOS.

use mason_daemon::covmap::{llvm_tools, CoverageMap};
use std::path::Path;
use std::process::Command;

fn put(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

/// A Python one-liner that starts a session of its own and sleeps (optionally ignoring SIGTERM),
/// started by the test, whose pid goes to `child.pid` beside the manifest.
fn child_code(ignore_term: bool) -> String {
    let ign = if ignore_term {
        "signal.signal(signal.SIGTERM, signal.SIG_IGN);"
    } else {
        ""
    };
    format!(
        "let c = std::process::Command::new(\"python3\")\n        .args([\"-c\", \"import os,signal,time; os.setsid(); {ign} time.sleep(600)\"])\n        .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null())\n        .spawn().unwrap();\n    std::fs::write(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/child.pid\"), c.id().to_string()).unwrap();\n"
    )
}

fn scratch(root: &Path, test_body: &str) {
    put(
        root,
        "Cargo.toml",
        "[workspace]\nresolver = \"2\"\nmembers = [\"crates/scratch\"]\n",
    );
    put(
        root,
        "crates/scratch/Cargo.toml",
        "[package]\nname = \"scratch\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    put(
        root,
        "crates/scratch/src/lib.rs",
        "pub fn f() -> u32 { 1 }\n",
    );
    put(
        root,
        "crates/scratch/tests/it.rs",
        &format!("#[test]\nfn quick() {{ assert_eq!(scratch::f(), 1); }}\n\n{test_body}"),
    );
    put(
        root,
        ".gitignore",
        "target/\nchild.pid\ncovmap-shard-*.kv\n",
    );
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

fn gone(pid: u32) -> bool {
    // A zombie is gone for this purpose: it only waits for its reaper.
    let o = Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    let s = String::from_utf8_lossy(&o.stdout);
    let s = s.trim();
    s.is_empty() || s.starts_with('Z')
}

/// Waits (bounded) for a killed process to leave: a kill is asynchronous, so one look can see it
/// still exiting. This waits for an effect; it asserts nothing about speed.
fn wait_gone(pid: u32) -> bool {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(120);
    loop {
        if gone(pid) {
            return true;
        }
        if std::time::Instant::now() > end {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// Run the job on `wt`; returns its exit status once it ends (a stuck job is killed and fails).
fn run_job_process(wt: &Path, envs: &[(&str, &str)]) -> std::process::ExitStatus {
    run_job_logged(wt, envs, None)
}

/// As [`run_job_process`], with what the job says on stderr written to `log`.
fn run_job_logged(
    wt: &Path,
    envs: &[(&str, &str)],
    log: Option<&Path>,
) -> std::process::ExitStatus {
    let env_root = crate::support::clean::root();
    let mut c = crate::support::clean::command(env_root.path(), env!("CARGO_BIN_EXE_masond"));
    c.arg("covmap-job")
        .current_dir(wt)
        .env("MASON_COVMAP_COMMIT", "abcdef0123")
        .env("MASON_SHARDS", "1")
        .env("MASON_SHARD", "1")
        .env_remove("CARGO_TARGET_DIR")
        .stdin(std::process::Stdio::null());
    for (k, v) in envs {
        c.env(k, v);
    }
    if let Some(log) = log {
        c.stderr(std::fs::File::create(log).unwrap());
    }
    let mut child = c.spawn().unwrap();
    // A guard against a job that never ends, which is what is under test: not an assertion on
    // how long a healthy one takes.
    let guard = std::time::Instant::now() + std::time::Duration::from_secs(1800);
    loop {
        if let Some(st) = child.try_wait().unwrap() {
            return st;
        }
        if std::time::Instant::now() > guard {
            let _ = child.kill();
            panic!("the covmap job did not end by itself");
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

fn child_pid(wt: &Path) -> u32 {
    std::fs::read_to_string(wt.join("crates/scratch/child.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

#[test]
fn the_job_ends_by_itself_and_leaves_no_child_a_test_moved_to_its_own_session() {
    if llvm_tools().is_none() {
        eprintln!("llvm-tools is not installed: the shard job is not run here");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let wt = d.path().join("wt");
    scratch(
        &wt,
        &format!(
            "#[test]\nfn leaves_a_child() {{\n    {}}}\n",
            child_code(false)
        ),
    );
    let st = run_job_process(&wt, &[]);
    assert!(st.success(), "{st:?}");
    let text = std::fs::read_to_string(wt.join("covmap-shard-1.kv")).unwrap();
    let map = CoverageMap::decode(&text).unwrap();
    assert!(map.test_count() >= 2, "{}", map.test_count());
    assert!(
        wait_gone(child_pid(&wt)),
        "the test's child is still running"
    );
}

#[test]
fn a_test_over_the_limit_that_ignores_sigterm_and_has_a_child_in_a_new_session_is_pending() {
    if llvm_tools().is_none() {
        eprintln!("llvm-tools is not installed: the shard job is not run here");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let wt = d.path().join("wt");
    scratch(
        &wt,
        &format!(
            "#[test]\nfn hangs() {{\n    {}    loop {{ std::thread::sleep(std::time::Duration::from_secs(1)); }}\n}}\n",
            child_code(true)
        ),
    );
    let log = d.path().join("job.log");
    let st = run_job_logged(&wt, &[("MASON_COVMAP_TEST_LIMIT_SECS", "20")], Some(&log));
    assert!(st.success(), "{st:?}");
    // The stopped test is named as it happens, and again with the count at the end.
    let log = std::fs::read_to_string(log).unwrap();
    assert!(
        log.lines()
            .any(|l| l.starts_with("covmap-job: stopped ") && l.contains("hangs")),
        "{log}"
    );
    assert!(
        log.lines()
            .any(|l| l.contains("1 tests stopped at the per-test limit: ") && l.ends_with("hangs")),
        "{log}"
    );
    let text = std::fs::read_to_string(wt.join("covmap-shard-1.kv")).unwrap();
    let map = CoverageMap::decode(&text).unwrap();
    assert!(
        map.pending.iter().any(|k| k.ends_with("hangs")),
        "{:?}",
        map.pending
    );
    assert!(!map.pending.iter().any(|k| k.ends_with("quick")));
    assert!(map.test_count() >= 1);
    assert!(
        wait_gone(child_pid(&wt)),
        "the hung test's child is still running"
    );
}
