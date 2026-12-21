// SPDX-License-Identifier: GPL-3.0-or-later

use crate::support::*;
use mason_daemon::usage::{cycle_start, next_cycle, now_secs};
use mason_store::UsageRun;
use serde_json::json;

fn cost(account: &str, at: u64, dollars: f64) -> UsageRun {
    UsageRun {
        attempt: format!("{account}-{at}"),
        task: 9000,
        project: "scratch".into(),
        step: "develop".into(),
        account: account.into(),
        adapter: "claude".into(),
        at,
        cost_usd: Some(dollars),
        ..Default::default()
    }
}

#[test]
fn balanced_routing_sends_work_to_a_credits_account_behind_its_cycle() {
    let s = Scratch::new("true", json!({"steps": {}}));
    // Choose a reset at least a week ago, even when the test runs on the first.
    let now = now_secs();
    let day = if now - cycle_start(now, 1) < 7 * 86400 {
        15
    } else {
        1
    };
    let start = cycle_start(now, day);
    std::fs::write(
        s.config_dir.join("providers.toml"),
        format!(
            r#"
[provider.plan]
adapter = "claude"
sessions = 3
billing = "subscription"
priority = 1
[provider.prepaid]
adapter = "claude"
sessions = 3
billing = "credits"
priority = 2
monthly_credit_usd = 100
cycle_day = {day}
"#
        ),
    )
    .unwrap();
    s.write_project("scratch", "true", "llm_routing = \"balanced\"");
    let d = s.start();
    d.store
        .record_usage_run(cost("prepaid", start - 1, 99.0))
        .unwrap();
    d.store
        .record_usage_run(cost("prepaid", start, 5.0))
        .unwrap();
    let snapshot = json!({"windows": [{
        "id": "weekly", "label": "weekly", "length_secs": 604800,
        "resets_at": now + 302400, "utilization": 0.5
    }]});
    d.store
        .put_usage_latest("plan", now, &snapshot.to_string())
        .unwrap();
    let id = file_task(&d, "Choose by cycle headroom");
    let w = d.world().unwrap();
    let task = &w.tasks[&id];
    let states = d.proxy_states_at(&w, task, now);
    let prepaid = &states["prepaid"];
    assert!(!prepaid.no_usage);
    assert_eq!(prepaid.windows.len(), 1);
    let window = &prepaid.windows[0];
    assert_eq!(window.label, "credit cycle");
    assert_eq!(window.used, 0.05);
    assert!(window.pace().unwrap() < 0.0);
    assert!(prepaid.pace_load() < states["plan"].pace_load());
    assert_eq!(d.proxy_choice(&w, task).account(), Some("prepaid"));
}

#[test]
fn only_budgeted_api_accounts_get_a_calendar_month_window() {
    let s = Scratch::new("true", json!({"steps": {}}));
    std::fs::write(
        s.config_dir.join("providers.toml"),
        r#"
[provider.budgeted]
adapter = "claude"
sessions = 3
billing = "api"
monthly_budget_usd = 200
[provider.unlimited]
adapter = "claude"
sessions = 3
billing = "api"
"#,
    )
    .unwrap();
    s.write_project("scratch", "true", "llm_routing = \"balanced\"");
    let d = s.start();
    let now = 1_801_396_800;
    let start = cycle_start(now, 1);
    d.store
        .record_usage_run(cost("budgeted", start - 1, 100.0))
        .unwrap();
    d.store
        .record_usage_run(cost("budgeted", start, 50.0))
        .unwrap();
    let id = file_task(&d, "Check monthly budgets");
    let w = d.world().unwrap();
    let states = d.proxy_states_at(&w, &w.tasks[&id], now);
    assert!(states["unlimited"].no_usage);
    assert!(states["unlimited"].windows.is_empty());
    let budgeted = &states["budgeted"];
    assert!(!budgeted.no_usage);
    let window = &budgeted.windows[0];
    assert_eq!(window.label, "monthly budget");
    assert_eq!(window.used, 0.25);
    assert_eq!(window.length_secs, Some(next_cycle(now, 1) - start));
}
