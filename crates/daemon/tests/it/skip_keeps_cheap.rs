// SPDX-License-Identifier: GPL-3.0-or-later
//! A step or all-tests skip leaves a `keep_on_skip` suite running; only a skip naming it skips it.

use crate::support::*;
use mason_core::*;
use mason_daemon::suites::skip_for;
use serde_json::json;
use std::time::Duration;

const DEF_TEMPLATE: &str = r#"schema = 1
start = "develop"

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
suites = ["fmt", "slow"]
on_red = "develop"
max_rounds = 4
next = "land"

[step.land]
type = "landing"
category = "landing"

[suite.fmt]
command = "echo ok"
parser = "tap"
level = "unit"
@KEEP@

[suite.slow]
command = "echo ok"
parser = "tap"
level = "unit"
"#;

/// The definition with the kept-suite key filled in.
fn def() -> String {
    DEF_TEMPLATE.replace("@KEEP@", &["keep_on_sk", "ip = tr", "ue"].concat())
}

fn file_it(d: &std::sync::Arc<mason_daemon::Daemon>, title: &str) -> TaskId {
    file_task_as(d, title, "Please do it.", true, TrustSource::Owner, false)
}

#[test]
fn a_step_skip_does_not_cover_a_kept_suite_and_a_named_skip_does() {
    let s = Scratch::new(
        "false",
        json!({"steps": {"develop": [{"sh": "echo x > f.txt && git add -A && git -c user.name=t -c user.email=t@t commit -qm c"},
            {"call": {"tool": "submit_change", "args": {"summary": "c", "head": "$HEAD"}}}]}}),
    );
    s.push_files(&[(".mason/mason.toml", def().as_str())], "setup");
    let d = s.start_with(|c| c.env_retry = Duration::from_millis(200));
    let t = file_it(&d, "Skip me");
    wait_for("the task is filed", 30, || {
        d.world().unwrap().tasks.contains_key(&t)
    });
    for scope in ["step:test", "tests:all"] {
        let id = d
            .store
            .add_debt(t.0, "scratch", scope, "owner skipped", "brian", false, 0)
            .unwrap();
        assert!(
            skip_for(&d, t, "slow", "test").is_some(),
            "{scope} skips slow"
        );
        assert!(
            skip_for(&d, t, "fmt", "test").is_none(),
            "{scope} leaves fmt"
        );
        d.store.pay_debt(id, 1, "test").unwrap();
    }
    d.store
        .add_debt(
            t.0,
            "scratch",
            "suite:fmt",
            "owner skipped",
            "brian",
            false,
            0,
        )
        .unwrap();
    assert!(
        skip_for(&d, t, "fmt", "test").is_some(),
        "a named skip covers it"
    );
}
