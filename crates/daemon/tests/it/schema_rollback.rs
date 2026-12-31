// SPDX-License-Identifier: GPL-3.0-or-later

//! #2376: a rollback never lands on a runtime that cannot read the database. A takeover that
//! crashes after something newer has migrated the database is not "rolled back" onto the old
//! build (which could not open it): the database is set aside and the pre-takeover backup put
//! back, or, with no backup, nothing runs. The fake builds are one binary, so neither can read
//! the database the test leaves behind; the pick-a-compatible-runtime path is covered by the
//! `decide` unit tests.

#![cfg(unix)]

use crate::support::*;
use crate::update::{source, start, status, wait_status};
use serde_json::{json, Value};
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

/// What the restart loop came to.
enum Outcome {
    Alive(Child),
    /// A start left with this status and no daemon came up.
    Exited(Option<i32>),
}

/// The service manager restarting the loader, bounded by attempts, not time.
fn restart_until_settled(s: &Scratch, attempts: usize) -> (Outcome, usize) {
    for tries in 1..=attempts {
        let cfg = s.config();
        let mut c = s
            .command(env!("CARGO_BIN_EXE_masond"))
            .args(["--managed", "--healthy-after-ms", "1500", "--port", "0"])
            .args([
                "--data-dir",
                &s.data_dir.display().to_string(),
                "--config-dir",
                &s.config_dir.display().to_string(),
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
            if let Some(st) = c.try_wait().unwrap() {
                // The loader leaves with the incompatible status when nothing can run.
                if st.code() == Some(78) {
                    return (Outcome::Exited(st.code()), tries);
                }
                break;
            }
            if std::fs::read_to_string(s.data_dir.join("daemon.json"))
                .ok()
                .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                .is_some_and(|v| v["pid"].as_u64() == Some(u64::from(c.id())))
            {
                return (Outcome::Alive(c), tries);
            }
            assert!(
                Instant::now() < end,
                "start {tries} neither died nor came up"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    panic!("no settled outcome after {attempts} restarts");
}

/// c1 runs and is healthy, c2 takes over and dies at start; then what an N+1 build would have
/// done before dying is done by hand to the live database. Returns the schema it had.
fn strand(s: &Scratch, delete_backup: bool) -> (crate::update::Src, u32, Masond) {
    let src = source(s, &[&[], &[("crash", "x")]]);
    let mut m = start(s);
    s.mason_ok(&["update", "--sha", &src.shas[0]]);
    wait_status(s, "c1 to run", 90, |v| v["running"] == src.shas[0].as_str());
    let boots = s.data_dir.join("runtimes/boots.log");
    let healthy = format!("{} healthy", src.shas[0]);
    wait_for("c1 to be recorded healthy", 120, || {
        std::fs::read_to_string(&boots).is_ok_and(|t| t.lines().any(|l| l.contains(&healthy)))
    });
    assert!(
        s.data_dir
            .join("runtimes")
            .join(&src.shas[0])
            .join("COMPAT")
            .is_file(),
        "a build records what it can read"
    );
    let o = s.mason(&["update", "--sha", &src.shas[1]]);
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("has not come back"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    let end = Instant::now() + Duration::from_secs(60);
    while m.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "the crashing build never took over");
        std::thread::sleep(Duration::from_millis(100));
    }
    let backup_for = s
        .data_dir
        .join("runtimes")
        .join(format!("backup-for-{}", src.shas[1]));
    assert!(backup_for.is_file(), "the takeover records its backup");
    if delete_backup {
        let b = std::fs::read_to_string(&backup_for).unwrap();
        std::fs::remove_file(b.trim()).unwrap();
    }
    // What a build one schema ahead did before it died: migrated, and appended an event kind
    // no build here knows.
    let db = rusqlite::Connection::open(s.config().store_path()).unwrap();
    let v: u32 = db
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    db.execute_batch("ALTER TABLE meta ADD COLUMN from_the_future TEXT")
        .unwrap();
    db.execute(
        "INSERT INTO events(at, kind, payload) VALUES (1, 'from_the_future', '')",
        [],
    )
    .unwrap();
    db.execute(
        "UPDATE meta SET value = value || char(10) || 'from_the_future' WHERE key = 'kinds'",
        [],
    )
    .unwrap();
    db.pragma_update(None, "user_version", v + 1).unwrap();
    drop(db);
    (src, v, m)
}

/// The shas of boots.log in order, a run of the same one counted once.
fn runtimes_in_order(s: &Scratch) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for l in std::fs::read_to_string(s.data_dir.join("runtimes/boots.log"))
        .unwrap()
        .lines()
    {
        if let Some(sha) = l.split_whitespace().nth(1) {
            if out.last().map(String::as_str) != Some(sha) {
                out.push(sha.to_string());
            }
        }
    }
    out
}

#[test]
fn a_database_nothing_can_read_is_restored_from_the_takeover_backup() {
    let s = Scratch::new("true", json!({"steps": {}}));
    let (src, v, _dead) = strand(&s, false);
    let (outcome, _) = restart_until_settled(&s, 8);
    let Outcome::Alive(mut daemon) = outcome else {
        panic!("no daemon came up")
    };
    let st = wait_status(&s, "the restored daemon", 60, |v| v["running"].is_string());
    assert_eq!(st["running"], src.shas[0].as_str(), "{st:#}");
    let alert = st["alert"].as_str().expect("an alert is raised");
    assert!(
        alert.contains(&format!("schema {}", v + 1)) && alert.contains(&format!("schema {v}")),
        "both schema versions: {alert}"
    );
    assert!(
        alert.contains("stranded-") && alert.contains("pre-takeover backup"),
        "{alert}"
    );
    let stranded: Vec<_> = std::fs::read_dir(s.data_dir.join("runtimes/backups"))
        .unwrap()
        .flatten()
        .filter(|e| {
            let n = e.file_name().to_string_lossy().to_string();
            n.starts_with("stranded-") && n.ends_with(".db")
        })
        .collect();
    assert_eq!(stranded.len(), 1, "the live database is kept, not deleted");
    let kept = rusqlite::Connection::open(stranded[0].path()).unwrap();
    let kept_v: u32 = kept
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(kept_v, v + 1);
    let n: i64 = kept
        .query_row(
            "SELECT COUNT(*) FROM events WHERE kind = 'from_the_future'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 1);
    // c1, c2, c1: it never alternated.
    let order = runtimes_in_order(&s);
    assert_eq!(
        order,
        [
            src.shas[0].as_str(),
            src.shas[1].as_str(),
            src.shas[0].as_str()
        ],
        "{order:?}"
    );
    assert!(status(&s)["bad"]
        .as_array()
        .unwrap()
        .iter()
        .any(|b| *b == src.shas[1].as_str()));
    let _ = daemon.kill();
    let _ = daemon.wait();
    kill_hosts(&s.data_dir);
}

#[test]
fn with_no_backup_nothing_runs_and_the_alert_names_both_schemas() {
    let s = Scratch::new("true", json!({"steps": {}}));
    let (_src, v, _dead) = strand(&s, true);
    let (outcome, _) = restart_until_settled(&s, 8);
    assert!(
        matches!(outcome, Outcome::Exited(Some(78))),
        "nothing should run"
    );
    let alert = std::fs::read_to_string(s.data_dir.join("runtimes/alert")).unwrap();
    assert!(
        alert.contains(&format!("schema {}", v + 1)) && alert.contains(&format!("up to {v}")),
        "{alert}"
    );
    // The database is untouched: nothing was moved or deleted.
    let db = rusqlite::Connection::open(s.config().store_path()).unwrap();
    let now: u32 = db
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(now, v + 1);
    kill_hosts(&s.data_dir);
}

#[test]
fn a_build_refuses_a_newer_schema_naming_both_numbers() {
    let s = Scratch::new("true", json!({"steps": {}}));
    let path = s.config().store_path();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    drop(mason_store::Store::open(&path).unwrap());
    let ours = mason_store::migrations::SCHEMA_VERSION;
    rusqlite::Connection::open(&path)
        .unwrap()
        .pragma_update(None, "user_version", ours + 1)
        .unwrap();
    let cfg = s.config();
    let out = s
        .command(env!("CARGO_BIN_EXE_masond"))
        .args(["--port", "0"])
        .args([
            "--data-dir",
            &s.data_dir.display().to_string(),
            "--config-dir",
            &s.config_dir.display().to_string(),
            "--host-bin",
            &cfg.host_bin.display().to_string(),
            "--mcp-bin",
            &cfg.mcp_bin.display().to_string(),
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(78), "a status of its own");
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(
        said.contains(&format!("schema {}", ours + 1)) && said.contains(&format!("up to {ours}")),
        "{said}"
    );
    let v: u32 = rusqlite::Connection::open(&path)
        .unwrap()
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(v, ours + 1, "left as it was");
}

#[test]
fn a_missing_database_beside_a_stranded_one_is_not_started_empty() {
    let s = Scratch::new("true", json!({"steps": {}}));
    let backups = s.data_dir.join("runtimes/backups");
    std::fs::create_dir_all(&backups).unwrap();
    std::fs::write(backups.join("stranded-42.db"), "what was set aside").unwrap();
    let cfg = s.config();
    let said = s.data_dir.join("stderr.txt");
    let mut c = s
        .command(env!("CARGO_BIN_EXE_masond"))
        .args(["--port", "0"])
        .args([
            "--data-dir",
            &s.data_dir.display().to_string(),
            "--config-dir",
            &s.config_dir.display().to_string(),
            "--host-bin",
            &cfg.host_bin.display().to_string(),
            "--mcp-bin",
            &cfg.mcp_bin.display().to_string(),
        ])
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(&said).unwrap())
        .spawn()
        .unwrap();
    // It either refuses and leaves, or comes up and says so in daemon.json.
    let mut status = None;
    wait_for("the daemon to refuse or to come up", 120, || {
        status = c.try_wait().unwrap();
        status.is_some() || s.data_dir.join("daemon.json").exists()
    });
    if status.is_none() {
        let _ = c.kill();
        let _ = c.wait();
    }
    let said = std::fs::read_to_string(&said).unwrap();
    assert_eq!(status.and_then(|st| st.code()), Some(1), "{said}");
    assert!(said.contains("stranded-42.db"), "{said}");
    assert!(!cfg.store_path().exists(), "no empty database was made");
}
