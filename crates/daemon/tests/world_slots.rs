// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]
//! The scratch-world limit holds across processes, counted by lock files held.

mod support;

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use support::slots;

const LIMIT: usize = 3;

/// Run as a child of `limit_holds_across_processes`: take as many slots as it can,
/// say how many, and hold them until the parent closes stdin.
#[test]
fn slots_child() {
    let Some(dir) = std::env::var_os("MASON_SLOTS_CHILD_DIR") else {
        return;
    };
    let dir = std::path::PathBuf::from(dir);
    let mut held = Vec::new();
    while held.len() < LIMIT + 2 {
        match slots::try_take(&dir, LIMIT) {
            Some(h) => held.push(h),
            None => break,
        }
    }
    // libtest has already written "test slots_child ... " without a newline.
    println!("\nHELD {}", held.len());
    let mut s = String::new();
    let _ = std::io::stdin().read_line(&mut s);
}

#[test]
fn limit_holds_across_processes() {
    let dir = tempfile::tempdir().unwrap();
    let exe = std::env::current_exe().unwrap();
    let mut children: Vec<_> = (0..2)
        .map(|_| {
            Command::new(&exe)
                .args(["--exact", "slots_child", "--nocapture", "--test-threads=1"])
                .env("MASON_SLOTS_CHILD_DIR", dir.path())
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    // Read each child's report on a thread, so a child that never reports fails the test
    // (with what it did print) instead of leaving it waiting for ever.
    let mut total = 0;
    for c in &mut children {
        let out = c.stdout.take().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut seen = Vec::new();
            let mut lines = BufReader::new(out).lines().map_while(Result::ok);
            while let Some(l) = lines.next() {
                if let Some(n) = l.trim().strip_prefix("HELD ") {
                    let _ = tx.send(Ok(n.parse::<usize>().unwrap()));
                    // Keep draining: a closed pipe would fail the child's own output.
                    for _ in lines {}
                    return;
                }
                seen.push(l);
            }
            let _ = tx.send(Err(seen));
        });
        match rx.recv_timeout(std::time::Duration::from_secs(120)) {
            Ok(Ok(n)) => total += n,
            other => {
                for c in &mut children {
                    let _ = c.kill();
                }
                panic!("child did not report: {other:?}");
            }
        }
    }
    // Both children are still holding: nothing is timed, the locks are counted.
    let held = slots::held_count(dir.path(), LIMIT);
    assert!(held <= LIMIT, "{held} slots held of {LIMIT}");
    assert_eq!(total, LIMIT, "two children together got {total}");
    assert_eq!(held, LIMIT);
    assert!(slots::try_take(dir.path(), LIMIT).is_none());
    for c in &mut children {
        drop(c.stdin.take());
        assert!(c.wait().unwrap().success());
    }
    assert_eq!(slots::held_count(dir.path(), LIMIT), 0);
}

/// Run as a child of `a_process_waiting_for_a_slot_gets_its_share`: be present in the
/// directory without holding a slot, say so, and stay until the parent closes stdin.
#[test]
fn present_child() {
    let Some(dir) = std::env::var_os("MASON_PRESENT_CHILD_DIR") else {
        return;
    };
    let _here = slots::join(std::path::Path::new(&dir));
    println!("\nPRESENT");
    let mut s = String::new();
    let _ = std::io::stdin().read_line(&mut s);
}

/// Wait for a child's marker line, keeping its stdout drained afterwards.
fn await_line(c: &mut std::process::Child, marker: &'static str) {
    let out = c.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut lines = BufReader::new(out).lines().map_while(Result::ok);
        while let Some(l) = lines.next() {
            if l.trim() == marker {
                let _ = tx.send(());
                for _ in lines {}
                return;
            }
        }
    });
    if rx
        .recv_timeout(std::time::Duration::from_secs(120))
        .is_err()
    {
        let _ = c.kill();
        panic!("child never printed {marker}");
    }
}

