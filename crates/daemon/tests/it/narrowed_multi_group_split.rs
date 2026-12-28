// SPDX-License-Identifier: GPL-3.0-or-later

//! A narrowed test run of several groups is split across runners like a whole run (decision 2924).
//! Run 17928 (task #3121) had seventeen groups, one of them `-p mason-daemon` whole, and ran an
//! hour on one GitHub runner: `.mason/mason.toml` kept several groups on one runner. Built on the
//! repository's own definition and the same calls the test step makes; no duration is asserted.

use mason_daemon::remote::{
    jobs_of, run_json, shard_command, spec_for, split_for_grant, units_for,
};
use mason_daemon::scope::Narrow;
use mason_daemon::suites::dev_shard_for;
use std::time::Duration;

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

/// The pick of run 17928: the daemon whole and sixteen name-filtered groups.
fn pick_17928() -> Narrow {
    let mut g = vec!["-p mason-daemon".to_string()];
    for i in 0..16 {
        g.push(format!(
            "-p mason-scheduler --test t{i} -- sched{i}:: other{i}::"
        ));
    }
    Narrow::Targets(g)
}

/// The suite as the test step runs it for `n`: narrowed, its command and shard command filled in.
fn narrowed(n: &Narrow) -> mason_testing::Suite {
    let base = workspace_suite();
    let mut s = base.clone();
    s.command = fill(mason_daemon::scope::expand(
        base.dev_command.as_deref().unwrap(),
        n,
        false,
    ));
    s.narrowed = true;
    s.dev_shard_command = dev_shard_for(&base, n).map(fill);
    s
}

#[test]
fn a_pick_of_several_groups_writes_run_json_with_the_suites_shards_and_one_call_of_the_script() {
    let n = pick_17928();
    let s = narrowed(&n);
    let cmd = s.command.clone();
    let sc = shard_command(&s, &cmd).expect("the pick is split");
    assert!(s.shards > 1);

    // What the test step does with it: the run's shards are the suite's, the lists are partial.
    let spec = spec_for(
        "scratch",
        "step-1",
        Some(&s),
        &cmd,
        Duration::from_secs(60),
        &[],
        "ubuntu-latest",
        "",
    );
    let spec = split_for_grant(spec, s.shards, sc, None, true, |k| vec![vec![]; k as usize]);
    let json: serde_json::Value = serde_json::from_str(&run_json(&spec)).unwrap();
    assert_eq!(json["shards"].as_u64(), Some(u64::from(s.shards)));
    assert!(json["shards"].as_u64().unwrap() > 1);
    assert_eq!(
        json["matrix"].as_array().unwrap().len(),
        s.shards as usize,
        "one job per shard"
    );
    // One call of the shard script for all the groups, so the runners share the union.
    let shard = json["shard_command"].as_str().expect("a shard command");
    assert_eq!(shard.matches("test-shard.py").count(), 1, "{shard}");
    assert_eq!(shard.matches(" +++ ").count(), 16, "{shard}");
    assert!(!shard.contains("mason_narrow_rc"), "{shard}");
    assert!(shard.contains("-p mason-daemon --config"), "{shard}");
    // A group keeps its own name filter.
    assert!(shard.contains("sched3:: other3::"), "{shard}");
    // The runs holds one runner unit per job.
    assert_eq!(jobs_of(Some(&s), &cmd), s.shards);
    assert_eq!(
        units_for("ubuntu-latest", jobs_of(Some(&s), &cmd))["gha"],
        s.shards
    );
}

#[test]
fn a_pick_of_filtered_groups_only_or_one_filtered_group_stays_on_one_runner() {
    let base = workspace_suite();
    let small = Narrow::Targets(vec![
        "-p mason-store --test store -- a::".into(),
        "-p mason-core --lib -- b::".into(),
    ]);
    assert!(dev_shard_for(&base, &small).is_none());
    let one = Narrow::Targets(vec!["-p mason-store --test store -- a::".into()]);
    assert!(dev_shard_for(&base, &one).is_none());
    // A whole target beside a filtered one is split.
    let mixed = Narrow::Targets(vec![
        "-p mason-store --test store".into(),
        "-p mason-core --lib -- b::".into(),
    ]);
    assert!(dev_shard_for(&base, &mixed).is_some());
    assert_eq!(
        jobs_of(Some(&narrowed(&mixed)), &narrowed(&mixed).command),
        base.shards
    );
}
