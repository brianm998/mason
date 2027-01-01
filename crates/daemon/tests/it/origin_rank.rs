// SPDX-License-Identifier: GPL-3.0-or-later

//! s552: who is really waiting. A `mason run` with no terminal, from an agent, a hook or a
//! task's environment, is pipeline work and does not take the whole machine unless the owner
//! allows its origin; a person at a terminal keeps the top rank and the machine. Nothing
//! here asserts on timing.

use mason_core::TaskId;
use mason_daemon::cpu::FakeCpu;
use mason_daemon::sched::{parse_resource_cfg, Broker, Lease, LeaseState, ResourceCfg};
use mason_scheduler::{Needs, Rank};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

fn broker(dir: &Path, cfg: &ResourceCfg) -> Arc<Broker> {
    Broker::new(
        dir.join("locks"),
        dir.join("limits.kv"),
        cfg,
        10,
        FakeCpu::new(0),
        &mason_daemon::providers::default_accounts(),
    )
    .unwrap()
}

fn scratch(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("mason-origin-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn uses(items: &[(&str, u32)]) -> BTreeMap<String, u32> {
    items.iter().map(|(k, n)| (k.to_string(), *n)).collect()
}

/// A landing's build asking for one `compile` unit: its lease if it is granted at once.
fn landing_build(b: &Arc<Broker>) -> Option<Lease> {
    let rank = Rank::new(false, 0, 2, mason_daemon::daemon::now_ms(), 0, false).landing();
    let needs = Needs::of(&[("compile", 1)]);
    b.try_acquire_expecting(TaskId(0), "landing build", rank, needs, None)
        .ok()
}

fn granted_compile(b: &Broker, id: u64) -> u32 {
    match b.lease_poll(id) {
        LeaseState::Granted { classes, .. } => classes["compile"],
        other => panic!("not granted: {other:?}"),
    }
}

#[test]
fn an_agents_exclusive_leaves_one_compile_unit() {
    for (capacity, units) in [(8, 7), (1, 1)] {
        let b = broker(
            &scratch(&format!("leaves-{capacity}")),
            &ResourceCfg::default(),
        );
        b.declare("compile", capacity);
        let o = b.lease_open_from(
            "measure",
            &uses(&[("exclusive", 1)]),
            None,
            None,
            Some("agent"),
        );
        assert_eq!(granted_compile(&b, o.id), units, "{capacity} units");
        assert_eq!(
            landing_build(&b).is_some(),
            capacity > units,
            "{capacity} units"
        );
        assert!(b.lease_close(o.id));
    }
}

#[test]
fn a_landing_takes_the_kept_unit_while_a_converted_request_waits() {
    // No pacing: the request is granted in the pass that frees its units.
    let cfg = ResourceCfg {
        compile_settle_s: 0,
        ..Default::default()
    };
    let b = broker(&scratch("kept"), &cfg);
    b.declare("compile", 8);
    let held = b.lease_open("holder", &uses(&[("compile", 2)]));
    assert_eq!(granted_compile(&b, held), 2);
    let agent = |label: &str, uses: &BTreeMap<String, u32>| {
        b.lease_open_from(label, uses, None, None, Some("agent")).id
    };
    let measure = agent("measure", &uses(&[("exclusive", 1)]));
    let build = agent("agent build", &uses(&[("compile", 1)]));
    assert!(matches!(b.lease_poll(measure), LeaseState::Waiting { .. }));
    // `compile` is draining for the request: other work waits, a landing does not.
    assert!(matches!(b.lease_poll(build), LeaseState::Waiting { .. }));
    let landing = landing_build(&b).expect("the landing takes a unit");
    assert!(b.lease_close(held));
    // It starts beside the landing's build: the unit it leaves is the one the landing holds.
    assert_eq!(granted_compile(&b, measure), 7);
    drop(landing);
}

#[test]
fn a_non_person_exclusive_request_becomes_all_compile_units_but_one() {
    let b = broker(&scratch("convert"), &ResourceCfg::default());
    b.declare("compile", 3);
    for origin in ["agent", "hook", "no-terminal"] {
        let o = b.lease_open_from(
            "xcodebuild",
            &uses(&[("exclusive", 1)]),
            None,
            None,
            Some(origin),
        );
        assert_eq!(o.rank, "pipeline", "{origin}");
        let c = o.converted.clone().expect("converted");
        assert!(c.contains("all but one of the 3 compile units"), "{c}");
        assert!(b.lease_close(o.id));
    }
}

#[test]
fn a_person_keeps_the_whole_machine_and_the_top_rank() {
    let b = broker(&scratch("person"), &ResourceCfg::default());
    b.declare("compile", 1);
    for origin in [None, Some("person")] {
        let o = b.lease_open_from("archive", &uses(&[("exclusive", 1)]), None, None, origin);
        assert_eq!(o.rank, "person");
        assert_eq!(o.converted, None);
        assert!(matches!(
            b.lease_poll(o.id),
            LeaseState::Granted {
                exclusive: true,
                ..
            }
        ));
        assert!(b.lease_close(o.id));
    }
}

#[test]
fn the_owner_can_allow_exclusive_for_an_origin() {
    let cfg = parse_resource_cfg("[order]\nexclusive_origins = [\"agent\"]\n").unwrap();
    assert_eq!(cfg.exclusive_origins, vec!["agent".to_string()]);
    let b = broker(&scratch("allow"), &cfg);
    b.declare("compile", 3);
    let o = b.lease_open_from("x", &uses(&[("exclusive", 1)]), None, None, Some("agent"));
    assert_eq!(o.converted, None);
    assert_eq!(o.rank, "pipeline");
    assert!(matches!(
        b.lease_poll(o.id),
        LeaseState::Granted {
            exclusive: true,
            ..
        }
    ));
}

#[test]
fn a_person_goes_ahead_of_an_agent_that_asked_first() {
    let b = broker(&scratch("order"), &ResourceCfg::default());
    b.declare("compile", 1);
    let held = b.lease_open("holder", &uses(&[("compile", 1)]));
    assert!(matches!(b.lease_poll(held), LeaseState::Granted { .. }));
    let agent = b.lease_open_from(
        "agent build",
        &uses(&[("compile", 1)]),
        None,
        None,
        Some("agent"),
    );
    let person = b.lease_open_from("my build", &uses(&[("compile", 1)]), None, None, None);
    assert!(b.lease_close(held));
    assert!(matches!(
        b.lease_poll(person.id),
        LeaseState::Granted { .. }
    ));
    assert!(matches!(b.lease_poll(agent.id), LeaseState::Waiting { .. }));
}

#[test]
fn exclusive_settings_parse() {
    let c = parse_resource_cfg("[order]\nexclusive_max_wait_s = 120\n").unwrap();
    assert_eq!(c.exclusive_max_wait_s, 120);
    assert_eq!(ResourceCfg::default().exclusive_max_wait_s, 600);
    assert!(parse_resource_cfg("[order]\nexclusive_origins = 3\n").is_err());
}

#[test]
fn a_task_s_exclusive_is_dropped_and_keeps_what_it_asked_for() {
    let b = broker(&scratch("task-excl"), &ResourceCfg::default());
    b.declare("compile", 3);
    // Only `--exclusive`: one compile unit.
    let o = b.lease_open_from("x", &uses(&[("exclusive", 1)]), None, None, Some("task"));
    let c = o.converted.clone().expect("converted");
    assert_eq!(
        c,
        "exclusive is not available to a task's step; running with compile=1"
    );
    assert!(matches!(
        b.lease_poll(o.id),
        LeaseState::Granted {
            exclusive: false,
            ..
        }
    ));
    assert!(b.lease_close(o.id));
    // `--needs compile=2 --exclusive`: the amount it gave, not all of them.
    let (u, c) = b.bound_exclusive(&uses(&[("compile", 2), ("exclusive", 1)]), "task");
    assert_eq!(u, uses(&[("compile", 2)]));
    assert!(c.unwrap().ends_with("compile=2"));
    // No exclusive in the request: nothing to say.
    let (u, c) = b.bound_exclusive(&uses(&[("compile", 1)]), "task");
    assert_eq!((u, c), (uses(&[("compile", 1)]), None));
}

#[test]
fn an_origin_the_owner_allows_keeps_exclusive_even_for_task() {
    let cfg = parse_resource_cfg("[order]\nexclusive_origins = [\"task\"]\n").unwrap();
    let b = broker(&scratch("task-allowed"), &cfg);
    b.declare("compile", 3);
    let (u, c) = b.bound_exclusive(&uses(&[("exclusive", 1)]), "task");
    assert_eq!((u, c), (uses(&[("exclusive", 1)]), None));
}

#[test]
fn a_task_run_past_the_limit_with_a_waiting_test_is_selected_for_stopping() {
    use mason_daemon::sched::{overlong_runs, RunView, WaiterView};
    let min = 60_000u64;
    let run = |id, since, units: &[&str]| RunView {
        id,
        label: format!("run {id}"),
        since,
        units: units.iter().map(|s| s.to_string()).collect(),
    };
    let waiter = |since, res: &[&str]| WaiterView {
        label: "#1765".into(),
        since,
        resources: res.iter().map(|s| s.to_string()).collect(),
    };
    let now = 100 * min;
    let runs = [run(1, 0, &["compile"])];
    let max = 30 * min;
    let five = 5 * min;
    // A test waiting on compile for 10 minutes: stopped.
    let got = overlong_runs(&runs, &[waiter(90 * min, &["compile"])], now, max, five);
    assert_eq!(got, vec![(1, vec!["#1765".to_string()])]);
    // Nobody waiting.
    assert!(overlong_runs(&runs, &[], now, max, five).is_empty());
    // A waiter for another resource.
    assert!(overlong_runs(&runs, &[waiter(90 * min, &["gha"])], now, max, five).is_empty());
    // A waiter that has waited under 5 minutes.
    assert!(overlong_runs(&runs, &[waiter(97 * min, &["compile"])], now, max, five).is_empty());
    // Not held long enough.
    let young = [run(2, 80 * min, &["compile"])];
    assert!(overlong_runs(&young, &[waiter(90 * min, &["compile"])], now, max, five).is_empty());
    // Limit 0 turns it off.
    assert!(overlong_runs(&runs, &[waiter(90 * min, &["compile"])], now, 0, five).is_empty());
}

#[test]
fn an_update_lease_and_a_person_s_run_are_never_selected() {
    let b = broker(&scratch("update"), &ResourceCfg::default());
    b.declare("compile", 1);
    let upd = b.lease_open_update("self-update build", true);
    assert!(matches!(b.lease_poll(upd), LeaseState::Granted { .. }));
    let person = b.lease_open("interactive `make`", &uses(&[("compile", 1)]));
    let o = mason_daemon::outside::Outside {
        pipeline: "star".into(),
        steps: 1,
        priority: 1,
    };
    let _waiter = b.lease_open_outside("tests", &uses(&[("compile", 1)]), &o);
    let far = mason_daemon::daemon::now_ms() + 10 * 60 * 60 * 1000;
    assert!(b.overlong_task_runs(far).is_empty());
    b.lease_close(upd);
    b.lease_close(person);
}

#[test]
fn a_develop_step_run_ranks_after_a_test_step_for_the_same_unit() {
    use mason_daemon::sched::Standing;
    let b = broker(&scratch("rank"), &ResourceCfg::default());
    b.declare("compile", 1);
    let held = b.lease_open("holder", &uses(&[("compile", 1)]));
    assert!(matches!(b.lease_poll(held), LeaseState::Granted { .. }));
    // The run's task is older (started_at 1) than the test step's pipeline request.
    let run = b.lease_open_from(
        "task 1 `sleep`",
        &uses(&[("compile", 1)]),
        Some(Standing {
            steps_remaining: 1,
            priority: 1,
            started_at: 1,
            ..Default::default()
        }),
        None,
        Some("task"),
    );
    let o = mason_daemon::outside::Outside {
        pipeline: "star".into(),
        steps: 5,
        priority: 3,
    };
    let test = b.lease_open_outside("test step", &uses(&[("compile", 1)]), &o);
    assert!(b.lease_close(held));
    assert!(matches!(b.lease_poll(test), LeaseState::Granted { .. }));
    assert!(matches!(b.lease_poll(run.id), LeaseState::Waiting { .. }));
}

#[test]
fn the_hold_limit_setting_parses() {
    let c = parse_resource_cfg("[order]\ntask_run_hold_max_s = 60\n").unwrap();
    assert_eq!(c.task_run_hold_max_s, 60);
    assert_eq!(ResourceCfg::default().task_run_hold_max_s, 1800);
    assert!(parse_resource_cfg("[order]\ntask_run_hold_max_s = \"x\"\n").is_err());
}
