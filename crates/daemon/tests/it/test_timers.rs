// SPDX-License-Identifier: GPL-3.0-or-later

//! #2890: no production timer reaches a test world without a stated reason.
//!
//! The waits cut in #2887-#2889 came from production values leaking into test worlds (a 30 s
//! landing window, a 60 s agent sleep). Three checks keep the next one out, none of which starts
//! a daemon: every timer field of `DaemonConfig` is classified in `TIMERS`, a world made by
//! `Scratch::config` keeps no timer of 5 s or more at its production value unless the field is
//! listed with a reason, and a landing window over 5 s in a test file is listed with a reason.
//! The first and the third only read text, so they are the `daemon-timers` and `long-windows`
//! checks of scripts/check-repo-scan.py (#4317); the lists are here and in ../long-windows.tsv.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::Duration;

use crate::support::Scratch;
use mason_daemon::config::DaemonConfig;

/// Every `Duration` and `Vec<Duration>` field of `DaemonConfig`.
type Timer = (&'static str, fn(&DaemonConfig) -> Vec<Duration>);
const TIMERS: &[Timer] = &[
    ("sweep_interval", |c| vec![c.sweep_interval]),
    ("debt_interval", |c| vec![c.debt_interval]),
    ("debt_red_backoff", |c| vec![c.debt_red_backoff]),
    ("repay_after", |c| vec![c.repay_after]),
    ("force_ttl", |c| vec![c.force_ttl]),
    ("host_grace", |c| vec![c.host_grace]),
    ("launch_frozen", |c| vec![c.launch_frozen]),
    ("disk_every", |c| vec![c.disk_every]),
    ("heartbeat", |c| vec![c.heartbeat]),
    ("watch_tick", |c| vec![c.watch_tick]),
    ("stall_threshold", |c| vec![c.stall_threshold]),
    ("hold_retry", |c| vec![c.hold_retry]),
    ("reload_interval", |c| vec![c.reload_interval]),
    ("fetch_interval", |c| vec![c.fetch_interval]),
    ("stuck_after", |c| vec![c.stuck_after]),
    ("fetch_alert_after", |c| vec![c.fetch_alert_after]),
    ("agent_run_park_after", |c| vec![c.agent_run_park_after]),
    ("speech_timeout", |c| vec![c.speech_timeout]),
    ("attention_interval", |c| vec![c.attention_interval]),
    ("env_retry", |c| vec![c.env_retry]),
    ("env_wait", |c| vec![c.env_wait]),
    ("network_rerun", |c| vec![c.network_rerun]),
    ("network_probe", |c| vec![c.network_probe]),
    ("outage_step", |c| vec![c.outage_step]),
    ("network_suite_hold", |c| vec![c.network_suite_hold]),
    ("network_agent_hold", |c| vec![c.network_agent_hold]),
    ("base_red_poll", |c| vec![c.base_red_poll]),
    ("red_alone_wait", |c| vec![c.red_alone_wait]),
    ("red_alone_limit", |c| vec![c.red_alone_limit]),
    ("auto_retry_window", |c| vec![c.auto_retry_window]),
    ("auto_retry_tick", |c| vec![c.auto_retry_tick]),
    ("close_window_owner", |c| vec![c.close_window_owner]),
    ("close_window_agent", |c| vec![c.close_window_agent]),
    ("close_tick", |c| vec![c.close_tick]),
    ("burst_window", |c| vec![c.burst_window]),
    ("healthy_after", |c| vec![c.healthy_after]),
    ("introspect_interval", |c| vec![c.introspect_interval]),
    ("schedule_tick", |c| vec![c.schedule_tick]),
    ("network_backoff", |c| c.network_backoff.clone()),
    ("auto_retry_delays", |c| c.auto_retry_delays.clone()),
];

/// Timers a test world keeps at the production value, and why that is right.
const PRODUCTION_ON_PURPOSE: &[(&str, &str)] = &[
    ("debt_interval", "An hourly pass that no test waits for; tests that exercise debts call the debt routes directly."),
    ("debt_red_backoff", "A 24 h back-off compared with landing times, never waited out; the debt tests set their own when they need it."),
    ("repay_after", "A 24 h age before an open debt gets a repay task, compared with landing times and never waited out; debt_auto_repay sets it itself."),
    ("force_ttl", "A 24 h mark lifetime that is only read, never waited on."),
    ("host_grace", "A day that is only compared with file ages; tests of the move set host_grace_ms themselves."),
    ("launch_frozen", "A threshold of 2 minutes that a launch must exceed to alert; the alert is off in test worlds (launch_frozen_alert)."),
    ("disk_every", "The disk source is a fake, so how often it is read costs no time and no test waits for a read."),
    ("watch_tick", "A 5 s tick of the stall watcher; tests of stalls pass their own tick and nothing else waits for it."),
    ("reload_interval", "Tests that need a reload ask for one explicitly, or set their own interval; no test waits for the production tick."),
    ("fetch_interval", "Tests that need a fetch call the explicit reload, which always fetches; tests of the watcher set their own."),
    ("stuck_after", "A threshold of 5 minutes that a pass must exceed to alert; no test lets a pass run that long."),
    ("fetch_alert_after", "A threshold of 15 minutes of failing fetches; tests of the alert set their own."),
    ("agent_run_park_after", "A threshold of quiet time that tests of parking set themselves; other tests have agents that never go quiet that long."),
    ("speech_timeout", "Only a kill limit for a sound or speech command; tests use a fake player that ends at once."),
    ("attention_interval", "A 5 s tick of the alert pass; tests that count alerts set a short one, and the rest do not wait on it."),
    ("env_retry", "Tests of the environment retry set 200 ms themselves; no other test fails a suite for the environment."),
    ("env_wait", "A 2 h ceiling on the environment wait; tests of it set their own, and the rest end before it matters."),
    ("network_rerun", "A rerun after a network-only red; tests of it (known_red_network, net_outage) are the only ones that reach it."),
    ("network_suite_hold", "A hold after a suite met no network; only the network tests reach it and they set their own."),
    ("network_agent_hold", "An agent network wait of 30 minutes, reached only by the network tests, which set their own."),
    ("base_red_poll", "Tests of the red-base wait set 200 ms themselves; no other test waits on a red base."),
    ("red_alone_wait", "How long an alone run waits for a slot; only a test that holds the slot itself waits it out, and it sets its own."),
    ("red_alone_limit", "The kill limit of one alone run; the fake suites end at once and no test waits it out."),
    ("auto_retry_delays", "Delays of 2 minutes and up before an automatic retry; tests of the retries set their own, and the rest do not wait for a retry."),
    ("auto_retry_window", "A 24 h counting window for retries, compared with times and never waited out."),
    ("auto_retry_tick", "A 30 s loop tick; tests of the retries set their own and other tests do not wait for a retry."),
    ("close_window_owner", "A 24 h veto window of an explorer close; landing_close_window sets what it needs, and no other test waits for a close."),
    ("close_window_agent", "A 2 h veto window of an explorer close; no test waits for it."),
    ("close_tick", "A 30 s tick of the close loop; tests of closing drive it by their own setting."),
    ("burst_window", "A 10 minute counting window for outside failures, compared with times and never waited out."),
    ("healthy_after", "How long a start must live to count as healthy; read only after a crash, and no test lives that long."),
    ("introspect_interval", "A 24 h detector cycle that no test waits for; tests of the detectors run them directly."),
    ("schedule_tick", "A 30 s tick of the recurring jobs; tests of schedules set their own, and other tests do not wait for a job."),
];

const LIMIT: Duration = Duration::from_secs(5);

#[test]
fn a_test_world_keeps_no_production_timer_without_a_reason() {
    let names: BTreeSet<&str> = TIMERS.iter().map(|(n, _)| *n).collect();
    for (name, reason) in PRODUCTION_ON_PURPOSE {
        assert!(
            names.contains(name),
            "{name} is allowlisted but is not in TIMERS"
        );
        assert!(!reason.trim().is_empty(), "{name} has no reason");
    }
    let allowed: BTreeSet<&str> = PRODUCTION_ON_PURPOSE.iter().map(|(n, _)| *n).collect();
    let s = Scratch::new("true", serde_json::json!({"steps": {}}));
    let world = s.config();
    let production = DaemonConfig::new(
        &s.data_dir,
        &s.config_dir,
        PathBuf::from("host"),
        PathBuf::from("mcp"),
    );
    let mut bad = vec![];
    for (name, get) in TIMERS {
        let (w, p) = (get(&world), get(&production));
        if w == p && p.iter().any(|d| *d >= LIMIT) && !allowed.contains(name) {
            bad.push(*name);
        }
    }
    assert!(
        bad.is_empty(),
        "a test world keeps these timers at the production value: lower them in Scratch::config, or list them in PRODUCTION_ON_PURPOSE with a reason: {bad:?}"
    );
}