#[test]
fn a_process_waiting_for_a_slot_gets_its_share() {
    const FOUR: usize = 4;
    let dir = tempfile::tempdir().unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "present_child",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("MASON_PRESENT_CHILD_DIR", dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    await_line(&mut child, "PRESENT");

    // Two processes want slots, so this one stops at half of them and leaves the rest free.
    let mut held: Vec<_> = std::iter::from_fn(|| slots::try_take(dir.path(), FOUR)).collect();
    assert_eq!(held.len(), slots::share(FOUR, 2));
    assert_eq!(slots::held_count(dir.path(), FOUR), 2);

    // Once the other has gone, its share is this one's to take.
    drop(child.stdin.take());
    assert!(child.wait().unwrap().success());
    held.extend(std::iter::from_fn(|| slots::try_take(dir.path(), FOUR)));
    assert_eq!(held.len(), FOUR);
    drop(held);
    assert_eq!(slots::held_count(dir.path(), FOUR), 0);
}

#[test]
fn a_presence_file_nobody_holds_is_not_counted_and_is_swept() {
    let dir = tempfile::tempdir().unwrap();
    let procs = dir.path().join("procs");
    std::fs::create_dir_all(&procs).unwrap();
    let stale = procs.join("1.lock");
    std::fs::write(&stale, "").unwrap();
    assert_eq!(slots::present(dir.path()), 0);
    assert!(!stale.exists());
    // Alone, this process may take every slot.
    let held: Vec<_> = std::iter::from_fn(|| slots::try_take(dir.path(), 3)).collect();
    assert_eq!(held.len(), 3);
    assert_eq!(slots::present(dir.path()), 1);
    drop(held);
    assert_eq!(slots::present(dir.path()), 0);
}

#[test]
fn a_thread_holding_a_world_takes_its_next_one_without_waiting() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    // On a thread of its own, so a claim that waits fails the test instead of hanging it.
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let patience = std::time::Duration::from_secs(24 * 3600);
        let first = slots::claim(&path, 1, patience);
        let second = slots::claim(&path, 1, patience);
        let got = (first.held.is_some(), second.held.is_some());
        // With the first gone but the second alive, the thread still holds a world.
        drop(first);
        let third = slots::claim(&path, 1, patience);
        let fourth = slots::claim(&path, 1, patience);
        let later = (third.held.is_some(), fourth.held.is_some());
        drop((second, third, fourth));
        let alone = slots::claim(&path, 1, patience).held.is_some();
        let _ = tx.send((got, later, alone));
    });
    let seen = rx
        .recv_timeout(std::time::Duration::from_secs(120))
        .expect("a claim waited while its thread held a world");
    // A free slot is still taken; with none free the claim goes ahead without one.
    assert_eq!(seen, ((true, false), (true, false), true));
}

