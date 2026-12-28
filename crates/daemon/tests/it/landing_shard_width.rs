// SPDX-License-Identifier: GPL-3.0-or-later

//! A landing batch's narrowed cargo-workspace run is split across GitHub runners when it is long
//! or big, and how wide it starts is bounded (decision 2423): batches 1505 and 1508 ran their
//! split picks on one runner because the shard command's `${MASON_GATES:-.}` read as an unfilled
//! placeholder. Built on the repository's own definition and the real broker; no duration is
//! asserted.

use crate::support::*;
use mason_daemon::remote::{jobs_of, shard_command, spec_for, units_for, Grant};
use mason_daemon::scope::Narrow;
use mason_daemon::shard_width::{waves, width_now};
use mason_daemon::suites::dev_shard_noted;
use std::time::Duration;

/// The suite as `.mason/mason.toml` defines it.
fn workspace_suite() -> mason_testing::Suite {
    let text = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.mason/mason.toml"),
    )
    .unwrap();
    let def = mason_definition::parse(&text).unwrap_or_else(|p| panic!("{p:?}"));
    def.testing
        .suite("cargo-workspace")
        .expect("the cargo-workspace suite")
        .clone()
}

fn fill(c: String) -> String {
    c.replace("{project_test}", "cargo test")
}

/// What a landing batch runs for pick `n`: the narrowed suite with its shard command filled in.
fn narrowed(
    n: &Narrow,
    medians: Option<&std::collections::BTreeMap<String, u64>>,
) -> (mason_testing::Suite, Option<String>) {
    let base = workspace_suite();
    let (shard, note) = dev_shard_noted(&base, n, medians, true);
    let mut s = base.clone();
    // The project's test command is filled in before a run, as `with_project_test` does.
    s.command = fill(mason_daemon::scope::expand(
        base.dev_command.as_deref().unwrap(),
        n,
        false,
    ));
    s.narrowed = true;
    s.dev_shard_command = shard.map(fill);
    if s.dev_shard_command.is_some() {
        s.shards = mason_daemon::shard_width::split_count(s.shards);
    }
    (s, note)
}

fn batch_1508_pick() -> Narrow {
    Narrow::Targets(vec![
        "-p mason-landing".into(),
        "-p mason-daemon --test it -- landing_collect:: landing_floor:: suites::".into(),
    ])
}

/// Groups that are all filtered, one of them the daemon's `it`: no group is a whole target.
fn big_filtered_pick() -> Narrow {
    Narrow::Targets(vec![
        "-p mason-landing --lib -- landing_collect::".into(),
        "-p mason-daemon --test it -- landing_floor:: suites::".into(),
    ])
}

#[test]
fn the_1508_shape_is_split_four_ways_on_github_as_one_call_of_the_shard_script() {
    // A whole crate beside a filtered group: decision 2924 splits it whatever its time.
    let (s, _) = narrowed(&batch_1508_pick(), None);
    let cmd = s.command.clone();
    assert!(shard_command(&s, &cmd).is_some());
    assert_eq!(jobs_of(Some(&s), &cmd), 4);
    assert_eq!(
        s.dev_shard_command
            .as_deref()
            .unwrap()
            .matches("test-shard.py")
            .count(),
        1
    );
}

#[test]
fn filtered_groups_only_with_no_recorded_time_are_split_four_ways_when_big() {
    let (s, note) = narrowed(&big_filtered_pick(), None);
    let cmd = s.command.clone();
    assert!(
        shard_command(&s, &cmd).is_some(),
        "not split: {:?}",
        s.dev_shard_command
    );
    assert_eq!(jobs_of(Some(&s), &cmd), 4);
    assert!(
        note.expect("says why")
            .contains("no recorded time and the pick is big"),
        "{:?}",
        s.dev_shard_command
    );
}

#[test]
fn a_long_estimate_splits_a_filtered_pick_and_it_reaches_github_as_shards() {
    // The 1505 shape with every group filtered (a whole target splits at once, decision 2924): a
    // filtered `it` and store, estimated 25 min by the target times.
    let n = Narrow::Targets(vec![
        "-p mason-store --test store -- store::".into(),
        "-p mason-daemon --test it -- landing_floor::".into(),
    ]);
    let medians = std::collections::BTreeMap::from([
        ("store".to_string(), 5 * 60_000),
        ("it".to_string(), 20 * 60_000),
    ]);
    let (s, note) = narrowed(&n, Some(&medians));
    assert!(note.expect("note").contains("estimated 25 min, over 15"));
    let cmd = s.command.clone();
    // The gap: the shard command read as unfilled and the run was one job.
    assert!(shard_command(&s, &cmd).is_some());
    assert_eq!(jobs_of(Some(&s), &cmd), 4);
}

