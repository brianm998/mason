// SPDX-License-Identifier: GPL-3.0-or-later

//! A runtime is healthy only after it serves, and a rollback does not undo itself (#2382).
//! c2 is a build whose daemon fails to open the store; run with `--healthy-after-ms 0`
//! the old sleeping timer would still have marked it healthy.

#![cfg(unix)]

use crate::support::*;
use crate::update::{source, start, status, wait_status};
use serde_json::{json, Value};
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

/// Start the loader as the service manager would, until a daemon answers (bounded).
/// Returns that daemon and how many starts it took.
fn restart_until_up(s: &Scratch, max: u32) -> (Child, u32) {
    let mut tries = 0;
    loop {
        tries += 1;
        assert!(tries <= max, "no daemon came up after {max} restarts");
        let cfg = s.config();
        let mut c = s
            .command(env!("CARGO_BIN_EXE_masond"))
            .args(["--managed", "--healthy-after-ms", "0", "--port", "0"])
            .args([
                "--data-dir",
                &s.data_dir.display().to_string(),
                "--config-dir",
                &s.config_dir.display().to_string(),
            ])
            .args([
                "--host-bin",
                &cfg.host_bin.display().to_string(),
                "--mcp-bin",
                &cfg.mcp_bin.display().to_string(),
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let end = Instant::now() + Duration::from_secs(120);
        loop {
            if c.try_wait().unwrap().is_some() {
                break;
            }
            if std::fs::read_to_string(s.data_dir.join("daemon.json"))
                .ok()
                .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                .is_some_and(|v| v["pid"].as_u64() == Some(u64::from(c.id())))
            {
                return (c, tries);
            }
            assert!(
                Instant::now() < end,
                "start {tries} neither died nor came up"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

fn boots(s: &Scratch) -> String {
    std::fs::read_to_string(s.data_dir.join("runtimes/boots.log")).unwrap_or_default()
}

#[test]
fn a_build_that_fails_before_the_store_opens_is_never_healthy_and_never_comes_back() {
    let s = Scratch::new("true", json!({"steps": {}}));
    // A data directory whose `store.db` is no database: the store cannot be opened. (A
    // configuration that does not parse is a refusal, not a crash.)
    let bad = s.root.path().join("baddata");
    std::fs::create_dir_all(&bad).unwrap();
    std::fs::write(bad.join("store.db"), "not a database\n".repeat(100)).unwrap();
    let bad_path = bad.display().to_string();
    let src = source(
        &s,
        &[&[] as &[(&str, &str)], &[("bad-start", bad_path.as_str())]],
    );
    let (c1, c2) = (src.shas[0].clone(), src.shas[1].clone());
    let mut m = start(&s);
    s.mason_ok(&["update", "--sha", &c1]);
    wait_status(&s, "c1 to run", 90, |v| v["running"] == c1.as_str());
    wait_for("c1 to be recorded healthy", 120, || {
        boots(&s)
            .lines()
            .any(|l| l.contains(&format!("{c1} healthy")))
    });
    let _ = s.mason(&["update", "--sha", &c2]);
    let end = Instant::now() + Duration::from_secs(60);
    while m.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "c2 never took over");
        std::thread::sleep(Duration::from_millis(100));
    }
    let (mut daemon, tries) = restart_until_up(&s, 8);
    let v = wait_status(&s, "the rolled-back daemon", 60, |v| {
        v["running"].is_string()
    });
    assert_eq!(v["running"], c1.as_str(), "{v:#}");
    assert!((3..=4).contains(&tries), "started {tries} times");
    // Nor in the log of the data directory c2 ran on.
    let theirs = std::fs::read_to_string(bad.join("runtimes/boots.log")).unwrap_or_default();
    for log in [boots(&s), theirs] {
        assert!(log.lines().all(|l| !l.contains(&format!("{c2} healthy"))));
    }
    let prev = std::fs::read_to_string(s.data_dir.join("runtimes/previous")).unwrap_or_default();
    assert!(!prev.contains(&c2), "previous names the bad build: {prev}");
    assert_eq!(v["rollback_rule"], "short", "{v:#}");
    // c1 is killed three times more: the loader never goes back to c2.
    for _ in 0..3 {
        let _ = daemon.kill();
        let _ = daemon.wait();
        kill_hosts(&s.data_dir);
        let (d, _) = restart_until_up(&s, 8);
        daemon = d;
        let v = status(&s);
        assert_eq!(v["running"], c1.as_str(), "{v:#}");
    }
    assert!(boots(&s)
        .lines()
        .all(|l| !l.contains(&format!("{c2} healthy"))));
    let _ = daemon.kill();
    let _ = daemon.wait();
    kill_hosts(&s.data_dir);
}
