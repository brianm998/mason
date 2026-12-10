// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 2182: a step whose session runs the CLI more than once under one attempt key keeps
//! every run's tokens and cost. A real daemon runs an explore step with the scripted claude:
//! its first CLI run is stopped (status 143) and resumed; the resumed run reports $6 and finds
//! its transcript gone, so the step continues in a fresh session that reports $6 again and
//! submits. Before the fix the attempt's row kept only the last run ($6). The step's tokens,
//! the usage view's spend and the credits account (amount $10, above either run, below their
//! sum) all show the sum, and the account is held. No model, no network, no timing assertion.

use crate::support::*;
use mason_daemon::holds;
use mason_daemon::views::Ctx;
use serde_json::json;

const RUN_USD: f64 = 6.0;

fn script() -> serde_json::Value {
    let cost = json!({"cost": {"usd": RUN_USD, "input": 1000, "output": 2000}});
    json!({"steps": {"explore": [
        // Run 1: the CLI is stopped before any result; the session is resumed.
        [{"init": "s2182"}, {"exit": 143}],
        // Run 2 (the resume): it costs, then its transcript is gone: a fresh session follows.
        [cost, {"result": {"is_error": true, "text": "No conversation found with session ID: s2182"}}],
        // Run 3 (fresh): it costs as much again and submits.
        [cost, explore_turn()[0].clone()]
    ]}})
}

#[test]
fn every_cli_run_of_a_resumed_step_counts_toward_tokens_spend_and_credits() {
    let s = Scratch::new("test -f hello.txt", script());
    std::fs::write(s.config_dir.join("c.env"), "ANTHROPIC_API_KEY=x\n").unwrap();
    std::fs::write(
        s.config_dir.join("providers.toml"),
        "[provider.prepaid]\nadapter = \"claude\"\nbilling = \"credits\"\n\
         monthly_credit_usd = 10\ncycle_day = 15\nwarn_at = 0.5\nenv_file = \"c.env\"\n",
    )
    .unwrap();
    s.write_project("scratch", "test -f hello.txt", "account = \"prepaid\"");
    let d = s.start();
    let t = file_task(&d, "resumed step");

    wait_for("the credits account to be held", 120, || {
        holds::hold_of(&d, "prepaid").is_some()
    });
    let h = holds::hold_of(&d, "prepaid").unwrap();
    assert_eq!(h.kind, "credits");

    // The explore attempt: one row, the sum of its runs.
    let rows = d.store.usage_runs_of_task(t.0).unwrap();
    let explore: Vec<_> = rows.iter().filter(|r| r.step == "explore").collect();
    assert_eq!(explore.len(), 1, "{rows:?}");
    let e = explore[0];
    let cost = e.cost_usd.unwrap();
    assert!(
        (2.0 * RUN_USD..2.0 * RUN_USD + 0.01).contains(&cost),
        "both runs counted: {e:?}"
    );
    assert_eq!(e.input, Some(2000));
    assert_eq!(e.output, Some(4000));

    // The task's "ran on" figures.
    let now = mason_daemon::usage::now_secs();
    let lines = mason_daemon::usage::step_tokens(&d, t.0, now);
    let line = lines
        .iter()
        .find(|l| l.name == "explore")
        .expect("explore line");
    assert!(line.has_cost && (2.0 * RUN_USD..2.0 * RUN_USD + 0.01).contains(&line.cost_usd));
    assert_eq!((line.input, line.output), (2000, 4000));

    // The usage view's spend for the account.
    let v = {
        let w = d.world().unwrap();
        Ctx::new(&d, &w).usage()
    };
    let a = v.providers.iter().find(|p| p.name == "prepaid").unwrap();
    let spend = a.spend.as_ref().expect("a credits account shows spend");
    assert!(
        spend.has_spend && spend.month_usd >= 2.0 * RUN_USD,
        "{spend:?}"
    );
}
