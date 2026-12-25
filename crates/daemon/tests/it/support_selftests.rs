// SPDX-License-Identifier: GPL-3.0-or-later

//! Self-tests of the daemon test harness in `support`, run once here and not in every target that
//! declares `mod support;`.

use crate::support::*;
use std::process::Command;
use std::time::Duration;

#[test]
fn the_floor_comes_from_the_variable_and_is_900_without_it() {
    assert_eq!(floor_from(None), 900);
    assert_eq!(floor_from(Some("180")), 180);
    assert_eq!(floor_from(Some(" 60 ")), 60);
    assert_eq!(floor_from(Some("")), 900);
    assert_eq!(floor_from(Some("soon")), 900);
    assert_eq!(floor_from(Some("0")), 900);
    // What the real helper uses is the same function of the real environment.
    let set = std::env::var("MASON_TEST_MIN_WAIT_S").ok();
    assert_eq!(min_wait_secs(), floor_from(set.as_deref()));
}

/// The test above, in a child of this binary with the variable set and unset (was s779): only
/// that shows the real helper reads the environment.
#[test]
fn the_floor_variable_reaches_a_real_wait() {
    for floor in [Some("180"), None] {
        let mut child = Command::new(std::env::current_exe().unwrap());
        child.args([
            "--exact",
            "support_selftests::the_floor_comes_from_the_variable_and_is_900_without_it",
        ]);
        match floor {
            Some(v) => child.env("MASON_TEST_MIN_WAIT_S", v),
            None => child.env_remove("MASON_TEST_MIN_WAIT_S"),
        };
        let out = child.output().unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success(), "{floor:?}: {said}");
        assert!(said.contains("1 passed"), "{floor:?}: {said}");
    }
}

#[test]
fn a_wait_that_gives_up_names_the_floor_it_was_given() {
    let r = wait_loop(
        "x",
        floor_from(Some("180")),
        &mut || true,
        &mut || {},
        &mut || Poll::Pending,
    );
    assert_eq!(r.unwrap_err(), "timed out after 180s waiting for x");
}

#[test]
fn a_wait_that_can_no_longer_succeed_stops_at_once() {
    let mut polls = 0;
    let mut ticks = 0;
    let r = wait_loop(
        "task 3 to reach Failed",
        900,
        &mut || false, // the floor never runs out in this test
        &mut || ticks += 1,
        &mut || {
            polls += 1;
            if polls == 3 {
                Poll::Never("task 3 reached Landed".into())
            } else {
                Poll::Pending
            }
        },
    );
    let e = r.unwrap_err();
    assert!(e.contains("task 3 reached Landed"), "{e}");
    assert!(!e.contains("timed out"), "{e}");
    assert_eq!(polls, 3);
    assert_eq!(ticks, 2);
}

#[test]
fn a_wait_still_able_to_succeed_runs_to_its_deadline() {
    let mut polls = 0;
    let mut left = 5;
    let r = wait_loop(
        "x",
        900,
        &mut || {
            left -= 1;
            left == 0
        },
        &mut || {},
        &mut || {
            polls += 1;
            Poll::Pending
        },
    );
    assert_eq!(r.unwrap_err(), "timed out after 900s waiting for x");
    assert_eq!(polls, 5);
}

#[test]
fn a_wait_that_succeeds_late_still_succeeds() {
    let mut polls = 0;
    let r = wait_loop("x", 900, &mut || false, &mut || {}, &mut || {
        polls += 1;
        if polls == 40 {
            Poll::Done
        } else {
            Poll::Pending
        }
    });
    assert!(r.is_ok());
    assert_eq!(polls, 40);
}

/// A wait for a daemon's death (an injected crash) is not failed by that death: it may come
/// between the look at the condition and the look for a dead daemon (#3941).
#[cfg(unix)]
#[test]
fn a_wait_for_a_daemons_exit_is_not_failed_by_the_exit() {
    let mut child = Command::new("/bin/sh")
        .args(["-c", "exit 3"])
        .spawn()
        .unwrap();
    DAEMONS.with(|d| d.borrow_mut().push(child.id()));
    while daemon_gone().is_none() {
        std::thread::sleep(Duration::from_millis(20));
    }
    // The look before the 20th poll's `daemon_gone` still says the daemon runs.
    let mut polls = 0;
    let done = try_wait("the crash", 900, 1, || {
        polls += 1;
        if polls <= 20 {
            Poll::Pending
        } else {
            Poll::Done
        }
    });
    // A wait for something else still fails at once.
    let gone = try_wait("a thing", 900, 1, || Poll::Pending);
    DAEMONS.with(|d| d.borrow_mut().clear());
    let _ = child.wait();
    assert_eq!(done, Ok(()));
    assert!(gone.unwrap_err().contains("exited"));
}

#[test]
fn a_daemon_that_exited_is_named() {
    let mut child = Command::new("/bin/sh")
        .args(["-c", "exit 3"])
        .spawn()
        .unwrap();
    let pid = child.id();
    DAEMONS.with(|d| d.borrow_mut().push(pid));
    // Let it exit without reaping it, as a crashed daemon would be.
    let mut why = None;
    let r = wait_loop(
        "a thing",
        900,
        &mut || false,
        &mut || std::thread::sleep(Duration::from_millis(20)),
        &mut || match daemon_gone() {
            Some(w) => {
                why = Some(w.clone());
                Poll::Never(w)
            }
            None => Poll::Pending,
        },
    );
    let e = r.unwrap_err();
    assert!(e.contains("exited") && e.contains(&pid.to_string()), "{e}");
    assert!(!e.contains("timed out"), "{e}");
    DAEMONS.with(|d| d.borrow_mut().clear());
    let _ = child.wait();
    assert!(why.is_some());
}

const KEYS: &[&str] = &[
    "batch_formed",
    "batch_merged",
    "land_after_fetch",
    "after_append:TaskFiled@1",
    "x",
    "y",
    "z",
];

fn sample(id: &str) -> Vec<&'static str> {
    let id = id.to_string();
    let env = move |k: &str| (k == "MASON_RUN_ID").then(|| id.clone());
    KEYS.iter()
        .copied()
        .filter(|k| crash_selected(k, &env))
        .collect()
}

#[test]
fn the_sample_is_deterministic() {
    assert_eq!(sample("1001"), sample("1001"));
}

#[test]
fn consecutive_run_ids_cover_every_boundary() {
    let mut seen: Vec<&str> = (1000..1000 + CRASH_SLICES)
        .flat_map(|i| sample(&i.to_string()))
        .collect();
    seen.sort();
    let mut want = KEYS.to_vec();
    want.sort();
    assert_eq!(seen, want);
}

#[test]
fn different_run_ids_pick_different_samples() {
    assert_ne!(sample("1000"), sample("1001"));
}

#[test]
fn crash_all_and_nightly_pick_everything() {
    for pairs in [
        &[("MASON_RUN_ID", "7"), ("MASON_CRASH_ALL", "1")][..],
        &[("MASON_RUN_ID", "7"), ("MASON_NIGHTLY", "1")][..],
        &[("GITHUB_RUN_ID", "7"), ("GITHUB_EVENT_NAME", "schedule")][..],
        &[][..],
    ] {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect();
        let env = |k: &str| pairs.iter().find(|(a, _)| a == k).map(|(_, v)| v.clone());
        assert!(KEYS.iter().all(|k| crash_selected(k, &env)));
    }
}