#[test]
fn a_small_filtered_pick_with_a_short_estimate_stays_on_one_runner() {
    let n = Narrow::Targets(vec!["-p mason-store --test store -- a::".into()]);
    let medians = std::collections::BTreeMap::from([("store".to_string(), 60_000)]);
    let (s, note) = narrowed(&n, Some(&medians));
    assert!(note.is_none());
    assert_eq!(jobs_of(Some(&s), &s.command), 1);
    // No recorded time, but nothing big in it either.
    let (s, _) = narrowed(&n, None);
    assert_eq!(jobs_of(Some(&s), &s.command), 1);
}

#[test]
fn a_task_check_is_not_split_by_the_landing_rule() {
    let base = workspace_suite();
    let (cmd, _) = dev_shard_noted(&base, &big_filtered_pick(), None, false);
    assert!(cmd.is_none());
}

#[test]
fn width_now_reads_the_pool_limit_and_what_is_in_use() {
    let s = Scratch::new("true", serde_json::json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let d = s.start();
    d.broker.set_limit("gha", 18).unwrap();
    assert_eq!(width_now(&d, "ubuntu-latest", 4), 4);
    // Sixteen are in use: two are free, so two start.
    let busy = lease(&d, 9, 16, false);
    assert_eq!(width_now(&d, "ubuntu-latest", 4), 2);
    drop(busy);
    // A small pool: half of 6 is 3.
    d.broker.set_limit("gha", 6).unwrap();
    assert_eq!(width_now(&d, "ubuntu-latest", 4), 3);
}

fn lease(
    d: &std::sync::Arc<mason_daemon::daemon::Daemon>,
    task: u64,
    units: u32,
    flex: bool,
) -> mason_daemon::sched::Lease {
    let mut needs = mason_scheduler::Needs::of(&[("gha", units)]);
    if flex {
        needs = needs.flexible();
    }
    d.broker
        .acquire(
            mason_core::TaskId(task),
            &format!("#{task}"),
            mason_scheduler::Rank::new(false, 1, 0, task, task, false),
            needs,
            &|| true,
            &mut |_| {},
        )
        .expect("a lease")
}

#[test]
fn with_two_runners_free_a_four_way_split_starts_two_and_the_others_follow() {
    let s = Scratch::new("true", serde_json::json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let d = s.start();
    // These leases are not a landing's; keep no gha units for landing (a248e3244e), or the
    // second one waits on the gha-work pool forever. The split is what is checked here.
    d.broker.set_landing_units(0);
    d.broker.set_limit("gha", 18).unwrap();
    // No units kept for landing ([remote_runs] landing_units): this test is about how a split
    // run's units are granted and asked for again, and a kept unit would leave the work pool short.
    d.broker.set_landing_units(0);
    let other = lease(&d, 9, 16, false);
    let w = width_now(&d, "ubuntu-latest", 4);
    assert_eq!(w, 2);
    assert_eq!(waves(4, w), vec![vec![1, 2], vec![3, 4]]);

    // The batch's request is for two units, not four: it is granted at once.
    let mine = lease(&d, 1, w, false);
    assert_eq!(d.broker.used("gha"), 18);
    let grant = Grant::of(mine);
    let mut sp = spec_for(
        "scratch",
        "b1r1",
        None,
        "true",
        Duration::from_secs(60),
        &[],
        "ubuntu-latest",
        "",
    );
    sp.shards = 4;
    sp.width = w;
    assert_eq!(sp.concurrent(), 2);
    assert!(grant.holds_for(&units_for("ubuntu-latest", sp.concurrent())));

    // The first wave's jobs finish and give their units back; the second asks for its two.
    grant.give(&units_for("ubuntu-latest", 2));
    assert_eq!(d.broker.used("gha"), 16);
    assert!(grant.ask_again(units_for("ubuntu-latest", 2), &|| None));
    assert_eq!(d.broker.used("gha"), 18);
    drop(other);
}
