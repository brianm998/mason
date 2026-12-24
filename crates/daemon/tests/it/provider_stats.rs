// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 1646: what MASON measured per account. A real daemon lands one task on the `prepaid`
//! account (its steps keep account, adapter, model and duration); a second account gets steps
//! written to the store. `mason provider stats --json` and the usage view show each account's
//! own figures. No timing is asserted.

use crate::support::*;
use mason_core::introspect::Attempt;
use mason_core::*;
use mason_daemon::views::Ctx;
use mason_store::UsageRun;
use serde_json::Value;
use std::sync::Arc;

fn serve(d: &Arc<mason_daemon::Daemon>) {
    let d2 = d.clone();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let _ = rt.block_on(mason_daemon::http::serve(d2));
    });
    let info = d.cfg.info_path();
    wait_for("the socket to be served", 20, || {
        std::fs::read_to_string(&info)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| v["port"].as_u64())
            .is_some()
    });
}

fn now_s() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

#[test]
fn two_accounts_show_their_own_measured_figures() {
    let s = Scratch::new("test -f hello.txt", happy_script());
    std::fs::write(s.config_dir.join("x.env"), "ANTHROPIC_API_KEY=x\n").unwrap();
    std::fs::write(
        s.config_dir.join("providers.toml"),
        "[provider.prepaid]\nadapter = \"claude\"\nbilling = \"credits\"\n\
         monthly_credit_usd = 100\ncycle_day = 15\nenv_file = \"x.env\"\n\
         [provider.other]\nadapter = \"claude\"\nbilling = \"free\"\ntier = \"basic\"\n\
         speed_tps = 25\nenv_file = \"x.env\"\n",
    )
    .unwrap();
    s.write_project("scratch", "test -f hello.txt", "account = \"prepaid\"");
    let d = s.start();
    let t = file_task(&d, "Run on prepaid");
    wait_state(&d, t, State::Landed, 60);

    // Steps on the second account: two develop attempts of a task that never landed.
    for (i, ms) in [(1u64, 4000u64), (2, 6000)] {
        d.store
            .record_usage_run(UsageRun {
                attempt: format!("other-{i}"),
                task: 9000 + i,
                project: "scratch".into(),
                step: "develop".into(),
                account: "other".into(),
                model: Some("gpt-test".into()),
                input: Some(100),
                output: Some(100 * i),
                at: now_s(),
                adapter: "claude".into(),
                duration_ms: ms,
                ..Default::default()
            })
            .unwrap();
    }

    let runs = d.store.usage_runs_since(0).unwrap();
    let mine: Vec<&UsageRun> = runs.iter().filter(|r| r.account == "prepaid").collect();
    assert!(!mine.is_empty());
    assert!(
        mine.iter()
            .all(|r| r.adapter == "claude" && r.model.is_some()),
        "{mine:?}"
    );

    let w = d.world().unwrap();
    let v = Ctx::new(&d, &w).usage();
    let m = |n: &str| {
        v.providers
            .iter()
            .find(|p| p.name == n)
            .unwrap()
            .measured
            .clone()
            .unwrap()
    };
    let (p, o) = (m("prepaid"), m("other"));
    assert_eq!((p.tasks, p.landed, p.first_try), (1, 1, 1));
    assert!(p.steps >= 2, "{p:?}");
    assert_eq!((p.review_rejections, p.red_checks), (0, 0));
    assert_eq!((o.steps, o.tasks, o.landed, o.first_try), (2, 2, 0, 0));
    assert_eq!(o.mean_duration_ms, 5000);
    assert_eq!(o.tokens_per_step, 250);
    assert!(!o.has_cost_per_landed);
    assert_eq!(o.models, ["gpt-test"]);

    serve(&d);
    let out: Value =
        serde_json::from_str(&s.mason_ok(&["provider", "stats", "--days", "7", "--json"])).unwrap();
    assert_eq!(out["days"], 7);
    let row = |n: &str| {
        out["providers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["account"] == n)
            .unwrap()
            .clone()
    };
    assert_eq!(row("other")["steps"], 2);
    assert_eq!(row("other")["tier"], "basic");
    assert_eq!(row("other")["speedTps"], 25.0);
    assert_eq!(row("prepaid")["landed"], 1);
    let text = s.mason_ok(&["provider", "stats"]);
    assert!(
        text.contains("other (claude) owner-given: tier basic, 25 tokens/s"),
        "{text}"
    );
    assert!(text.contains("measured: 2 steps"), "{text}");
    let out: Value =
        serde_json::from_str(&s.mason_ok(&["provider", "stats", "--json"])).unwrap();
    let group = |account: &str| {
        out["groups"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["account"] == account)
            .unwrap()
            .clone()
    };
    assert_eq!(group("prepaid")["project"], "scratch");
    assert_eq!(group("prepaid")["firstTestGreen"], 1);
    assert_eq!(group("other")["model"], "gpt-test");
    assert_eq!(group("other")["effort"], "default");
    assert_eq!(group("other")["tasks"], 2);
    let by = s.mason_ok(&["provider", "stats", "--by", "model", "--project", "scratch"]);
    let first = by.lines().next().unwrap_or_default();
    assert!(
        first.starts_with("scratch other gpt-test effort default: 2 tasks")
            && first.ends_with("(few tasks)"),
        "{by}"
    );
    assert_eq!(by.lines().count(), 2, "{by}");
    let none = s.mason_ok(&["provider", "stats", "--by", "model", "--project", "nope"]);
    assert!(none.contains("No developed task"), "{none}");

    // The landed task now also has a step on the second account and a red `test` outcome, both
    // written to the store. `view` reads the outcome, so the task is not first try.
    // The developing account is the newest develop run's. `at` is whole seconds and a tie goes
    // to the later attempt key ("t…" sorts after "other-…"), so this one must be strictly later.
    let landed_develop = d
        .store
        .usage_runs_of_task(t.0)
        .unwrap()
        .iter()
        .filter(|r| r.account == "prepaid" && r.step == "develop")
        .map(|r| r.at)
        .max()
        .unwrap();
    d.store
        .record_usage_run(UsageRun {
            attempt: "other-landed".into(),
            task: t.0,
            project: "scratch".into(),
            step: "develop".into(),
            account: "other".into(),
            at: now_s().max(landed_develop + 1),
            adapter: "claude".into(),
            ..Default::default()
        })
        .unwrap();
    d.store
        .record_attempt(&Attempt {
            task: t.0,
            project: "scratch".into(),
            step: "test".into(),
            outcome: "red".into(),
            reason: "a check failed".into(),
            signature: "a check failed".into(),
            retry_n: 1,
            at: now_s() * 1000,
        })
        .unwrap();
    let out: Value =
        serde_json::from_str(&s.mason_ok(&["provider", "stats", "--json"])).unwrap();
    let other = out["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["account"] == "other")
        .unwrap();
    assert_eq!(other["landed"], 1, "{other}");
    // the JSON leaves a zero count out
    assert_eq!(other["firstTry"].as_u64().unwrap_or(0), 0, "{other}");
    assert_eq!(other["redChecks"], 1, "{other}");
}
