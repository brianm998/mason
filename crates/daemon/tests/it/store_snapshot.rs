// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]
// Unix-only: stops the daemon with a signal.

//! World snapshots (task 2402): a daemon that is stopped and started again reduces only the
//! events after its newest snapshot, and one whose snapshot belongs to another build reduces
//! them all. Either way the tasks are as they were. Counts events (`replayed_events` in
//! `/status`), never time.

use crate::support;
use rusqlite::Connection;
use serde_json::{json, Value};
use support::*;

/// A snapshot every 3 events, so one landed task passes the interval several times.
const EVERY: &str = "3";

fn views(s: &Scratch) -> Value {
    let listed: Value =
        serde_json::from_str(&s.mason_ok(&["task", "list", "--json"])).expect("task list json");
    let mut out: Vec<Value> = listed["tasks"]
        .as_array()
        .expect("tasks")
        .iter()
        .map(|t| {
            let shown = s.task_json(t["id"].as_u64().expect("task id"));
            json!({"id": t["id"], "title": shown["title"], "state": shown["state"]})
        })
        .collect();
    out.sort_by_key(|v| v["id"].as_u64());
    Value::Array(out)
}

fn status(s: &Scratch) -> Value {
    serde_json::from_str(&s.mason_ok(&["status", "--json"])).expect("status json")
}

fn stop(s: &Scratch, mut m: Masond) {
    let st = std::process::Command::new("kill")
        .args(["-TERM", &m.child.id().to_string()])
        .status()
        .unwrap();
    assert!(st.success());
    let exit = m.child.wait().unwrap();
    assert!(exit.success(), "exit status {exit}");
    kill_hosts(&s.data_dir);
}

/// The log's last sequence number and the sequence numbers of the stored snapshots.
fn log_and_snapshots(s: &Scratch) -> (u64, Vec<u64>) {
    let c = Connection::open(s.data_dir.join("store.db")).unwrap();
    let last: i64 = c
        .query_row("SELECT MAX(seq) FROM events", [], |r| r.get(0))
        .unwrap();
    let mut st = c
        .prepare("SELECT seq FROM world_snapshots ORDER BY seq")
        .unwrap();
    let snaps = st
        .query_map([], |r| r.get::<_, i64>(0))
        .unwrap()
        .map(|r| r.unwrap() as u64)
        .collect();
    (last as u64, snaps)
}

#[test]
fn a_restart_replays_only_the_tail_and_a_foreign_snapshot_replays_everything() {
    let s = Scratch::new("test -f hello.txt", happy_script());
    let mut m = s.masond(&[], &[("MASON_SNAPSHOT_EVERY", EVERY)]);
    s.wait_daemon(&mut m);
    s.mason_ok(&[
        "task",
        "add",
        "Add a hello file",
        "--body",
        "Create hello.txt.",
    ]);
    s.wait_task(0, "landed", 300);
    let before = views(&s);
    stop(&s, m);

    // The log passed the interval, so a snapshot exists and the tail is shorter than it.
    let (last, snaps) = log_and_snapshots(&s);
    let newest = *snaps.last().expect("a snapshot was written");
    assert!(
        last > 3 && newest <= last,
        "log {last}, snapshots {snaps:?}"
    );

    let mut m = s.masond(&[], &[("MASON_SNAPSHOT_EVERY", EVERY)]);
    s.wait_daemon(&mut m);
    let st = status(&s);
    assert_eq!(
        st["replayed_events"].as_u64(),
        Some(last - newest),
        "only the events after the snapshot at {newest} (log {last}): {st}"
    );
    assert!(last - newest < last);
    assert_eq!(views(&s), before);
    stop(&s, m);

    // A snapshot another build wrote is not used: everything is replayed, and the tasks
    // are still the same.
    let (last, _) = log_and_snapshots(&s);
    Connection::open(s.data_dir.join("store.db"))
        .unwrap()
        .execute(
            "UPDATE world_snapshots SET reducer_hash = 'another build'",
            [],
        )
        .unwrap();
    let mut m = s.masond(&[], &[("MASON_SNAPSHOT_EVERY", EVERY)]);
    s.wait_daemon(&mut m);
    let st = status(&s);
    assert_eq!(st["replayed_events"].as_u64(), Some(last), "{st}");
    assert_eq!(views(&s), before);
    stop(&s, m);
}
