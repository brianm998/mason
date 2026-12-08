// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]
// Unix-only: it starts the daemon binary.

//! #2088: what a takeover cost the work in flight is kept in the store, survives the daemon
//! being started again, and `mason update --history` and `--show` count each thing once.
//! The takeover is written the way the old and new daemon write it (a fake clock stands in for
//! the drain), and a daemon process then serves it.

use crate::support;
use mason_daemon::takeover_cost::{exec_at, record_at, served_at, BatchNote, Pending};
use mason_store::Store;
use serde_json::{json, Value};
use std::time::Duration;
use support::*;

#[test]
fn a_takeover_with_a_held_check_a_replay_and_an_abandoned_batch_is_listed_once_each() {
    let s = Scratch::new("true", json!({}));
    std::fs::create_dir_all(&s.data_dir).unwrap();
    {
        let store = Store::open(s.data_dir.join("store.db")).unwrap();
        // The old daemon: a drain from 1 s to 9 s that held check #7 for 4 s, and gave up on a
        // check it had waited for.
        let mut p = Pending::default();
        p.set_kind("urgent");
        p.drain_start(1_000);
        let door = p.door_enter("check", 7, 1_500).unwrap();
        p.saw(&["#9 check (tests, 3 min)".into()]);
        p.door_leave(door, Some(4_000));
        p.drain_end(9_000, true, false, &["#9 check (tests, 5 min)".into()]);
        exec_at(&store, p, "aaaaaaaaaaaa", "bbbbbbbbbbbb", 10_000).unwrap();
        // The new daemon: serves, then one replay, one new call that folded, an abandoned batch.
        served_at(&store, "bbbbbbbbbbbb", Some("planned"), 12_000);
        assert!(record_at(&store, 13_000, |c, _| c.replays += 1));
        assert!(record_at(&store, 14_000, |c, _| {
            c.new_calls += 1;
            c.folds += 1;
        }));
        assert!(record_at(&store, 15_000, |c, _| c.batches.push(
            BatchNote {
                batch: 4,
                outcome: "abandoned".into(),
                reason: "it had no resume record".into(),
            }
        )));
    }
    let mut m = s.masond(&[], &[]);
    let mut up = false;
    for _ in 0..2400 {
        if s.mason(&["status", "--json"]).status.success() {
            up = true;
            break;
        }
        if let Some(st) = m.child.try_wait().unwrap() {
            panic!("the daemon exited: {st}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(up, "the daemon never answered");
    let history = s.mason_ok(&["update", "--history"]);
    let lines: Vec<&str> = history.lines().collect();
    assert_eq!(lines.len(), 1, "{history}");
    for want in [
        "urgent",
        "aaaaaaaa -> bbbbbbbb",
        "held 1 at the door (4.0s)",
        "abandoned 1;",
        "1 replayed, 1 new, 1 folded the base",
        "batches 0 reopened, 1 abandoned",
        "hit the wait cap",
    ] {
        assert!(lines[0].contains(want), "{want:?} not in {history}");
    }
    let id = lines[0].trim_start_matches('#').split(' ').next().unwrap();
    let shown = s.mason_ok(&["update", "--show", id]);
    assert_eq!(shown.matches("check (task #7) 4.0s").count(), 1, "{shown}");
    assert_eq!(
        shown
            .matches("#4 abandoned: it had no resume record")
            .count(),
        1,
        "{shown}"
    );
    assert!(
        shown.contains("run_check: 1 replayed, 1 new, 1 folded the base"),
        "{shown}"
    );
    let json: Value =
        serde_json::from_str(&s.mason_ok(&["update", "--history", "--json"])).unwrap();
    assert_eq!(json["takeovers"][0]["cost"]["replays"], 1);
}
