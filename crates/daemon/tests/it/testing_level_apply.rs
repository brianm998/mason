// SPDX-License-Identifier: GPL-3.0-or-later

//! #3303: the test step and the landing batch obey a task's testing level. The batch runs the
//! widest effective level of its members, a `none` or `smoke` task owes the full test as a debt,
//! and the step says the effective level and why. No timing assertions.

use crate::support::*;
use mason_core::testing_level::{Testing, TestingLevel as L};
use mason_daemon::scope::{member_levels, step_line, wants_for, widest_level, Wants};
use mason_daemon::Daemon;
use serde_json::{json, Value};
use std::sync::Arc;

fn filed(level: L) -> Testing {
    Testing {
        level,
        exact: false,
        filed: true,
    }
}

fn started() -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let d = s.start();
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    (s, d)
}

fn call(d: &Arc<Daemon>, method: &str, path: String, body: Value) -> (u16, Value) {
    let d = d.clone();
    let method = method.to_string();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move {
            use tower::ServiceExt;
            let req = axum::http::Request::builder()
                .method(method.as_str())
                .uri(path)
                .header("content-type", "application/json")
                .body(axum::body::Body::from(body.to_string()))
                .unwrap();
            let resp = mason_daemon::http::api_router(d).oneshot(req).await.unwrap();
            let status = resp.status().as_u16();
            let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
                .await
                .unwrap();
            (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
        })
}

fn add(d: &Arc<Daemon>, title: &str, extra: Value) -> u64 {
    let mut b = json!({"project": "scratch", "title": title, "body": "x", "proposed": true});
    for (k, v) in extra.as_object().unwrap() {
        b[k] = v.clone();
    }
    let (c, a) = call(d, "POST", "/tasks".into(), b);
    assert_eq!(c, 200, "{a}");
    a["task"].as_u64().unwrap()
}

#[test]
fn batch_runs_the_widest_member_level() {
    let w = Wants::default();
    let level = |m: &[Testing]| widest_level(m, &w).map(|e| e.level);
    // Nobody filed a level: selected as always.
    assert_eq!(level(&[Testing::default(), Testing::default()]), None);
    assert_eq!(level(&[filed(L::None), filed(L::Smoke)]), Some(L::Smoke));
    // A member that filed nothing counts as medium and holds the batch there.
    assert_eq!(level(&[filed(L::Smoke), Testing::default()]), Some(L::Medium));
    assert_eq!(level(&[filed(L::Smoke), filed(L::Full)]), Some(L::Full));
    // The union change widens every filed member, never narrows one.
    let wide = Wants {
        c0: Some("crates/core/src/a.rs".into()),
        whole: None,
    };
    let each: Vec<L> = member_levels(&[filed(L::None), filed(L::Full), Testing::default()], &wide)
        .iter()
        .map(|e| e.level)
        .collect();
    assert_eq!(each, vec![L::Medium, L::Full, L::Medium]);
}

#[test]
fn a_smoke_task_records_a_debt_for_the_full_test() {
    let (_s, d) = started();
    let smoke = add(&d, "S", json!({"testing": "smoke"}));
    let medium = add(&d, "M", json!({}));
    let id = mason_daemon::suites::ensure_level_debt(&d, mason_core::TaskId(smoke), L::Smoke, None)
        .expect("a debt");
    let open = d.store.debts(Some(smoke), true).unwrap();
    assert_eq!(open.len(), 1, "{open:?}");
    assert_eq!(open[0].id, id);
    assert_eq!(open[0].scope, mason_daemon::suites::LEVEL_TESTS);
    assert!(open[0].reason.contains("smoke"), "{}", open[0].reason);
    // Once only, and a medium task owes nothing.
    assert_eq!(
        mason_daemon::suites::ensure_level_debt(&d, mason_core::TaskId(smoke), L::Smoke, None),
        Some(id)
    );
    assert_eq!(d.store.debts(Some(smoke), true).unwrap().len(), 1);
    assert!(d.store.debts(Some(medium), true).unwrap().is_empty());
    // An override below what the selector wanted is a forced narrowing, in the debt's reason.
    let forced = add(&d, "F", json!({"testing": "none", "testing_override": true}));
    mason_daemon::suites::ensure_level_debt(
        &d,
        mason_core::TaskId(forced),
        L::None,
        Some("full wanted, `Cargo.toml` is a manifest or build script"),
    )
    .unwrap();
    let r = &d.store.debts(Some(forced), true).unwrap()[0].reason;
    assert!(r.contains("forced narrowing"), "{r}");
}

#[test]
fn step_summary_names_the_effective_level_and_why() {
    let (s, d) = started();
    let t = add(&d, "S", json!({"testing": "smoke"}));
    let req = Testing::from_overrides(&d.store.task_overrides(t).unwrap());
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join(".mason")).unwrap();
    std::fs::write(
        dir.path().join(".mason/tiers.toml"),
        "[[rule]]\ntier = \"C0\"\npaths = [\"crates/landing/src/**\"]\nreason = \"landing\"\n",
    )
    .unwrap();
    let paths = vec!["crates/landing/src/lib.rs".to_string()];
    let line = step_line(req, &wants_for(dir.path(), &paths)).unwrap();
    assert_eq!(
        line,
        "testing level: filed smoke, widened to medium: C0 code in crates/landing/src/lib.rs"
    );
    // The task says it too, once the step wrote it; a task that filed none says nothing.
    let tdir = d.cfg.task_dir(t);
    std::fs::create_dir_all(&tdir).unwrap();
    std::fs::write(tdir.join(mason_daemon::suites::LEVEL_FILE), &line).unwrap();
    let (c, v) = call(&d, "GET", format!("/tasks/{t}"), json!(null));
    assert_eq!(c, 200, "{v}");
    assert_eq!(v["testing"]["effective"], line.as_str());
    let plain = add(&d, "P", json!({}));
    let none = Testing::from_overrides(&d.store.task_overrides(plain).unwrap());
    assert_eq!(step_line(none, &wants_for(dir.path(), &paths)), None);
    drop(s);
}
