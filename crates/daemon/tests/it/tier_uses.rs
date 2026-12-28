// SPDX-License-Identifier: GPL-3.0-or-later

//! #3312: when and how often MASON uses each tier: the uses list, the 7-day counts and the idle
//! flag in the provider model view. Launch rows are seeded with fixed `at_ms`.

use crate::support::*;
use mason_daemon::tier_uses::{self, INTERNAL_USES};
use mason_store::LaunchRow;

const DAY: u64 = 86_400_000;
const NOW: u64 = 100 * DAY;

fn launch(task: u64, step: &str, tier: &str, at_ms: u64) -> LaunchRow {
    LaunchRow {
        run: task,
        task,
        step: step.into(),
        kind: "launch".into(),
        tier: tier.into(),
        level: "medium".into(),
        provider: "claude".into(),
        at_ms,
        ..Default::default()
    }
}

fn start() -> (Scratch, std::sync::Arc<mason_daemon::Daemon>) {
    let s = Scratch::new("true", serde_json::json!({"steps": {}}));
    let d = s.start();
    (s, d)
}

#[test]
fn recorded_launch_counts_under_its_tier() {
    let rows = vec![
        launch(1, "develop", "deep", NOW - DAY),
        launch(1, "develop", "deep", NOW - 2 * DAY),
        launch(2, "develop", "deep", NOW - 3 * DAY),
        launch(3, "explore", "light", NOW - DAY),
        // Older than the window: not counted in the week.
        launch(4, "develop", "deep", NOW - 8 * DAY),
        // Another adapter's session is not this adapter's.
        LaunchRow {
            provider: "codex".into(),
            ..launch(5, "develop", "deep", NOW - DAY)
        },
    ];
    let usage = vec![mason_store::UsageRun {
        attempt: "a".into(),
        task: 2,
        step: "develop".into(),
        at: NOW - 3 * DAY + 1000,
        input: Some(10),
        output: Some(5),
        ..Default::default()
    }];
    let all = tier_uses::summarize(&rows, &usage, "claude", NOW);
    let deep = tier_uses::cell(&all, "deep", "medium");
    assert_eq!((deep.sessions, deep.tasks, deep.tokens), (3, 2, 15));
    assert!((deep.share - 0.75).abs() < 1e-9, "{}", deep.share);
    let light = tier_uses::cell(&all, "light", "medium");
    assert_eq!((light.sessions, light.tasks), (1, 1));
    assert!((light.share - 0.25).abs() < 1e-9);
    assert!(!deep.idle && !light.idle);
}

#[test]
fn internal_session_records_a_launch_row_with_its_tier() {
    let (_s, d) = start();
    for u in INTERNAL_USES {
        tier_uses::record(&d, u.name, 7, "claude", &Some("m".into()), &None);
    }
    let rows = d.store.launches_since(0).unwrap();
    for u in INTERNAL_USES {
        let r = rows
            .iter()
            .find(|r| r.step == u.name)
            .unwrap_or_else(|| panic!("no row for {}", u.name));
        assert_eq!(
            (
                r.tier.as_str(),
                r.level.as_str(),
                r.kind.as_str(),
                r.provider.as_str()
            ),
            (u.tier.name(), u.level.name(), "internal", "claude")
        );
        assert_eq!((r.model.as_str(), r.task), ("m", 7));
    }
    assert_eq!(tier_uses::get("trust-review").tier.name(), "strong");
    // Task-scoped readers keep showing step rows only.
    assert!(d.store.launches_for_task(7).unwrap().is_empty());
    assert!(d.store.launches(0).unwrap().is_empty());
}

#[test]
fn builtin_definition_uses_name_explore_and_develop() {
    let (_s, d) = start();
    let v = mason_daemon::tiermap::provider_view(&d, "claude").unwrap();
    let uses = |tier: &str| -> Vec<(String, String)> {
        v.rows
            .iter()
            .find(|r| r.tier == tier && r.level == "medium")
            .unwrap()
            .uses
            .iter()
            .filter(|u| u.kind == "step")
            .map(|u| (u.name.clone(), u.project.clone()))
            .collect()
    };
    assert!(uses("light")
        .iter()
        .any(|(n, p)| n == "explore" && !p.is_empty()));
    assert!(uses("deep")
        .iter()
        .any(|(n, p)| n == "develop" && !p.is_empty()));
    // Internal uses sit in their own tier's row.
    let strong = v
        .rows
        .iter()
        .find(|r| r.tier == "strong" && r.level == "medium")
        .unwrap();
    assert!(strong
        .uses
        .iter()
        .any(|u| u.kind == "internal" && u.name == "trust-review"));
}

#[test]
fn tier_unused_for_30_days_is_idle() {
    let rows = vec![
        launch(1, "develop", "deep", NOW - 31 * DAY),
        launch(2, "explore", "light", NOW - 29 * DAY),
    ];
    let all = tier_uses::summarize(&rows, &[], "claude", NOW);
    assert!(tier_uses::cell(&all, "deep", "medium").idle);
    assert!(!tier_uses::cell(&all, "light", "medium").idle);
    // A cell with no row at all is idle too.
    assert!(tier_uses::cell(&all, "strong", "high").idle);
}
