// SPDX-License-Identifier: GPL-3.0-or-later

//! #3313: each model of `provider_view` carries its last 7 days of use across the account's
//! adapter: its share of the adapter's tokens, its sessions, and the average tokens per session
//! counting only runs that reported tokens.

use crate::support::*;
use mason_store::UsageRun;

fn run(attempt: &str, model: &str, input: Option<u64>, output: Option<u64>) -> UsageRun {
    UsageRun {
        attempt: attempt.into(),
        task: 1,
        project: "p".into(),
        step: "develop".into(),
        account: "claude".into(),
        model: Some(model.into()),
        input,
        output,
        at: mason_daemon::usage::now_secs(),
        adapter: "claude".into(),
        ..Default::default()
    }
}

fn view(runs: Vec<UsageRun>) -> mason_protocol::ProviderModelsView {
    let s = Scratch::new("true", serde_json::json!({"steps": {}}));
    let d = s.start();
    for r in runs {
        d.store.record_usage_run(r).unwrap();
    }
    mason_daemon::tiermap::provider_view(&d, "claude").expect("the claude account exists")
}

fn week<'a>(
    v: &'a mason_protocol::ProviderModelsView,
    m: &str,
) -> &'a mason_protocol::ProviderModelWeek {
    v.models
        .iter()
        .find(|o| o.model == m)
        .and_then(|o| o.week.as_ref())
        .unwrap_or_else(|| panic!("no week for {m}"))
}

#[test]
fn model_token_shares_add_to_100() {
    let v = view(vec![
        run("a", "claude-opus-4-1", Some(600), Some(100)),
        run("b", "claude-sonnet-4-5", Some(200), Some(100)),
        run("c", "claude-haiku-4-5", Some(0), Some(0)),
    ]);
    let total: f64 = v
        .models
        .iter()
        .filter_map(|m| m.week.as_ref())
        .map(|w| w.share_percent)
        .sum();
    assert!((total - 100.0).abs() < 1e-6, "{total}");
    assert!((week(&v, "opus").share_percent - 70.0).abs() < 1e-6);
    assert_eq!(week(&v, "sonnet").sessions, 1);
}

#[test]
fn model_without_runs_reports_no_sessions() {
    let v = view(vec![run("a", "claude-opus-4-1", Some(10), Some(10))]);
    let w = week(&v, "haiku");
    assert_eq!(w.sessions, 0);
    assert_eq!(w.summary, "no sessions in 7 days");
    let o = v.models.iter().find(|m| m.model == "haiku").unwrap();
    assert!(!o.description.is_empty() && o.context_window > 0);
}

#[test]
fn average_tokens_skip_runs_without_tokens() {
    let v = view(vec![
        run("a", "claude-opus-4-1", Some(300), Some(100)),
        run("b", "claude-opus-4-1", None, None),
    ]);
    let w = week(&v, "opus");
    assert_eq!(w.sessions, 2);
    assert_eq!(w.sessions_with_tokens, 1);
    assert_eq!(w.avg_tokens_per_session, 400);
}
