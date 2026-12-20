// SPDX-License-Identifier: GPL-3.0-or-later

//! Stage 46: the only strict limits are on the machine. The `llm:claude` limit
//! survives a restart, and a compile waits while CPU use is high. The CPU number
//! is injected: nothing here reads the machine's real load.

use mason_daemon::cpu::FakeCpu;
use mason_daemon::policyd::FakePolicy;
use mason_daemon::sched::{Broker, LeaseState, ResourceCfg};
use mason_daemon::stall::FakeStall;
use std::collections::BTreeMap;
use std::path::Path;

fn broker(dir: &Path, cfg: &ResourceCfg, cpu: &std::sync::Arc<FakeCpu>) -> std::sync::Arc<Broker> {
    Broker::new(
        dir.join("locks"),
        dir.join("limits.kv"),
        cfg,
        10,
        cpu.clone(),
        &mason_daemon::providers::default_accounts(),
    )
    .unwrap()
}

fn compile() -> BTreeMap<String, u32> {
    [("compile".to_string(), 1)].into()
}

fn scratch(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("mason-limits-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn the_llm_limit_defaults_to_ten_and_a_set_limit_survives_a_restart() {
    let dir = scratch("llm");
    let cpu = FakeCpu::new(0);
    let b = broker(&dir, &ResourceCfg::default(), &cpu);
    assert_eq!(b.limit("llm:claude"), Some(10));
    b.set_limit("llm:claude", 4).unwrap();
    drop(b);
    // A new Broker on the same limits file, as after a restart.
    let b2 = broker(&dir, &ResourceCfg::default(), &cpu);
    assert_eq!(b2.limit("llm:claude"), Some(4));
}

#[test]
fn a_further_compile_waits_while_cpu_is_high_and_starts_when_it_falls() {
    let dir = scratch("cpu");
    let cpu = FakeCpu::new(71);
    let b = broker(&dir, &ResourceCfg::default(), &cpu);
    b.declare("compile", 4);
    // None of ours running: the load is someone else's, and the first starts.
    let first = b.lease_open("cc", &compile());
    assert!(matches!(b.lease_poll(first), LeaseState::Granted { .. }));
    let id = b.lease_open("cc2", &compile());
    match b.lease_poll(id) {
        LeaseState::Waiting { explain } => {
            assert_eq!(explain, "compile waiting: CPU 71% > 50%")
        }
        other => panic!("should wait: {other:?}"),
    }
    let snap = b.snapshot();
    assert_eq!(snap["cpu"]["busy_pct"], 71);
    assert_eq!(snap["cpu"]["compile_max_pct"], 50);
    let c = b.compilation();
    assert_eq!(
        (c.limit, c.used, c.cpu_busy_pct, c.cpu_max_pct),
        (4, 1, 71, 50)
    );
    assert_eq!(c.running.len(), 1);
    assert!(c.running[0].interactive);
    assert_eq!(c.pending.len(), 1);
    assert_eq!(c.pending[0].cause, "cpu");
    assert_eq!(c.pending[0].position, 1);
    assert!(
        c.pending[0].reason.contains("CPU 71% busy"),
        "{}",
        c.pending[0].reason
    );
    cpu.set(20);
    assert!(matches!(b.lease_poll(id), LeaseState::Granted { .. }));
    // Started: a busy machine does not take it back.
    cpu.set(100);
    assert!(matches!(b.lease_poll(id), LeaseState::Granted { .. }));
    // Another compile waits behind the gate, though a slot is free.
    let id3 = b.lease_open("cc3", &compile());
    assert!(matches!(b.lease_poll(id3), LeaseState::Waiting { .. }));
}

#[test]
fn the_compile_cpu_limit_comes_from_the_config() {
    let dir = scratch("cfg");
    let cpu = FakeCpu::new(60);
    let cfg = mason_daemon::sched::parse_resource_cfg("[cpu]\ncompile_cpu_max = 80\n").unwrap();
    let b = broker(&dir, &cfg, &cpu);
    b.declare("compile", 1);
    let id = b.lease_open("cc", &compile());
    assert!(matches!(b.lease_poll(id), LeaseState::Granted { .. }));
}

#[test]
fn the_owners_compile_count_replaces_compile_jobs_live_and_after_a_restart() {
    let dir = scratch("count");
    let cfg = mason_daemon::sched::parse_resource_cfg("[cpu]\ncompile_settle_s = 0\n").unwrap();
    let cpu = FakeCpu::replacing_compile_count(10);
    let b = broker(&dir, &cfg, &cpu);
    assert_eq!(
        b.limit("compile"),
        Some(3),
        "compile_jobs until the owner says otherwise"
    );
    let ids: Vec<u64> = (0..5)
        .map(|i| b.lease_open(&format!("cc{i}"), &compile()))
        .collect();
    for id in &ids[..3] {
        assert!(matches!(b.lease_poll(*id), LeaseState::Granted { .. }));
    }
    assert!(matches!(b.lease_poll(ids[3]), LeaseState::Waiting { .. }));
    let c = b.compilation();
    assert_eq!(c.pending[0].cause, "full");
    assert_eq!(c.pending[0].reason, "every slot is held (3 of 3)");
    assert_eq!(
        (c.pending[1].cause.as_str(), c.pending[1].position),
        ("full", 2)
    );
    // Raised live: the waiters start at once.
    b.set_limit("compile", 5).unwrap();
    for id in &ids[3..] {
        assert!(matches!(b.lease_poll(*id), LeaseState::Granted { .. }));
    }
    assert!(b
        .set_limit("compile", 0)
        .unwrap_err()
        .contains("at least 1"));
    drop(b);
    let b2 = broker(&dir, &cfg, &cpu);
    assert_eq!(
        b2.limit("compile"),
        Some(5),
        "the saved count survives a restart"
    );
}

#[test]
fn compiles_are_capped_by_default_however_idle_the_cpu_reads() {
    let dir = scratch("cap");
    let cfg = mason_daemon::sched::parse_resource_cfg("[cpu]\ncompile_settle_s = 0\n").unwrap();
    let b = broker(&dir, &cfg, &FakeCpu::replacing_compile_count(0));
    assert_eq!(b.limit("compile"), Some(3));
    let ids: Vec<u64> = (0..4)
        .map(|i| b.lease_open(&format!("cc{i}"), &compile()))
        .collect();
    for id in &ids[..3] {
        assert!(matches!(b.lease_poll(*id), LeaseState::Granted { .. }));
    }
    assert!(matches!(b.lease_poll(ids[3]), LeaseState::Waiting { .. }));
    b.lease_close(ids[0]);
    assert!(matches!(b.lease_poll(ids[3]), LeaseState::Granted { .. }));
}

#[test]
fn the_compile_cap_comes_from_the_config() {
    let dir = scratch("capcfg");
    let cfg = mason_daemon::sched::parse_resource_cfg("[cpu]\ncompile_jobs = 5\n").unwrap();
    let b = broker(&dir, &cfg, &FakeCpu::replacing_compile_count(0));
    assert_eq!(b.limit("compile"), Some(5));
}

#[test]
fn a_stalled_disk_holds_further_compiles_but_never_the_first() {
    let dir = scratch("stall");
    let cfg = mason_daemon::sched::parse_resource_cfg("[cpu]\ncompile_settle_s = 0\n").unwrap();
    let b = broker(&dir, &cfg, &FakeCpu::replacing_compile_count(0));
    let stall = FakeStall::new(21_000);
    b.set_stall(stall.clone(), 2_000);
    let first = b.lease_open("cc1", &compile());
    assert!(
        matches!(b.lease_poll(first), LeaseState::Granted { .. }),
        "with no compile running a stall is not ours to wait out"
    );
    let second = b.lease_open("cc2", &compile());
    match b.lease_poll(second) {
        LeaseState::Waiting { explain } => assert_eq!(
            explain,
            "compile waiting: the build disk took 21.0 s to answer (limit 2.0 s)"
        ),
        other => panic!("should wait: {other:?}"),
    }
    stall.set(5);
    assert!(matches!(b.lease_poll(second), LeaseState::Granted { .. }));
    // Started: a stall does not take it back.
    stall.set(60_000);
    assert!(matches!(b.lease_poll(first), LeaseState::Granted { .. }));
}

#[test]
fn a_busy_syspolicyd_holds_further_compiles_but_never_the_first() {
    let dir = scratch("policyd");
    let cfg = mason_daemon::sched::parse_resource_cfg(
        "[cpu]\ncompile_settle_s = 0\nsyspolicyd_max_pct = 250\n",
    )
    .unwrap();
    assert_eq!(cfg.syspolicyd_max_pct, 250);
    let b = broker(&dir, &cfg, &FakeCpu::replacing_compile_count(0));
    let busy = FakePolicy::new(700);
    b.set_policy(busy.clone(), cfg.syspolicyd_max_pct);
    let first = b.lease_open("cc1", &compile());
    assert!(
        matches!(b.lease_poll(first), LeaseState::Granted { .. }),
        "with no compile running a busy syspolicyd is not ours to wait out"
    );
    let second = b.lease_open("cc2", &compile());
    match b.lease_poll(second) {
        LeaseState::Waiting { explain } => assert_eq!(
            explain,
            "compile waiting: syspolicyd is at 700% CPU checking new programs (limit 250%)"
        ),
        other => panic!("should wait: {other:?}"),
    }
    // The owner can turn it off while masond runs, and back on.
    b.set_gate("syspolicyd_max_pct", Some(0)).unwrap();
    assert!(matches!(b.lease_poll(second), LeaseState::Granted { .. }));
    b.set_gate("syspolicyd_max_pct", Some(250)).unwrap();
    let third = b.lease_open("cc3", &compile());
    assert!(matches!(b.lease_poll(third), LeaseState::Waiting { .. }));
    busy.set(80);
    assert!(matches!(b.lease_poll(third), LeaseState::Granted { .. }));
    assert!(b.set_gate("syspolicyd_max_pct", Some(-1)).is_err());
}

#[test]
fn the_views_carry_the_syspolicyd_reading_and_limit() {
    let dir = scratch("policyd-view");
    let cfg = mason_daemon::sched::parse_resource_cfg(
        "[cpu]\ncompile_settle_s = 0\nsyspolicyd_max_pct = 300\n",
    )
    .unwrap();
    let b = broker(&dir, &cfg, &FakeCpu::replacing_compile_count(0));
    let c = b.compilation();
    assert_eq!(
        (c.syspolicyd_pct, c.syspolicyd_max_pct),
        (-1, 0),
        "no gate yet"
    );
    let busy = FakePolicy::new(640);
    b.set_policy(busy.clone(), cfg.syspolicyd_max_pct);
    let c = b.compilation();
    assert_eq!((c.syspolicyd_pct, c.syspolicyd_max_pct), (640, 300));
    let snap = b.snapshot();
    assert_eq!(snap["cpu"]["syspolicyd_pct"], 640);
    assert_eq!(snap["cpu"]["syspolicyd_max_pct"], 300);
    let (_, _, since) = b.policy_hold().unwrap();
    assert!(since.is_some(), "over the limit starts the hold");
    busy.set(20);
    assert_eq!(b.compilation().syspolicyd_pct, 20);
    let (_, _, since) = b.policy_hold().unwrap();
    assert!(since.is_none(), "under the limit ends it");
}

#[test]
fn compiles_start_one_at_a_time_on_an_idle_machine() {
    let dir = scratch("settle");
    let b = broker(
        &dir,
        &ResourceCfg::default(),
        &FakeCpu::replacing_compile_count(0),
    );
    let first = b.lease_open("cc1", &compile());
    let second = b.lease_open("cc2", &compile());
    assert!(matches!(b.lease_poll(first), LeaseState::Granted { .. }));
    match b.lease_poll(second) {
        LeaseState::Waiting { explain } => assert!(
            explain.starts_with("compile waiting: letting the last compile show in CPU use"),
            "{explain}"
        ),
        other => panic!("should wait: {other:?}"),
    }
}

#[test]
fn the_pause_between_compile_starts_applies_only_while_a_compile_is_running() {
    let dir = scratch("settle-idle");
    let cfg = mason_daemon::sched::parse_resource_cfg("[cpu]\ncompile_settle_s = 600\n").unwrap();
    let b = broker(&dir, &cfg, &FakeCpu::replacing_compile_count(0));
    let first = b.lease_open("cc1", &compile());
    assert!(matches!(b.lease_poll(first), LeaseState::Granted { .. }));
    // It finished at once: nothing compiles, so the next starts without waiting 600 s.
    assert!(b.lease_close(first));
    let second = b.lease_open("cc2", &compile());
    assert!(matches!(b.lease_poll(second), LeaseState::Granted { .. }));
    // With one held, a third waits, and says why.
    let third = b.lease_open("cc3", &compile());
    match b.lease_poll(third) {
        LeaseState::Waiting { explain } => assert!(
            explain.starts_with("compile waiting: letting the last compile show in CPU use"),
            "{explain}"
        ),
        other => panic!("should wait: {other:?}"),
    }
}

#[test]
fn an_owners_compile_count_in_the_config_is_kept_and_not_paced() {
    let dir = scratch("owned");
    let cfg = mason_daemon::sched::parse_resource_cfg("[machine]\ncompile = 3\n").unwrap();
    let b = broker(&dir, &cfg, &FakeCpu::replacing_compile_count(0));
    assert_eq!(b.limit("compile"), Some(3));
    let first = b.lease_open("cc1", &compile());
    let second = b.lease_open("cc2", &compile());
    assert!(matches!(b.lease_poll(first), LeaseState::Granted { .. }));
    assert!(matches!(b.lease_poll(second), LeaseState::Granted { .. }));
    b.set_limit("compile", 2).unwrap();
    assert_eq!(b.limit("compile"), Some(2));
}

#[test]
fn priority_orders_waiters_before_start_and_start_before_progress() {
    use mason_daemon::sched::Standing;
    let dir = scratch("order");
    let cfg =
        mason_daemon::sched::parse_resource_cfg("[cpu]\ncompile_settle_s = 0\ncompile_jobs = 1\n")
            .unwrap();
    let b = broker(&dir, &cfg, &FakeCpu::replacing_compile_count(0));
    let held = b.lease_open("cc", &compile());
    assert!(matches!(b.lease_poll(held), LeaseState::Granted { .. }));
    let as_task = |steps, priority, started_at| {
        Some(Standing {
            steps_remaining: steps,
            priority,
            started_at,
            ..Default::default()
        })
    };
    b.lease_open_as("near, P2, young", &compile(), as_task(2, 2, 20));
    b.lease_open_as("far, P2, old", &compile(), as_task(4, 2, 10));
    b.lease_open_as("far, P0, young", &compile(), as_task(4, 0, 30));
    let c = b.compilation();
    let order: Vec<&str> = c.pending.iter().map(|w| w.label.as_str()).collect();
    assert_eq!(order, ["far, P0, young", "far, P2, old", "near, P2, young"]);
    assert_eq!(c.pending.len(), 3);
    assert!(c.pending.iter().all(|w| !w.landing && !w.interactive));
    assert_eq!(c.pending[0].steps_remaining, 4);
    assert_eq!(c.pending[2].steps_remaining, 2);
    assert!(c.rules.contains("the most urgent task"), "{}", c.rules);
}

#[test]
fn notes_show_newest_first() {
    let dir = scratch("progress");
    let cfg =
        mason_daemon::sched::parse_resource_cfg("[cpu]\ncompile_settle_s = 0\ncompile_jobs = 1\n")
            .unwrap();
    let b = broker(&dir, &cfg, &FakeCpu::replacing_compile_count(0));
    let held = b.lease_open("cc", &compile());
    assert!(matches!(b.lease_poll(held), LeaseState::Granted { .. }));
    let c = b.compilation();
    assert!(c.pending.iter().all(|w| !w.landing));
    let holders = b.compile_holders();
    assert_eq!(holders.len(), 1);
    assert!(holders[0].interactive && holders[0].task.is_none());
    let now = 10 * 60_000;
    for i in 0..7 {
        b.note(now, format!("note {i}"));
    }
    let c = b.compilation();
    assert_eq!(c.notes.len(), 5, "the last five");
    assert!(c.notes[0].ends_with("note 6"), "{}", c.notes[0]);
    assert!(c.rules.contains("is stopped"), "{}", c.rules);
}

#[test]
fn a_compile_gate_set_at_runtime_changes_the_next_pass() {
    let dir = scratch("gate-live");
    let cpu = FakeCpu::new(60);
    let b = broker(&dir, &ResourceCfg::default(), &cpu);
    b.declare("compile", 4);
    // The first always starts; the second waits at 60% with the gate at 50.
    let first = b.lease_open("cc", &compile());
    assert!(matches!(b.lease_poll(first), LeaseState::Granted { .. }));
    let id = b.lease_open("cc2", &compile());
    assert!(matches!(b.lease_poll(id), LeaseState::Waiting { .. }));
    b.set_gate("compile_cpu_max", Some(70)).unwrap();
    assert_eq!(b.snapshot()["cpu"]["compile_max_pct"], 70);
    assert!(matches!(b.lease_poll(id), LeaseState::Granted { .. }));
}

#[test]
fn a_gate_out_of_range_or_unknown_is_refused_and_the_old_value_stays() {
    let dir = scratch("gate-range");
    let cpu = FakeCpu::new(0);
    let b = broker(&dir, &ResourceCfg::default(), &cpu);
    for bad in [0, 101, -1] {
        assert!(b.set_gate("compile_cpu_max", Some(bad)).is_err(), "{bad}");
    }
    assert!(b.set_gate("compile_jobs", Some(-1)).is_err());
    assert!(b.set_gate("no_such_gate", Some(1)).is_err());
    assert!(b.set_gate("no_such_gate", None).is_err());
    assert_eq!(b.snapshot()["cpu"]["compile_max_pct"], 50);
    assert!(!dir.join("gates.kv").exists(), "a refusal writes nothing");
}

#[test]
fn a_runtime_gate_survives_a_restart_wins_over_the_file_and_reset_returns_to_it() {
    let dir = scratch("gate-keep");
    let cpu = FakeCpu::new(0);
    let cfg = mason_daemon::sched::parse_resource_cfg("[cpu]\ncompile_cpu_max = 80\n").unwrap();
    let source = |b: &Broker, name: &str| {
        let g = b.gates().into_iter().find(|g| g["name"] == name).unwrap();
        (
            g["value"].as_i64(),
            g["source"].as_str().unwrap().to_string(),
        )
    };
    let b = broker(&dir, &cfg, &cpu);
    assert_eq!(
        source(&b, "compile_cpu_max"),
        (Some(80), "resources.toml".into())
    );
    assert_eq!(source(&b, "compile_settle_s"), (Some(30), "default".into()));
    b.set_gate("compile_cpu_max", Some(70)).unwrap();
    b.set_gate("compile_settle_s", Some(5)).unwrap();
    assert_eq!(source(&b, "compile_cpu_max"), (Some(70), "runtime".into()));
    drop(b);
    let b2 = broker(&dir, &cfg, &cpu);
    assert_eq!(b2.snapshot()["cpu"]["compile_max_pct"], 70);
    assert_eq!(source(&b2, "compile_cpu_max"), (Some(70), "runtime".into()));
    assert_eq!(source(&b2, "compile_settle_s"), (Some(5), "runtime".into()));
    b2.set_gate("compile_cpu_max", None).unwrap();
    assert_eq!(b2.snapshot()["cpu"]["compile_max_pct"], 80);
    assert_eq!(
        source(&b2, "compile_cpu_max"),
        (Some(80), "resources.toml".into())
    );
    drop(b2);
    let b3 = broker(&dir, &cfg, &cpu);
    assert_eq!(b3.snapshot()["cpu"]["compile_max_pct"], 80);
    assert_eq!(source(&b3, "compile_settle_s"), (Some(5), "runtime".into()));
    b3.set_gate("compile_settle_s", None).unwrap();
    assert!(!dir.join("gates.kv").exists(), "nothing left to keep");
}

#[test]
fn a_hot_die_holds_further_machine_work_but_never_what_runs() {
    let dir = scratch("thermal-die");
    // Five compiles run at once; the default of 3 slots would fill before the power-limit step.
    let cfg =
        mason_daemon::sched::parse_resource_cfg("[cpu]\ncompile_settle_s = 0\ncompile_jobs = 8\n")
            .unwrap();
    assert_eq!(cfg.thermal_max_c, 97, "the default die limit");
    let cpu = FakeCpu::replacing_compile_count(0);
    let b = broker(&dir, &cfg, &cpu);
    // pmset reads 100 throughout: only the SMC readings change.
    let t = mason_daemon::thermal::FakeThermal::new(100);
    t.set_die(70.0);
    b.set_thermal(t.clone(), cfg.thermal_min_pct);
    let first = b.lease_open("cc1", &compile());
    assert!(matches!(b.lease_poll(first), LeaseState::Granted { .. }));
    let second = b.lease_open("cc2", &compile());
    assert!(matches!(b.lease_poll(second), LeaseState::Granted { .. }));
    // 98 °C: the next start waits and says why; the two running are not revoked.
    t.set_die(98.0);
    let third = b.lease_open("cc3", &compile());
    assert!(matches!(b.lease_poll(third), LeaseState::Waiting { .. }));
    assert!(matches!(b.lease_poll(first), LeaseState::Granted { .. }));
    let (die, _, why) = b.thermal_smc();
    assert_eq!(die, Some(98.0));
    assert_eq!(why.as_deref(), Some("die 98 °C"));
    assert_eq!(
        b.compilation().pending[0].reason,
        "thermal: die 98 °C, starts below 97 °C"
    );
    // The waiting line names the same condition, and the speed minimum is the configured one.
    match b.lease_poll(third) {
        LeaseState::Waiting { explain, .. } => assert!(
            explain.starts_with(
                "waiting: the CPU die is at 98 °C, at or over the 97 °C limit \
                 (work starts again below 97 °C)"
            ),
            "{explain}"
        ),
        _ => panic!("it should be waiting"),
    }
    assert_eq!(b.snapshot()["cpu"]["thermal_min_pct"], cfg.thermal_min_pct);
    assert_eq!(b.snapshot()["cpu"]["thermal_die_c"], 98.0);
    // Cooler: it starts.
    t.set_die(80.0);
    assert!(matches!(b.lease_poll(third), LeaseState::Granted { .. }));
    // Power limiting for 30 s holds the same way, with the die cool. The first two leases end
    // so a free compile slot never depends on how many cores the machine has (a small runner
    // allows fewer than four): what the fourth waits for is the power limit alone.
    assert!(b.lease_close(first) && b.lease_close(second));
    // With the CPU quiet a power limit holds nothing: the machine runs fine under it.
    t.set_limited_ms(30_000);
    let quiet = b.lease_open("cc-quiet", &compile());
    assert!(matches!(b.lease_poll(quiet), LeaseState::Granted { .. }));
    assert_eq!(b.thermal_smc().2, None);
    assert!(b.lease_close(quiet));
    // Busy, it holds.
    cpu.set(mason_daemon::thermal::HEAT_BUSY_PCT);
    let fourth = b.lease_open("cc4", &compile());
    assert!(matches!(b.lease_poll(fourth), LeaseState::Waiting { .. }));
    assert_eq!(b.thermal_smc().2.as_deref(), Some("power limited"));
    assert_eq!(
        b.compilation().pending[0].reason,
        "thermal: power limited 30 s, starts when lifted"
    );
    t.set_limited_ms(0);
    assert!(matches!(b.lease_poll(fourth), LeaseState::Granted { .. }));
    // The owner can turn the die check off while masond runs.
    t.set_die(99.0);
    b.set_gate("thermal_max_c", Some(0)).unwrap();
    let fifth = b.lease_open("cc5", &compile());
    assert!(matches!(b.lease_poll(fifth), LeaseState::Granted { .. }));
    assert!(b.set_gate("thermal_max_c", Some(151)).is_err());
}
