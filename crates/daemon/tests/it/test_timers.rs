// SPDX-License-Identifier: GPL-3.0-or-later

//! #2890: no production timer reaches a test world without a stated reason.
//!
//! The waits cut in #2887-#2889 came from production values leaking into test worlds (a 30 s
//! landing window, a 60 s agent sleep). Three checks keep the next one out, none of which starts
//! a daemon: every timer field of `DaemonConfig` is classified, a world made by `Scratch::config`
//! keeps no timer of 5 s or more at its production value unless the field is listed with a
//! reason, and a landing window over 5 s in a test file is listed with a reason.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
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

const LAND_NOW: &str = "The window stays open on purpose so that only land-now (or a testing pause or a close) lands the tasks; waiting it out would change the test.";
const BATCHING: &str = "The test files several tasks that must form one batch; the window is what holds them together and the test does not wait for it to run out.";
const OTHER_SETTINGS: &str = "Fallback and resolver tests read the landing file for other settings (the window is long so that nothing lands by itself while they look at the queue).";
const NOT_LANDING: &str = "Not a landing-timing test: the landing file only has to parse, no task is filed to land, so the window is never run.";

/// Test files with a landing window over 5 s, and why each stays.
const LONG_WINDOWS: &[(&str, &str)] = &[
    ("ahead_without_resolver.rs", OTHER_SETTINGS),
    ("card_rows.rs", LAND_NOW),
    ("ci_held.rs", BATCHING),
    ("ci_infra.rs", BATCHING),
    ("ci_stuck.rs", BATCHING),
    ("conflict_prediction.rs", BATCHING),
    ("conflict_views.rs", OTHER_SETTINGS),
    ("daemon_teardown.rs", NOT_LANDING),
    ("deadlock_break.rs", NOT_LANDING),
    ("diagnose_cause.rs", BATCHING),
    ("downloads_suspect.rs", NOT_LANDING),
    ("downloads_view.rs", NOT_LANDING),
    ("early_land_immune.rs", BATCHING),
    ("editor.rs", LAND_NOW),
    ("editor_apply_clean.rs", NOT_LANDING),
    ("express_mode.rs", BATCHING),
    ("fallback_lease.rs", OTHER_SETTINGS),
    ("force_binding.rs", LAND_NOW),
    ("ladder_base_first.rs", BATCHING),
    ("land_now_member_alone.rs", LAND_NOW),
    ("land_now_once.rs", LAND_NOW),
    ("land_now_one_member.rs", LAND_NOW),
    ("land_now_outcomes.rs", LAND_NOW),
    ("landing.rs", LAND_NOW),
    ("landing_abandon.rs", LAND_NOW),
    ("landing_adaptive_size.rs", LAND_NOW),
    ("landing_badges.rs", BATCHING),
    ("landing_base_red_lands.rs", BATCHING),
    ("landing_base_red_verdict.rs", BATCHING),
    ("landing_cards.rs", LAND_NOW),
    ("landing_cheap_ladder.rs", BATCHING),
    ("landing_client_tier.rs", OTHER_SETTINGS),
    ("landing_close_window.rs", LAND_NOW),
    ("landing_collect.rs", LAND_NOW),
    ("landing_cutoff_rerun.rs", BATCHING),
    ("landing_definition_check.rs", BATCHING),
    ("landing_drain_line.rs", LAND_NOW),
    ("landing_env_wait.rs", BATCHING),
    ("landing_fast_tier.rs", BATCHING),
    ("landing_fix_budget.rs", BATCHING),
    ("landing_fix_lint_signature.rs", BATCHING),
    ("landing_fix_race.rs", BATCHING),
    ("landing_fix_rung.rs", BATCHING),
    ("landing_rejudge_on_ledger.rs", BATCHING),
    ("landing_floor.rs", LAND_NOW),
    ("landing_forget_red.rs", LAND_NOW),
    ("landing_infra_red_reuse.rs", BATCHING),
    ("landing_hold.rs", BATCHING),
    ("landing_lint_blame_first.rs", BATCHING),
    ("landing_lint_split.rs", BATCHING),
    ("landing_modes.rs", BATCHING),
    ("landing_moved_base.rs", BATCHING),
    ("landing_queue_waits.rs", BATCHING),
    ("landing_minimum.rs", BATCHING),
    ("landing_new_tests.rs", LAND_NOW),
    ("landing_red_leaves_line.rs", BATCHING),
    ("landing_red_tests.rs", BATCHING),
    ("landing_red_unblock.rs", BATCHING),
    ("landing_risk_classes.rs", BATCHING),
    ("landing_size_rate.rs", NOT_LANDING),
    ("landing_skip.rs", BATCHING),
    ("landing_solo_batch.rs", BATCHING),
    ("landing_split.rs", BATCHING),
    ("landing_split_recheck.rs", BATCHING),
    ("landing_subbatches.rs", BATCHING),
    ("landing_untested_alone.rs", BATCHING),
    ("landing_untested_batch.rs", BATCHING),
    ("lint_blame_by_cause.rs", BATCHING),
    ("project_ci_card.rs", NOT_LANDING),
    ("project_ci_card_full.rs", NOT_LANDING),
    ("project_problems.rs", NOT_LANDING),
    ("projects_view.rs", LAND_NOW),
    ("queued_in_base.rs", LAND_NOW),
    ("red_full_test_admits.rs", "The test reads the queue text of a task waiting for the batch window; a short window could close before it is read, and nothing waits it out."),
    ("regression_set.rs", BATCHING),
    ("release_accounting.rs", NOT_LANDING),
    ("release_accounting_draft_tag.rs", NOT_LANDING),
    ("release_auto.rs", NOT_LANDING),
    ("release_ci_gate.rs", NOT_LANDING),
    ("release_ci_rerun.rs", NOT_LANDING),
    ("release_commands.rs", NOT_LANDING),
    ("release_config.rs", NOT_LANDING),
    ("release_downloads_route.rs", NOT_LANDING),
    ("release_notes.rs", NOT_LANDING),
    ("release_notes_footer.rs", NOT_LANDING),
    ("release_plans.rs", NOT_LANDING),
    ("release_repo_schedule.rs", NOT_LANDING),
    ("release_settings.rs", NOT_LANDING),
    ("release_version.rs", NOT_LANDING),
    ("resolver_scope.rs", OTHER_SETTINGS),
    ("restart_rule.rs", LAND_NOW),
    ("split_delta_after_early_land.rs", BATCHING),
    ("suite_builds.rs", BATCHING),
    ("test_step_defer.rs", BATCHING),
    ("testing_pause_batching.rs", LAND_NOW),
    ("testing_pause_end.rs", BATCHING),
    ("testing_pause_start.rs", LAND_NOW),
    ("testing_pause_suggest.rs", LAND_NOW),
    ("testing_pause_view.rs", LAND_NOW),
    ("trust_review_landing.rs", BATCHING),
    ("trust_review_paths.rs", BATCHING),
    ("untested_hotspot_batch.rs", BATCHING),
    ("update_finished_build.rs", NOT_LANDING),
    ("whole_once_per_split.rs", BATCHING),
];