/// Wait until `n` `take`s of this process are queued in `dir`.
fn await_queued(dir: &std::path::Path, n: usize) {
    let end = std::time::Instant::now() + LONG;
    while slots::queued(dir) != n {
        assert!(std::time::Instant::now() < end, "never {n} queued");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

const LONG: std::time::Duration = std::time::Duration::from_secs(120);

#[test]
fn waits_of_one_process_are_served_in_the_order_they_came() {
    let dir = tempfile::tempdir().unwrap();
    let first = slots::try_take(dir.path(), 1).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    for i in 0..4 {
        let (path, tx) = (dir.path().to_path_buf(), tx.clone());
        std::thread::spawn(move || {
            let held = slots::take(&path, 1, LONG);
            let _ = tx.send((i, held.is_some()));
        });
        await_queued(dir.path(), i + 1);
    }
    drop(first);
    // Each sends and then lets its slot go, which wakes the next one.
    let order: Vec<_> = (0..4).map(|_| rx.recv_timeout(LONG).unwrap()).collect();
    assert_eq!(order, [(0, true), (1, true), (2, true), (3, true)]);
    assert_eq!(slots::held_count(dir.path(), 1), 0);
}

#[test]
fn only_the_head_of_the_queue_looks_at_the_lock_files() {
    let dir = tempfile::tempdir().unwrap();
    let first = slots::try_take(dir.path(), 1).unwrap();
    let path = dir.path().to_path_buf();
    let head = std::thread::spawn(move || slots::take(&path, 1, LONG).is_some());
    await_queued(dir.path(), 1);
    let path = dir.path().to_path_buf();
    let behind = std::thread::spawn(move || {
        let held = slots::take(&path, 1, std::time::Duration::from_millis(200));
        (held.is_some(), slots::looks_on_this_thread())
    });
    assert_eq!(behind.join().unwrap(), (false, 0));
    drop(first);
    assert!(head.join().unwrap());
}

#[test]
fn a_head_that_gives_up_hands_its_turn_on() {
    let dir = tempfile::tempdir().unwrap();
    let first = slots::try_take(dir.path(), 1).unwrap();
    let path = dir.path().to_path_buf();
    let impatient = std::thread::spawn(move || {
        slots::take(&path, 1, std::time::Duration::from_millis(100)).is_some()
    });
    let path = dir.path().to_path_buf();
    let patient = std::thread::spawn(move || slots::take(&path, 1, LONG).is_some());
    assert!(!impatient.join().unwrap());
    drop(first);
    assert!(patient.join().unwrap());
    assert_eq!(slots::queued(dir.path()), 0);
}

#[test]
fn a_waiter_gets_a_slot_another_process_lets_go() {
    let dir = tempfile::tempdir().unwrap();
    let mut holder = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "holder_child", "--test-threads=1", "--nocapture"])
        .env("MASON_HOLD_DIR", dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    await_line(&mut holder, "HELD 2");
    let path = dir.path().to_path_buf();
    let waiter = std::thread::spawn(move || slots::take(&path, 2, LONG).is_some());
    await_queued(dir.path(), 1);
    drop(holder.stdin.take());
    assert!(holder.wait().unwrap().success());
    assert!(waiter.join().unwrap());
}

#[test]
fn a_released_slot_is_left_to_others_only_at_an_even_split() {
    // Alone, always taken again at once.
    assert!(!slots::yields(7, 8, 1));
    // Two processes, one below half: taken again. At half: nothing to give.
    assert!(!slots::yields(3, 8, 2));
    assert!(slots::yields(4, 8, 2));
    // Eight slots among three: a process back at two leaves the odd one to the others.
    assert!(!slots::yields(1, 8, 3));
    assert!(slots::yields(2, 8, 3));
    // More processes than slots: everybody takes turns.
    assert!(slots::yields(0, 2, 5));
}

#[test]
fn shares_round_up_so_no_slot_is_left_idle() {
    assert_eq!(slots::share(8, 1), 8);
    assert_eq!(slots::share(8, 3), 3);
    assert_eq!(slots::share(3, 2), 2);
    assert_eq!(slots::share(2, 5), 1);
    assert_eq!(slots::share(4, 0), 4);
}

/// A test that cannot get a world slot goes ahead without one, so its patience only delays it.
/// At ten minutes the recorded times of one-second tests were 284 to 602 s; keep it to minutes.
#[test]
fn the_wait_for_a_world_slot_is_minutes_not_ten() {
    let p = support::WORLD_PATIENCE;
    assert!(p >= std::time::Duration::from_secs(30), "{p:?}");
    assert!(p <= std::time::Duration::from_secs(180), "{p:?}");
}

/// Run as a child of `a_passing_tests_world_wait_reaches_the_log`.
#[test]
fn world_wait_child() {
    if std::env::var_os("MASON_WAIT_CHILD").is_none() {
        return;
    }
    support::report_world_wait(1234, "some::test");
}

/// The wait line must be in the log of a test that passes, with libtest's output capture on (as
/// it is under `cargo test`): `eprintln!` was swallowed there, so the recorded times kept the
/// waits.
#[test]
fn a_passing_tests_world_wait_reaches_the_log() {
    let out = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "world_wait_child", "--test-threads=1"])
        .env("MASON_WAIT_CHILD", "1")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.lines().any(|l| l == "mason-world-wait 1234 some::test"),
        "stderr: {err}\nstdout: {}",
        String::from_utf8_lossy(&out.stdout)
    );
}

