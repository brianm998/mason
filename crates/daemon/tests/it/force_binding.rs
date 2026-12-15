// SPDX-License-Identifier: GPL-3.0-or-later

//! #2391: Force is bound to the head the owner saw and ends at a time, and it does not spread to
//! the other members of a batch. Real git, real suites, the real coordinator; a suite that blocks
//! (`hang.alpha`) writes its pid to the path the file holds, which is what the tests wait on.
//! Nothing here sleeps for a duration: expiry is a mark whose `expires_at` is already past.

use crate::support;
use mason_core::*;
use support::lw::*;
use support::*;

const BATCH_TIER: &str =
    "window = \"4s\"\nmax_size = 5\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n";

fn pid_of(m: &std::path::Path) -> Option<String> {
    let t = std::fs::read_to_string(m).ok()?;
    let t = t.trim();
    (!t.is_empty()).then(|| t.to_string())
}

fn alive(pid: &str) -> bool {
    std::process::Command::new("kill")
        .args(["-0", pid])
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn head_of(w: &W, t: TaskId) -> String {
    mason_landing::git::rev_parse(&w.s.repo, &format!("mason/scratch/t{}", t.0)).unwrap()
}

fn landing_force_debts(w: &W, t: TaskId) -> usize {
    w.d.store
        .debts(Some(t.0), true)
        .unwrap()
        .into_iter()
        .filter(|x| x.scope == "landing:force")
        .count()
}

#[test]
fn a_forced_member_lands_alone_and_its_batch_mate_still_needs_its_suites() {
    let w = world_built(BATCH_TIER, &[]);
    let m = w.s.root.path().join("alpha.pid");
    let blocked = w.task("blocks", &[("a/hang.alpha", &m.to_string_lossy())]);
    let bystander = w.task("forced", &[("b/ok.txt", "1")]);
    wait_for("the batch's suite to start", 120, || pid_of(&m).is_some());
    let first = pid_of(&m).unwrap();
    let now = mason_daemon::daemon::now_ms();
    w.d.store
        .set_force_flag(
            bystander.0,
            "owner",
            &head_of(&w, bystander),
            now,
            now + 3_600_000,
        )
        .unwrap();
    w.d.landing().wake();
    wait_for("the forced task to land", 120, || w.landed(bystander));
    assert!(w.on_main("b/ok.txt"));
    // The other member is verified again in a new batch: its suite starts anew and it has not
    // landed, though the batch it began in was forced.
    wait_for("its suite to run again", 120, || {
        pid_of(&m).is_some_and(|p| p != first && alive(&p))
    });
    assert!(!w.landed(blocked), "it still has to pass its suite");
    assert!(!w.on_main("a/hang.alpha"));
    assert_eq!(landing_force_debts(&w, blocked), 0);
    if let Some(p) = pid_of(&m) {
        let _ = std::process::Command::new("kill").arg(&p).status();
    }
}

#[test]
fn a_mark_bound_to_another_head_is_dropped_and_does_not_force() {
    let w = world_built("window = \"600s\"\n", &[]);
    let t = w.task("resubmitted", &[("x/one.txt", "1")]);
    let now = mason_daemon::daemon::now_ms();
    // What an earlier submission of the task was forced at.
    w.d.store
        .set_force_flag(
            t.0,
            "owner",
            "0000000000000000000000000000000000000000",
            now,
            now + 3_600_000,
        )
        .unwrap();
    w.d.landing().wake();
    wait_for("the stale mark to be dropped", 60, || {
        w.d.store.force_mark(t.0).unwrap().is_none()
    });
    assert!(!w.landed(t), "the window is ten minutes: nothing forced it");
}

#[test]
fn an_expired_mark_is_ignored() {
    let w = world_built("window = \"600s\"\n", &[]);
    let t = w.task("late", &[("x/two.txt", "1")]);
    let head = head_of(&w, t);
    // Written directly: bound to the right head, and already over.
    w.d.store.set_force_flag(t.0, "owner", &head, 1, 2).unwrap();
    assert!(!w
        .d
        .store
        .force_for(t.0, &head, mason_daemon::daemon::now_ms())
        .unwrap());
    w.d.landing().wake();
    wait_for("the expired mark to be dropped", 60, || {
        w.d.store.force_mark(t.0).unwrap().is_none()
    });
    assert!(!w.landed(t));
}