const LIMIT: Duration = Duration::from_secs(5);

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
}

/// The names of the timer fields in the text of config.rs: `pub name: Duration` and
/// `pub name: Vec<Duration>` inside `DaemonConfig`. Pure.
fn timer_fields(src: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut inside = false;
    for line in src.lines() {
        let t = line.trim();
        if t.starts_with("pub struct DaemonConfig") {
            inside = true;
            continue;
        }
        if inside && line.starts_with('}') {
            break;
        }
        if !inside {
            continue;
        }
        if let Some(rest) = t.strip_prefix("pub ") {
            if let Some((name, ty)) = rest.split_once(": ") {
                if matches!(ty.trim_end_matches(','), "Duration" | "Vec<Duration>") {
                    out.insert(name.to_string());
                }
            }
        }
    }
    out
}

/// The windows, in seconds, written as `window = "<n>s|m|h"` (the quotes may be escaped).
/// Pure.
fn windows(text: &str) -> Vec<u64> {
    let key = concat!("win", "dow = ");
    let mut out = vec![];
    for part in text.split(key).skip(1) {
        let p = part.trim_start_matches('\\');
        let Some(p) = p.strip_prefix('"') else {
            continue;
        };
        let digits: String = p.chars().take_while(char::is_ascii_digit).collect();
        let Ok(n) = digits.parse::<u64>() else {
            continue;
        };
        let unit = p[digits.len()..].chars().next();
        let secs = match unit {
            Some('s') => n,
            Some('m') => n * 60,
            Some('h') => n * 3600,
            _ => continue,
        };
        out.push(secs);
    }
    out
}

fn it_files() -> Vec<(String, String)> {
    let dir = root().join("tests/it");
    let mut v: Vec<(String, String)> = std::fs::read_dir(&dir)
        .expect("tests/it")
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "rs"))
        .map(|p| {
            let name = p.file_name().unwrap().to_string_lossy().into_owned();
            (name, std::fs::read_to_string(&p).unwrap())
        })
        .filter(|(name, _)| name != "test_timers.rs")
        .collect();
    v.sort();
    v
}

#[test]
fn every_daemon_timer_field_is_classified() {
    let src = std::fs::read_to_string(root().join("src/config.rs")).unwrap();
    let found = timer_fields(&src);
    let listed: BTreeSet<String> = TIMERS.iter().map(|(n, _)| n.to_string()).collect();
    let missing: Vec<_> = found.difference(&listed).collect();
    let stale: Vec<_> = listed.difference(&found).collect();
    assert!(
        missing.is_empty(),
        "timer fields of DaemonConfig not in TIMERS (add them, and to PRODUCTION_ON_PURPOSE with a reason or lower them in Scratch::config): {missing:?}"
    );
    assert!(
        stale.is_empty(),
        "TIMERS names fields that are gone: {stale:?}"
    );
    assert_eq!(
        listed.len(),
        TIMERS.len(),
        "a field is listed twice in TIMERS"
    );
}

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

#[test]
fn landing_windows_over_five_seconds_are_listed_with_a_reason() {
    let files = it_files();
    let listed: BTreeSet<&str> = LONG_WINDOWS.iter().map(|(f, _)| *f).collect();
    assert_eq!(listed.len(), LONG_WINDOWS.len(), "a file is listed twice");
    let mut unlisted = vec![];
    let mut has_long = BTreeSet::new();
    for (name, text) in &files {
        if windows(text).iter().any(|s| *s > LIMIT.as_secs()) {
            has_long.insert(name.as_str());
            if !listed.contains(name.as_str()) {
                unlisted.push(name.as_str());
            }
        }
    }
    assert!(
        unlisted.is_empty(),
        "these files have a landing window over 5 s: lower it, or list the file in LONG_WINDOWS with a reason: {unlisted:?}"
    );
    for (f, reason) in LONG_WINDOWS {
        assert!(!reason.trim().is_empty(), "{f} has no reason");
        assert!(
            has_long.contains(f),
            "{f} is listed but has no window over 5 s any more (or is gone)"
        );
    }
}