/// Run as a child of the holder tests: with `MASON_HOLD_DIR` set, hold every slot (limit 2) from
/// a thread named `holder::test` until stdin closes.
#[test]
fn holder_child() {
    let Some(dir) = std::env::var_os("MASON_HOLD_DIR") else {
        return;
    };
    let dir = std::path::PathBuf::from(dir);
    std::thread::Builder::new()
        .name("holder::test".into())
        .spawn(move || {
            let held: Vec<_> = (0..2).filter_map(|_| slots::try_take(&dir, 2)).collect();
            println!("\nHELD {}", held.len());
            let mut s = String::new();
            let _ = std::io::stdin().read_line(&mut s);
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Run as a child: claim with a short patience from a thread named `waiter::test`. With
/// `MASON_LEAK=1`, first leak both slots from a thread named `leaker::test` that then ends.
#[test]
fn claimer_child() {
    let Some(dir) = std::env::var_os("MASON_CLAIM_DIR") else {
        return;
    };
    let dir = std::path::PathBuf::from(dir);
    if std::env::var_os("MASON_LEAK").is_some() {
        let d = dir.clone();
        std::thread::Builder::new()
            .name("leaker::test".into())
            .spawn(move || {
                for _ in 0..2 {
                    std::mem::forget(slots::try_take(&d, 2).unwrap());
                }
            })
            .unwrap()
            .join()
            .unwrap();
    }
    std::thread::Builder::new()
        .name("waiter::test".into())
        .spawn(move || {
            let c = slots::claim(&dir, 2, std::time::Duration::from_millis(300));
            assert!(c.held.is_none());
        })
        .unwrap()
        .join()
        .unwrap();
}

fn claimer(dir: &std::path::Path, leak: bool) -> String {
    let mut c = Command::new(std::env::current_exe().unwrap());
    c.args([
        "--exact",
        "claimer_child",
        "--test-threads=1",
        "--nocapture",
    ])
    .env("MASON_CLAIM_DIR", dir);
    if leak {
        c.env("MASON_LEAK", "1");
    }
    let out = c.output().unwrap();
    assert!(out.status.success(), "{out:?}");
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn a_timeout_names_the_tests_holding_the_slots() {
    let dir = tempfile::tempdir().unwrap();
    let mut holder = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "holder_child", "--test-threads=1", "--nocapture"])
        .env("MASON_HOLD_DIR", dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    await_line(&mut holder, "HELD 2");
    let err = claimer(dir.path(), false);
    drop(holder.stdin.take());
    let _ = holder.wait();
    let line = err
        .lines()
        .find(|l| l.starts_with("mason-world-timeout "))
        .unwrap_or_else(|| panic!("no timeout line in {err}"));
    assert!(
        line.contains(" waiter::test held by: holder::test ("),
        "{line}"
    );
    // The holder is another, running process: nothing leaked.
    assert!(!err.contains("mason-world-leak"), "{err}");
}

#[test]
fn finished_holders_are_named_as_leaks() {
    let dir = tempfile::tempdir().unwrap();
    let err = claimer(dir.path(), true);
    assert!(err.contains("held by: leaker::test ("), "{err}");
    assert!(
        err.lines().any(|l| l == "mason-world-leak leaker::test"),
        "{err}"
    );
}

#[test]
fn holder_lines_round_trip_through_the_lock_file() {
    let dir = tempfile::tempdir().unwrap();
    let h = slots::try_take(dir.path(), 2).unwrap();
    let hs = slots::holders(dir.path(), 2);
    assert_eq!(hs.len(), 1);
    assert_eq!(hs[0].pid, std::process::id());
    let line = slots::timeout_line(7, "t", &hs, hs[0].since_ms + 5000);
    assert!(
        line.contains("held by: ") && line.ends_with("(5 s)"),
        "{line}"
    );
    drop(h);
    assert!(slots::holders(dir.path(), 2).is_empty());
}

/// A waiter outlasts the watchdog: its patience is the longest a holder may hold a world plus
/// its margin, so a hung holder is killed before its waiters give up.
#[test]
fn a_waiters_patience_outlasts_the_hold_limit() {
    use std::time::Duration;
    let margin = support::WORLD_PATIENCE;
    for max in [1, 60, 600, 3600] {
        let max = Duration::from_secs(max);
        assert!(slots::patience(margin, max) >= max + margin);
    }
    assert!(slots::patience(margin, slots::max_hold()) >= slots::max_hold() + margin);
}

#[test]
fn the_hung_line_has_a_stable_format() {
    assert_eq!(
        slots::hung_line(1500, "it::a::b", 1),
        "mason-world-hung 1500 it::a::b killed after 1 s"
    );
}

/// A test that has held its world for long is named with what it waits for, once. The limit
/// is a parameter and the lines are asked for by name, so nothing is printed and no other
/// test's world is marked.
#[test]
fn a_slow_holder_is_named_with_what_it_waits_for_once() {
    use std::time::Duration;
    std::thread::Builder::new()
        .name("slow::holder".into())
        .spawn(|| {
            let dir = tempfile::tempdir().unwrap();
            let _held = slots::try_take(dir.path(), 1).unwrap();
            let lines = |after| slots::slow_lines(after, Some("slow::holder"));
            let mut said = vec![];
            support::wait_for("both to land", 1, || {
                assert!(lines(Duration::from_secs(24 * 3600)).is_empty());
                said = lines(Duration::ZERO);
                true
            });
            assert_eq!(said.len(), 1, "{said:?}");
            assert!(said[0].starts_with("mason-world-slow "), "{said:?}");
            assert!(
                said[0].ends_with(" slow::holder waiting for: both to land"),
                "{said:?}"
            );
            assert!(lines(Duration::ZERO).is_empty(), "said twice");
            drop(_held);
            let _next = slots::try_take(dir.path(), 1).unwrap();
            let said = lines(Duration::ZERO);
            assert!(said[0].ends_with(" slow::holder not in a wait"), "{said:?}");
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A holder that exceeds the hold limit has its recorded child killed; one under it is left
/// alone. The limit is a parameter, so the test needs no real minutes. It kills quietly: a
/// `mason-world-hung` line printed here would read as a hung test of the suite run
/// (`the_hung_line_reaches_the_log` checks the line from a child process instead).
#[test]
fn a_hung_holder_has_its_recorded_child_killed_and_a_young_one_does_not() {
    use std::time::Duration;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("hung::holder".into())
        .spawn(move || {
            let dir = tempfile::tempdir().unwrap();
            let held = slots::try_take(dir.path(), 1).unwrap();
            let mut cmd = Command::new("/bin/sleep");
            cmd.arg("600");
            let mut child = support::GroupChild::spawn(&mut cmd).unwrap();
            slots::note_child(child.id());
            // Under the limit: left alone.
            let young = slots::kill_hung_quietly(Duration::from_secs(24 * 3600)).len();
            let alive = child.try_wait().unwrap().is_none();
            // Past a tiny limit: killed, and only once.
            std::thread::sleep(Duration::from_millis(20));
            let first = slots::kill_hung_quietly(Duration::from_millis(1)).len();
            let status = child.wait().unwrap();
            let second = slots::kill_hung_quietly(Duration::from_millis(1)).len();
            drop(held);
            let _ = tx.send((young, alive, first, !status.success(), second));
        })
        .unwrap()
        .join()
        .unwrap();
    assert_eq!(rx.recv().unwrap(), (0, true, 1, true, 0));
}

/// Run as a child of `the_hung_line_reaches_the_log`.
#[test]
fn hung_child() {
    if std::env::var_os("MASON_HUNG_CHILD").is_none() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let _held = slots::try_take(dir.path(), 1).unwrap();
    let mut cmd = Command::new("/bin/sleep");
    cmd.arg("600");
    let mut child = support::GroupChild::spawn(&mut cmd).unwrap();
    slots::note_child(child.id());
    // A step host of the test's daemon, which was asked to stop and has not.
    let data = tempfile::tempdir().unwrap();
    let host = data.path().join("h").join("t1r2-test");
    std::fs::create_dir_all(&host).unwrap();
    std::fs::write(
        host.join("host.kv"),
        "id=t1r2-test\nhost_pid=999999999\nchild_pid=999999999\nsock=/none\n\
         started_ms=1\nheartbeat_ms=1\n",
    )
    .unwrap();
    mason_step_host::registry::note_stop(&host, "daemon", "sent to the host");
    slots::note_dir(data.path());
    let _waiting = slots::waiting("the host to be stopped");
    std::thread::sleep(std::time::Duration::from_millis(20));
    assert_eq!(slots::kill_hung(std::time::Duration::from_millis(1)), 1);
    let _ = child.wait();
}

#[test]
fn the_hung_line_reaches_the_log() {
    let out = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "hung_child", "--test-threads=1"])
        .env("MASON_HUNG_CHILD", "1")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let err = String::from_utf8_lossy(&out.stderr);
    let line = err
        .lines()
        .find(|l| l.starts_with("mason-world-hung "))
        .unwrap_or_else(|| panic!("no hung line in {err}"));
    let f: Vec<_> = line.split(' ').collect();
    assert_eq!(f.len(), 7, "{line}");
    assert!(f[1].parse::<u64>().is_ok(), "{line}");
    assert_eq!(f[2], "hung_child", "{line}");
    assert_eq!(&f[3..5], ["killed", "after"], "{line}");
    assert!(f[5].parse::<u64>().is_ok() && f[6] == "s", "{line}");
    let details: Vec<&str> = err
        .lines()
        .filter_map(|l| l.strip_prefix("mason-world-hung-detail hung_child "))
        .collect();
    assert_eq!(details.len(), 3, "{err}");
    assert_eq!(details[0], "waiting for: the host to be stopped");
    assert!(
        details[1].starts_with("host t1r2-test (child 999999999): lost")
            && details[1].ends_with("daemon: sent to the host"),
        "{}",
        details[1]
    );
    assert!(details[2].ends_with(": SIGKILL sent"), "{}", details[2]);
}

/// Run as a child of the looker tests, in the directory `MASON_SLOTS_CHILD_DIR` names: when the
/// first line on stdin is `hold`, take one slot first; then wait in
/// `take` for another on a thread of its own. Says `READY` once that wait has looked or sleeps
/// waiting for the looker's role, `GOT` when it gets its slot, and `LOOKS <n>` (its looks since
/// the wait began) for each line on stdin, until stdin closes.
#[test]
fn waiter_child() {
    let Some(dir) = std::env::var_os("MASON_SLOTS_CHILD_DIR") else {
        return;
    };
    let dir = std::path::PathBuf::from(dir);
    let mut s = String::new();
    std::io::stdin().read_line(&mut s).unwrap();
    let _held = (s.trim() == "hold").then(|| slots::try_take(&dir, 2).expect("a slot to hold"));
    let before = slots::looks_in_process();
    let path = dir.clone();
    std::thread::spawn(move || {
        let held = slots::take(&path, 2, LONG);
        if held.is_some() {
            println!("\nGOT");
        }
        // Held until the process ends.
        std::mem::forget(held);
    });
    let end = std::time::Instant::now() + LONG;
    while slots::looks_in_process() == before && !slots::asking(&dir) {
        assert!(std::time::Instant::now() < end, "never waited");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    println!("\nREADY");
    while std::io::stdin().read_line(&mut s).is_ok_and(|n| n > 0) {
        println!("\nLOOKS {}", slots::looks_in_process() - before);
    }
}

/// A `waiter_child` process, killed when dropped.
struct Waiter {
    child: support::GroupChild,
    lines: std::sync::mpsc::Receiver<String>,
}

impl Waiter {
    /// Start one and wait until it is waiting.
    fn start(dir: &std::path::Path, hold: bool) -> Waiter {
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", "waiter_child", "--test-threads=1", "--nocapture"])
            .env("MASON_SLOTS_CHILD_DIR", dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        let mut w = Waiter::of(cmd);
        let role = if hold { "hold" } else { "wait" };
        std::io::Write::write_all(
            w.child.stdin.as_mut().unwrap(),
            format!("{role}\n").as_bytes(),
        )
        .unwrap();
        w.line("READY");
        w
    }

    /// Spawn `cmd`, whose stdin and stdout are piped, and read its lines.
    fn of(mut cmd: Command) -> Waiter {
        let mut child = support::GroupChild::spawn(&mut cmd).unwrap();
        let out = child.stdout.take().unwrap();
        let (tx, lines) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for l in BufReader::new(out).lines().map_while(Result::ok) {
                let _ = tx.send(l);
            }
        });
        Waiter { child, lines }
    }

    /// The next line that starts with `marker`.
    fn line(&self, marker: &str) -> String {
        loop {
            let l = self
                .lines
                .recv_timeout(LONG)
                .unwrap_or_else(|e| panic!("child never printed {marker}: {e}"));
            if l.starts_with(marker) {
                return l;
            }
        }
    }

    fn looks(&mut self) -> u64 {
        use std::io::Write;
        writeln!(self.child.stdin.as_mut().unwrap(), "report").unwrap();
        self.line("LOOKS ")["LOOKS ".len()..].parse().unwrap()
    }
}

#[test]
fn only_one_of_many_waiting_processes_looks_for_a_slot() {
    let dir = tempfile::tempdir().unwrap();
    let _held: Vec<_> = std::iter::from_fn(|| slots::try_take(dir.path(), 2)).collect();
    let mut waiters: Vec<_> = (0..4).map(|_| Waiter::start(dir.path(), false)).collect();
    let looks: Vec<_> = waiters.iter_mut().map(Waiter::looks).collect();
    assert_eq!(looks.iter().filter(|n| **n > 0).count(), 1, "{looks:?}");
}

#[test]
fn a_killed_looker_is_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let mut held: Vec<_> = std::iter::from_fn(|| slots::try_take(dir.path(), 2)).collect();
    let mut looker = Waiter::start(dir.path(), false);
    assert!(looker.looks() > 0);
    let mut next = Waiter::start(dir.path(), false);
    assert_eq!(next.looks(), 0);
    looker.child.kill().unwrap();
    looker.child.wait().unwrap();
    held.pop();
    next.line("GOT");
}

#[test]
fn a_looker_at_its_share_lets_another_process_take_the_free_slot() {
    let dir = tempfile::tempdir().unwrap();
    // This process holds one of the two slots, the first child the other: its share.
    let held = slots::try_take(dir.path(), 2).unwrap();
    let mut at_share = Waiter::start(dir.path(), true);
    assert!(at_share.looks() > 0);
    let other = Waiter::start(dir.path(), false);
    drop(held);
    other.line("GOT");
}

/// Hold slots until the parent releases them or closes the pipe.
#[test]
fn run_child() {
    // The private pool shared by this test’s child processes.
    let Some(dir) = std::env::var_os("MASON_RUN_CHILD_DIR") else {
        return;
    };
    let dir = std::path::PathBuf::from(dir);
    let cap = if std::env::var_os("MASON_TEST_WORLDS").is_some() {
        support::world_limit()
    } else {
        usize::MAX
    };
    slots::identify_from_env(cap);
    // Simulate a fixed machine size independently of the run’s own cap.
    let limit: usize = std::env::var("MASON_RUN_CHILD_LIMIT")
        .unwrap()
        .parse()
        .unwrap();
    let mut held = vec![];
    let mut line = String::new();
    while std::io::stdin().read_line(&mut line).is_ok_and(|n| n > 0) {
        match line.trim() {
            "take" => {
                held.extend(std::iter::from_fn(|| slots::try_take(&dir, limit)));
                println!("\nHOLDS {}", held.len());
            }
            "drop" => {
                held.pop();
                println!("\nHOLDS {}", held.len());
            }
            "one" => {
                held.push(slots::try_take(&dir, limit).unwrap());
                println!("\nHOLDS {}", held.len());
            }
            "wait" => {
                // The parent holds the looker's lock until we report waiting.
                std::thread::scope(|scope| {
                    let next = scope.spawn(|| slots::take(&dir, limit, LONG).unwrap());
                    while !slots::asking(&dir) {
                        std::thread::yield_now();
                    }
                    println!("\nWAITING");
                    held.push(next.join().unwrap());
                });
                println!("\nGOT");
            }
            _ => panic!("unexpected command"),
        }
        line.clear();
    }
}

/// A `run_child` process, killed when dropped.
struct Run(Waiter);

impl Run {
    fn start(dir: &std::path::Path, name: &str, landing: bool, limit: usize) -> Run {
        Self::with_cap(dir, name, landing, limit, None)
    }

    fn with_cap(
        dir: &std::path::Path,
        name: &str,
        landing: bool,
        limit: usize,
        cap: Option<usize>,
    ) -> Run {
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.env_remove("MASON_TEST_WORLDS");
        if let Some(n) = cap {
            cmd.env("MASON_TEST_WORLDS", n.to_string());
        }
        cmd.args(["--exact", "run_child", "--test-threads=1", "--nocapture"])
            .env("MASON_RUN_CHILD_DIR", dir)
            .env(mason_daemon::testrun::RUN_ENV, name)
            .env(
                mason_daemon::testrun::LANDING_ENV,
                if landing { "1" } else { "0" },
            )
            .env("MASON_RUN_CHILD_LIMIT", limit.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        Run(Waiter::of(cmd))
    }

    fn say(&mut self, what: &str) {
        use std::io::Write;
        writeln!(self.0.child.stdin.as_mut().unwrap(), "{what}").unwrap();
    }

    /// Ask for `take` or `drop`; how many slots it then holds.
    fn holds(&mut self, what: &str) -> usize {
        self.say(what);
        self.0.line("HOLDS ")["HOLDS ".len()..].parse().unwrap()
    }

    fn wait(&mut self) {
        self.say("wait");
        self.0.line("WAITING");
    }
}

/// Pause the queue before the landing can take a slot. Nonblocking
/// attempts still see the real queued landing in the presence files.
fn pause_queue(dir: &std::path::Path) -> nix::fcntl::Flock<std::fs::File> {
    let file = std::fs::File::create(dir.join("looker.lock")).unwrap();
    nix::fcntl::Flock::lock(file, nix::fcntl::FlockArg::LockExclusiveNonblock).unwrap()
}

#[test]
fn a_waiting_landing_run_gets_the_next_free_slots_up_to_half() {
    let dir = tempfile::tempdir().unwrap();
    let mut first = Run::start(dir.path(), "check", false, 8);
    let mut second = Run::start(dir.path(), "debt", false, 8);
    assert_eq!(first.holds("one"), 1);
    assert_eq!(second.holds("one"), 1);
    let mut landing = Run::start(dir.path(), "batch", true, 8);
    let pause = pause_queue(dir.path());
    landing.wait();
    // Six slots are free and both are under their share, but the landing is first.
    assert_eq!(first.holds("take"), 1);
    assert_eq!(second.holds("take"), 1);
    drop(pause);
    landing.0.line("GOT");
    assert_eq!(landing.holds("take"), 4);
    // Even with a fifth request queued, priority ends at half.
    let _pause = pause_queue(dir.path());
    landing.wait();
    assert_eq!(first.holds("take"), 3);
    assert_eq!(slots::held_count(dir.path(), 8), 8);
}

#[test]
fn other_runs_keep_at_least_one_slot_beside_a_landing() {
    let dir = tempfile::tempdir().unwrap();
    let mut before = Run::start(dir.path(), "check", false, 4);
    assert_eq!(before.holds("take"), 4);
    assert_eq!(before.holds("drop"), 3);
    assert_eq!(before.holds("drop"), 2);
    let _pause = pause_queue(dir.path());
    let mut landing = Run::start(dir.path(), "batch", true, 4);
    landing.wait();
    // It keeps the two it holds and gets no third.
    assert_eq!(before.holds("take"), 2);
    // A run holding nothing takes one, and no second.
    let mut after = Run::start(dir.path(), "debt", false, 4);
    assert_eq!(after.holds("take"), 1);
    assert_eq!(slots::held_count(dir.path(), 4), 3);
}

#[test]
fn a_run_of_many_processes_has_one_share() {
    let dir = tempfile::tempdir().unwrap();
    let mut alone = Run::start(dir.path(), "task", false, 6);
    let mut many: Vec<_> = (0..3)
        .map(|_| Run::start(dir.path(), "batch", false, 6))
        .collect();
    assert_eq!(alone.holds("one"), 1);
    for p in &mut many {
        assert_eq!(p.holds("one"), 1);
    }
    let held: usize = many.iter_mut().map(|p| p.holds("take")).sum();
    assert_eq!(held, 3, "a run of many processes took more than its share");
    assert_eq!(alone.holds("take"), 3);
    assert_eq!(slots::held_count(dir.path(), 6), 6);
}

#[test]
fn a_higher_limit_of_one_run_does_not_open_more_slots_than_the_machines() {
    let dir = tempfile::tempdir().unwrap();
    let cpus = std::thread::available_parallelism().map_or(4, |n| n.get());
    let machine = mason_daemon::node_run::node_test_worlds(cpus);
    // Offer extra slot files so only the cap can stop this run.
    let mut high = Run::with_cap(dir.path(), "high", false, machine + 4, Some(100000));
    assert_eq!(high.holds("take"), machine);
    assert_eq!(slots::held_count(dir.path(), machine + 4), machine);
    drop(high);

    let mut low = Run::with_cap(dir.path(), "low", false, machine, Some(1));
    assert_eq!(low.holds("take"), 1);
    let mut sibling = Run::with_cap(dir.path(), "low", false, machine, Some(1));
    assert_eq!(sibling.holds("take"), 0);
    let mut other = Run::start(dir.path(), "other", false, machine);
    assert_eq!(other.holds("take"), machine.div_ceil(2));
}
