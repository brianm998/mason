// SPDX-License-Identifier: GPL-3.0-or-later

//! #4179: `mason task hold <id>` keeps one task from landing, lifted with `--off`. Real git,
//! real suites, the real coordinator; nothing here asserts a duration.

use crate::support;
use mason_core::*;
use mason_daemon::{owner_wait, Daemon};
use mason_landing::git;
use serde_json::{json, Value};
use std::sync::Arc;
use support::lw::*;
use support::*;

const TOML: &str =
    "window = \"20m\"\nmax_size = 2\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";

fn call(d: &Arc<Daemon>, method: &str, who: &str, path: &str, body: Value) -> (u16, Value) {
    crate::newproject::call(d, method, who, path, body)
}

fn hold(d: &Arc<Daemon>, t: TaskId, body: Value) -> String {
    let owner = d.cfg.owner_names[0].clone();
    let (code, v) = call(d, "POST", &owner, &format!("/tasks/{}/hold", t.0), body);
    assert_eq!(code, 200, "{v}");
    v["note"].as_str().unwrap_or_default().to_string()
}

/// Does the task wait in its landing step on the hold?
fn waits_on_hold(d: &Arc<Daemon>, t: TaskId) -> bool {
    let task = task_of(d, t);
    task.state == State::Landing
        && matches!(&task.activity,
            Activity::Waiting(WaitReason::On(s)) if s.starts_with("held from landing by "))
}

/// Lift the hold and close the batch window until the task has landed.
fn release(w: &W, d: &Arc<Daemon>, t: TaskId) {
    hold(d, t, json!({"off": true}));
    let pid = d.project_id_by_name("scratch").unwrap();
    wait_for("the released task to land", 180, || {
        let landed = task_of(d, t).state == State::Landed;
        if !landed {
            let _ = mason_daemon::landing::close_window(d, pid, &w.d.cfg.owner_names[0]);
        }
        landed
    });
}

#[test]
fn a_held_task_waits_in_landing_and_lands_when_released() {
    let dir = tempfile::tempdir().unwrap();
    let go = dir.path().join("go");
    let turn = json!([
        {"sh": format!("while [ ! -f '{}' ]; do sleep 0.1; done", go.display())},
        {"sh": TASK_SCRIPT_COMMIT},
        {"call": {"tool": "submit_change", "args": {"summary": "added", "head": "$HEAD"}}}
    ]);
    let s = Scratch::new(
        "test -f hello.txt",
        json!({"steps": {"explore": [explore_turn()], "develop": [turn]}}),
    );
    let d = s.start_with(|c| c.owner_names = vec!["brian".into()]);
    let file = |title| file_task_as(&d, title, "Please do it.", true, TrustSource::Owner, false);
    let held = file("Held");
    wait_state(&d, held, State::Developing, 120);
    hold(&d, held, json!({"reason": "after the dry run"}));
    let (_, shown) = call(&d, "GET", "brian", &format!("/tasks/{}", held.0), json!({}));
    assert_eq!(
        shown["landing_hold"]["text"], "held from landing by brian: after the dry run",
        "shown before the task reaches landing: {shown}"
    );
    assert_eq!(shown["badge"]["kind"], "held", "{shown}");
    std::fs::write(&go, "").unwrap();
    wait_for("the held task to wait in landing", 180, || {
        waits_on_hold(&d, held)
    });
    let branch = format!("mason/scratch/t{}", held.0);
    let head = git::rev_parse(&s.repo, &branch).unwrap();

    let other = file("Other");
    wait_state(&d, other, State::Landed, 180);
    assert!(waits_on_hold(&d, held));
    assert!(!git::is_ancestor(&s.origin, &head, "main"));

    hold(&d, held, json!({"off": true}));
    wait_state(&d, held, State::Landed, 180);
    assert!(git::is_ancestor(&s.origin, &head, "main"));
    let kinds: Vec<String> = d
        .store
        .interventions(0)
        .unwrap()
        .into_iter()
        .filter(|r| r.task == Some(held.0))
        .map(|r| r.kind)
        .collect();
    assert_eq!(kinds, ["landing_hold", "landing_hold_lifted"]);
}

