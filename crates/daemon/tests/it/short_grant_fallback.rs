// SPDX-License-Identifier: GPL-3.0-or-later

//! A task's test step granted too few runner units runs the suite here (`fallback = "local"`).
//! While it waits for this machine's slot it holds no runner unit, and once its step run is
//! restarted it asks for nothing any more. Real daemon and broker; nothing is pushed, so the
//! fake GitHub only has to be there. No duration is asserted.

use crate::support::*;
use mason_core::*;
use mason_daemon::sched::Lease;
use mason_daemon::Daemon;
use mason_scheduler::{Needs, Rank};
use serde_json::{json, Value};
use std::sync::Arc;

const DEF: &str = r#"schema = 1
start = "develop"

[resource.test-suite]
count = 1

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
suites = ["checks", "after"]
uses = { test-suite = 1 }
on_red = "develop"
max_rounds = 4
next = "land"

[step.land]
type = "landing"
category = "landing"

[suite.checks]
command = "sh checks.sh"
shard_command = "sh checks.sh {shard}"
shards = 4
parser = "tap"
min_tests = 1
level = "unit"

# A step with a suite that builds takes a lease for each suite, flexible for the sharded one.
[suite.after]
build = "true"
command = "sh checks.sh"
parser = "tap"
min_tests = 1
level = "unit"
"#;

const LOCAL_WAIT: &str = "(no GitHub runner, run here)";

fn hold(d: &Arc<Daemon>, task: u64, needs: Needs) -> Lease {
    d.broker
        .acquire(
            TaskId(task),
            "other",
            Rank::new(false, 1, 0, task, task, false),
            needs,
            &|| true,
            &mut |_| {},
        )
        .expect("a lease")
}

/// The labels of the requests for this machine's slots that fallback runs have in the line.
fn local_waits(d: &Daemon) -> Vec<String> {
    d.broker.snapshot()["waiting"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|w| w["label"].as_str())
        .filter(|l| l.contains(LOCAL_WAIT))
        .map(str::to_string)
        .collect()
}

/// A task in its test step that was granted one runner unit of the four its suite is split into,
/// and now waits for the `test-suite` slot the second lease holds. The first lease holds one of
/// the two runner units work may have (the third is kept for landing).
fn waiting_here() -> (Scratch, Arc<Daemon>, TaskId, Lease, Lease) {
    std::env::set_var("MASON_SHORT_GRANT_TOKEN", "x");
    let s = Scratch::new(
        "true",
        json!({"steps": {"develop": [[
            {"sh": "echo hello > hello.txt && git add -A && git -c user.name=t -c user.email=t@t commit -qm hello"},
            {"call": {"tool": "submit_change", "args": {"summary": "hello", "head": "$HEAD"}}}
        ]]}}),
    );
    // `spill_after` is far off: how slowly GitHub picked up runs is remembered for the whole
    // process, and another test's slow pickups must not place this run here from the start.
    let (url, _, _server) = crate::landing::silent_github();
    s.write_project(
        "scratch",
        "true",
        &format!(
            "[remote_runs]\nkind = \"github-actions\"\napi = \"{url}\"\nrepo = \"o/r\"\n\
             token = \"env:MASON_SHORT_GRANT_TOKEN\"\nruns_on = \"macos-latest\"\n\
             fallback = \"local\"\nspill_after = 86400\n"
        ),
    );
    s.push_files(
        &[
            (".mason/mason.toml", DEF),
            ("checks.sh", "echo 1..1\necho 'ok 1 - a'\n"),
        ],
        "setup",
    );
    std::fs::write(
        s.config_dir.join("remote.toml"),
        "mode = \"favor-remote\"\n",
    )
    .unwrap();
    let d = s.start();
    d.broker.set_limit("gha", 3).unwrap();
    d.broker.set_limit("gha-macos", 3).unwrap();
    d.broker.declare("test-suite", 1);
    d.broker.set_limit("test-suite", 1).unwrap();
    let runner = hold(&d, 901, Needs::of(&[("gha", 1)]));
    let slot = hold(&d, 902, Needs::of(&[("test-suite", 1)]));
    let t = file_task_as(
        &d,
        "Add hello",
        "Please do it.",
        true,
        TrustSource::Owner,
        false,
    );
    wait_for("the fallback run to queue for this machine", 120, || {
        !local_waits(&d).is_empty()
    });
    (s, d, t, runner, slot)
}

fn cancel(d: &Arc<Daemon>, t: TaskId) {
    d.emit(EventKind::Canceled {
        task: t,
        delete_branch: false,
    })
    .unwrap();
    wait_for("the canceled task's run to leave the line", 60, || {
        local_waits(d).is_empty()
    });
}

#[test]
fn a_run_given_too_few_runners_holds_none_while_it_waits_for_this_machine() {
    let (_s, d, t, _runner, _slot) = waiting_here();
    // Only the other holder's units are counted, in the pool and in the share work may have.
    assert_eq!(
        (
            d.broker.used("gha"),
            d.broker.used("gha-work"),
            d.broker.used("gha-macos")
        ),
        (1, 1, 0),
        "{}",
        d.broker.snapshot()["holders"]
    );
    cancel(&d, t);
}

#[test]
fn a_restarted_test_step_withdraws_the_old_runs_request_for_this_machine() {
    let (_s, d, t, _runner, _slot) = waiting_here();
    let old = local_waits(&d);
    assert_eq!(old.len(), 1, "{old:?}");
    let (code, body) = retry(&d, t);
    assert_eq!(code, 200, "{body}");
    wait_for("the old run's request to leave the line", 120, || {
        !local_waits(&d).contains(&old[0])
    });
    // The run that replaced it comes here the same way.
    wait_for("the new run's request to be in the line", 120, || {
        local_waits(&d).len() == 1
    });
    cancel(&d, t);
}

/// `mason task retry <t> --from test --restart`.
fn retry(d: &Arc<Daemon>, t: TaskId) -> (u16, Value) {
    let who = d.cfg.owner_names[0].clone();
    let d = d.clone();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move {
            use tower::ServiceExt;
            let req = axum::http::Request::builder()
                .method("POST")
                .uri(format!("/tasks/{}/retry", t.0))
                .header("content-type", "application/json")
                .header("x-mason-as", who)
                .body(axum::body::Body::from(
                    json!({"to": "test", "restart": true}).to_string(),
                ))
                .unwrap();
            let resp = mason_daemon::http::api_router(d)
                .oneshot(req)
                .await
                .unwrap();
            let status = resp.status().as_u16();
            let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
                .await
                .unwrap();
            (
                status,
                serde_json::from_slice(&bytes).unwrap_or(Value::Null),
            )
        })
}
