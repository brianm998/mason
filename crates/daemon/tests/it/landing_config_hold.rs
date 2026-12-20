// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 2852: a landing configuration the running build cannot read holds MASON's own queue
//! and never fails its tasks; another project's refused file holds them too (decision 3127), naming
//! the file and key. Tasks an earlier build failed that way go back to landing. State is polled, never
//! timed.

use crate::support;
use mason_core::*;
use mason_daemon::update_plan::{
    config_reason, decide, urgent_reason, AutoCfg, Cost, DecideInput, Priority, Urgency, Verdict,
};
use support::lw::*;
use support::*;

const BAD: &str = "mode = \"direct\"\nwindow = \"0s\"\n[on_red]\nladder = [\"pray\"]\n";
const GOOD: &str = "mode = \"direct\"\nwindow = \"0s\"\n";

fn own_world(landing: &str) -> W {
    world_with(
        landing,
        &|_| "[self]\nholds = \"review\"\n".to_string(),
        &[],
    )
}

fn held(w: &W) -> Option<String> {
    w.d.landing()
        .attention()
        .into_iter()
        .find(|(k, _, _)| k.ends_with(":config-refused"))
        .map(|(_, _, text)| text)
}

#[test]
fn a_refused_file_holds_the_self_queue_before_the_update_check_sees_a_newer_build() {
    let w = own_world(BAD);
    let t = w.task("add a file", &[("a.txt", "a\n")]);
    wait_for("the hold", 60, || held(&w).is_some());
    let text = held(&w).unwrap();
    assert!(
        text.contains("landing is held until a build that reads it is running"),
        "{text}"
    );
    assert!(
        text.contains("unknown rung"),
        "the alert names the key: {text}"
    );
    assert_ne!(state_of(&w.d, t), State::Failed);
    assert!(!w.landed(t));
}

#[test]
fn an_urgent_update_for_a_refused_file_skips_the_gap() {
    let reason = config_reason("on_red.ladder: unknown rung");
    let u = Urgency {
        config_refused: Some("on_red.ladder: unknown rung".into()),
        ..Default::default()
    };
    assert_eq!(urgent_reason(&u).as_deref(), Some(reason.as_str()));
    let cfg = AutoCfg {
        urgent_min_gap_s: Some(7200),
        ..AutoCfg::default()
    };
    let input = |config_refused: bool| DecideInput {
        priority: Priority::Urgent,
        now_ms: 100_000_000,
        since_ms: 100_000_000,
        cost: Cost {
            test_steps: 1,
            ..Default::default()
        },
        minute: 12 * 60,
        quiet: false,
        last_takeover_ms: Some(100_000_000 - 30 * 60_000),
        min_gap_s: 7200,
        config_refused,
        express: false,
        held_by_express: false,
        blocks_landing: false,
    };
    assert!(matches!(decide(&cfg, &input(false)), Verdict::Wait { .. }));
    assert_eq!(decide(&cfg, &input(true)), Verdict::Go("urgent".into()));
}

#[test]
fn tasks_failed_for_a_refused_file_go_back_to_landing_once_it_reads() {
    let w = own_world(GOOD);
    // A task an older build failed for the file it could not read, before landing's first pass.
    let b = file_task_as(&w.d, "failed two", "x", true, TrustSource::Owner, false);
    w.d.emit(EventKind::Admitted {
        task: b,
        entry: None,
    })
    .unwrap();
    w.d.emit(EventKind::StepFailed {
        task: b,
        reason: "landing failed: landing is not configured: mason (.mason/landing.toml): on_red.ladder: unknown rung \"fix\"".into(),
        class: None,
        cause: Some(FailCause::CodeOther),
    })
    .unwrap();
    // Landing passes run while another task lands.
    let c = w.task("trigger", &[("c.txt", "c\n")]);
    wait_state(&w.d, c, State::Landed, 60);
    wait_for("the failed task to be retried from landing", 60, || {
        w.d.store
            .read_since(0, 100_000)
            .unwrap()
            .iter()
            .any(|e| matches!(&e.event.kind, EventKind::Retried { task, .. } if *task == b))
    });
}

#[test]
fn another_projects_refused_file_holds_its_tasks_and_names_the_key() {
    // Decision 3127: a refused file fails nobody; the tasks wait, and the alert names the file
    // and key (`landing_holds_not_fails` covers the last-accepted-file and the recovery).
    let w = world_with(BAD, &|_| String::new(), &[]);
    let t = w.task("add a file", &[("a.txt", "a\n")]);
    wait_for("the hold", 60, || held(&w).is_some());
    let text = held(&w).unwrap();
    assert!(
        text.contains(".mason/landing.toml") && text.contains("on_red.ladder"),
        "{text}"
    );
    assert!(text.contains("pray"), "{text}");
    assert_ne!(state_of(&w.d, t), State::Failed);
    assert!(w.d.world().unwrap().tasks[&t].failure.is_none());
}
