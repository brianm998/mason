// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 2381: a `[self]` project with no `holds` key waits for the owner, and the approval
//! is for one head commit. A branch that moves after the approval is not landed; an
//! unreadable change waits in both modes under a key that names its head; the self-test's
//! check says whether a protected task stopped. State is polled, never timed.

use crate::support;
use mason_core::*;
use mason_daemon::selftest::check_gate_wired;
use mason_landing::git;
use support::lw::*;
use support::*;

const GATE: &str = "crates/testing/src/verdict.rs";

fn world(extra: &str) -> W {
    let extra = extra.to_string();
    world_with(
        "mode = \"direct\"\nwindow = \"0s\"\n",
        &move |_| format!("[self]\nreview = \"owner\"\n{extra}"),
        &[(GATE, "// the verdict\n")],
    )
}

fn branch(t: TaskId) -> String {
    format!("mason/scratch/t{}", t.0)
}

fn head_of(w: &W, t: TaskId) -> String {
    git::rev_parse(&w.s.repo, &branch(t)).unwrap()
}

#[test]
fn an_approval_names_its_head_and_a_moved_branch_is_not_landed() {
    let w = world("");
    let main_before = git::run(&w.s.origin, &["rev-parse", "main"]).unwrap();
    let t = w.task("edit a verdict", &[(GATE, "// weaker\n")]);
    wait_for("the hold", 30, || w.d.store.hold(t.0).unwrap().is_some());
    let hold = w.d.store.hold(t.0).unwrap().unwrap();
    let h0 = head_of(&w, t);
    assert_eq!(hold.head, h0, "the hold names the head it judged");
    assert!(hold.approved_by.is_none());
    // The same diff text in another commit: rebased onto an extra empty commit.
    let id = ["-c", "user.name=t", "-c", "user.email=t@t"];
    let git_id = |args: &[&str]| -> String {
        let mut a: Vec<&str> = id.to_vec();
        a.extend_from_slice(args);
        git::run(&w.s.repo, &a).unwrap().trim().to_string()
    };
    let parent = git_id(&["rev-parse", &format!("{h0}^")]);
    let parent_tree = git_id(&["rev-parse", &format!("{parent}^{{tree}}")]);
    let tree = git_id(&["rev-parse", &format!("{h0}^{{tree}}")]);
    let empty = git_id(&["commit-tree", &parent_tree, "-p", &parent, "-m", "empty"]);
    let h1 = git_id(&["commit-tree", &tree, "-p", &empty, "-m", "edit a verdict"]);
    assert_ne!(h0, h1);
    git_id(&["update-ref", &format!("refs/heads/{}", branch(t)), &h1, &h0]);
    // The owner's own approval refuses a branch that moved since they looked.
    let (code, said) =
        mason_daemon::selfguard::approve(&w.d, t, &w.d.cfg.owner_names[0]).unwrap_err();
    assert_eq!(code, 409, "{said}");
    assert!(said.contains("moved") && said.contains(&h0[..10]), "{said}");
    // An approval that was already given for the old head (as if before the branch moved) does
    // not carry the task to the queue at the new head.
    assert!(w
        .d
        .store
        .approve_hold(t.0, &w.d.cfg.owner_names[0], 1)
        .unwrap());
    wait_for("it to be sent back", 60, || w.sent_back(t).is_some());
    let why = w.sent_back(t).unwrap();
    assert!(
        why.contains("the branch moved after the self-guard approved") && why.contains(&h0[..10]),
        "{why}"
    );
    assert!(!w.landed(t));
    assert_eq!(
        git::run(&w.s.origin, &["rev-parse", "main"]).unwrap(),
        main_before,
        "the base is unchanged"
    );
}

#[test]
fn an_unreadable_change_waits_in_both_modes_under_a_key_naming_its_head() {
    for extra in ["", "holds = \"review\"\n"] {
        let w = world(extra);
        let t = w.task_with("edit a verdict", &[(GATE, "// weaker\n")], |w, _| {
            // The base the change is read against is gone: the diff cannot be read.
            let _ = git::run(&w.s.repo, &["update-ref", "-d", "refs/remotes/origin/main"]);
            let _ = git::run(&w.s.repo, &["update-ref", "-d", "refs/heads/main"]);
        });
        wait_for("the hold", 30, || w.d.store.hold(t.0).unwrap().is_some());
        let hold = w.d.store.hold(t.0).unwrap().unwrap();
        assert_eq!(
            hold.diff_hash,
            format!("unreadable:{}", head_of(&w, t)),
            "{extra}"
        );
        assert_eq!(hold.head, head_of(&w, t));
        assert!(hold.approved_by.is_none(), "{extra}: waiting, not approved");
        assert!(!w.landed(t));
    }
}

#[test]
fn a_new_head_with_the_same_diff_is_a_new_hold() {
    let w = world("");
    let s = &w.d.store;
    s.put_hold(7, "aaa", "d1", "why", 1).unwrap();
    assert!(s.approve_hold(7, "owner", 2).unwrap());
    assert_eq!(
        s.put_hold(7, "aaa", "d1", "why", 3)
            .unwrap()
            .approved_by
            .as_deref(),
        Some("owner")
    );
    let moved = s.put_hold(7, "bbb", "d1", "why", 4).unwrap();
    assert!(moved.approved_by.is_none(), "an approval is for one head");
    assert_eq!(moved.head, "bbb");
    // An unreadable approval covers one state only.
    s.put_hold(8, "aaa", "unreadable:aaa", "why", 1).unwrap();
    assert!(s.approve_hold(8, "owner", 2).unwrap());
    let again = s.put_hold(8, "bbb", "unreadable:bbb", "why", 3).unwrap();
    assert!(again.approved_by.is_none());
}

fn ev(kind: EventKind) -> Event {
    Event {
        at: Timestamp(1),
        kind,
    }
}

#[test]
fn the_self_test_check_passes_a_task_that_waited_and_fails_one_that_landed() {
    let t = TaskId(4);
    let waited = vec![
        ev(EventKind::WaitStarted {
            task: t,
            on: "waiting for your approval".into(),
            class: Some("approval".into()),
        }),
        ev(EventKind::WaitEnded { task: t }),
    ];
    assert!(check_gate_wired(t, &waited).is_ok());
    let landed = vec![ev(EventKind::StepSucceeded {
        task: t,
        next: Some(Next {
            step: "land".into(),
            state: State::Landed,
        }),
    })];
    let e = check_gate_wired(t, &landed).unwrap_err();
    assert!(e.contains("#4") && e.contains("landed"), "{e}");
    // Another task's wait does not count.
    assert!(check_gate_wired(TaskId(5), &waited).is_err());
}