#[test]
fn a_hold_takes_a_queued_task_out_and_the_rest_land() {
    let w = world(TOML, &[]);
    let pid = w.d.project_id_by_name("scratch").unwrap();
    let one = w.task("one", &[("x/one.txt", "1")]);
    wait_for("it to wait for the window", 180, || {
        w.d.landing().queued(pid).contains(&one)
    });
    hold(&w.d, one, json!({}));
    wait_for("it to wait on the hold", 180, || waits_on_hold(&w.d, one));
    assert!(!w.d.landing().queued(pid).contains(&one));

    // A full batch forms without it.
    let two = w.task("two", &[("x/two.txt", "2")]);
    let three = w.task("three", &[("x/three.txt", "3")]);
    wait_for("the rest to land", 180, || w.landed(two) && w.landed(three));
    assert!(waits_on_hold(&w.d, one));
    assert!(!w.on_main("x/one.txt"));

    release(&w, &w.d, one);
    assert!(w.on_main("x/one.txt"));
}

#[test]
fn a_hold_on_a_member_of_a_running_batch_lands_the_rest_without_it() {
    let gate = tempfile::tempdir().unwrap();
    let g = gate.path().display();
    // The first run holds still (and says so in `first`) until `go` exists.
    let checks = format!(
        "#!/bin/sh\necho 1..1\nif [ ! -f {g}/go ]; then echo x > {g}/first; while [ ! -f {g}/go ] && kill -0 {owner} 2>/dev/null; do sleep 0.1; done; fi\necho \"ok 1 - $1\"\n",
        owner = std::process::id()
    );
    let w = world(TOML, &[("checks.sh", &checks)]);
    let one = w.task("one", &[("x/one.txt", "1")]);
    let two = w.task("two", &[("x/two.txt", "2")]);
    wait_for("the batch's first run to be under way", 180, || {
        gate.path().join("first").exists()
    });
    let note = hold(&w.d, one, json!({"reason": "not yet"}));
    assert!(note.contains("left its batch"), "{note}");
    std::fs::write(gate.path().join("go"), "").unwrap();
    wait_for("the other member to land", 180, || w.landed(two));
    wait_for("the held member to wait", 180, || waits_on_hold(&w.d, one));
    assert!(w.on_main("x/two.txt") && !w.on_main("x/one.txt"));

    release(&w, &w.d, one);
    assert!(w.on_main("x/one.txt"));
}

#[test]
fn a_hold_survives_a_restart_and_refuses_land_now_and_force() {
    let w = world(TOML, &[]);
    let owner = w.d.cfg.owner_names[0].clone();
    let one = w.task_with("one", &[("x/one.txt", "1")], |w, t| {
        hold(&w.d, t, json!({"reason": "dry run"}));
    });
    wait_for("it to wait on the hold", 180, || waits_on_hold(&w.d, one));
    let refused = |d: &Arc<Daemon>| {
        for kind in ["land-now", "force"] {
            let (code, v) = call(
                d,
                "POST",
                &owner,
                &format!("/tasks/{}/{kind}", one.0),
                json!({}),
            );
            assert_eq!(code, 409, "{kind}: {v}");
            assert!(v.to_string().contains("--off"), "{kind}: {v}");
        }
        for body in [json!({"off": true}), json!({"reason": "mine"})] {
            let agent = format!("agent:{}", one.0);
            let path = format!("/tasks/{}/hold", one.0);
            let (code, v) = call(d, "POST", &agent, &path, body);
            assert_eq!(code, 403, "{v}");
        }
    };
    refused(&w.d);

    w.d.shut_down();
    let d2 = w.s.start();
    wait_for("it to wait on the hold again", 180, || {
        waits_on_hold(&d2, one)
    });
    let entered = task_of(&d2, one).state_entered_at.0;
    assert!(owner_wait::requeue_orphans(&d2, entered + 40 * 60_000).is_empty());
    assert!(d2
        .store
        .health_since(&["land_requeue"], 0)
        .unwrap()
        .is_empty());
    refused(&d2);
    assert!(!w.on_main("x/one.txt"));

    release(&w, &d2, one);
    assert!(w.on_main("x/one.txt"));
}
