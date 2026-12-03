// SPDX-License-Identifier: GPL-3.0-or-later

//! #1587: a test step records each suite's phases, in order, for `task show`.

use crate::support::*;
use mason_core::*;
use serde_json::json;
use std::time::Duration;

const DEF: &str = r#"schema = 1
start = "develop"

[resource.compile]
count = 1

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
suites = ["one", "two"]
on_red = "develop"
max_rounds = 4
next = "land"

[step.land]
type = "landing"
category = "landing"

[suite.one]
command = "sh suite.sh one"
parser = "tap"
min_tests = 1
level = "unit"

[suite.two]
command = "sh suite.sh two"
parser = "tap"
min_tests = 1
level = "unit"
"#;

const SUITE: &str = "#!/bin/sh\necho 1..1\necho \"ok 1 - $1\"\n";

#[test]
fn a_test_step_with_two_suites_records_each_suites_run_in_order() {
    let s = Scratch::new(
        "false",
        json!({"steps": {"develop": [[
            {"sh": "echo hi > hi.txt && git add -A && git -c user.name=t -c user.email=t@t commit -qm hi"},
            {"call": {"tool": "submit_change", "args": {"summary": "hi", "head": "$HEAD"}}}
        ]]}}),
    );
    s.push_files(
        &[(".mason/mason.toml", DEF), ("suite.sh", SUITE)],
        "project setup",
    );
    let d = s.start_with(|c| c.env_retry = Duration::from_millis(200));
    let t = file_task_as(
        &d,
        "Two suites",
        "Please do it.",
        true,
        TrustSource::Owner,
        false,
    );
    wait_state(&d, t, State::Landed, 90);
    let rows = d.store.step_phases(t.0).unwrap();
    for suite in ["one", "two"] {
        let runs: Vec<_> = rows
            .iter()
            .filter(|r| r.suite == suite && r.phase == "run")
            .collect();
        assert_eq!(runs.len(), 1, "{suite}: {rows:?}");
        assert!(runs[0].end_ms >= runs[0].start_ms, "{rows:?}");
        // A local suite of one shard has no runner counts.
        assert_eq!((runs[0].granted, runs[0].wanted), (None, None), "{rows:?}");
    }
    // The rows come back in start order, whatever the suites' names.
    assert!(
        rows.windows(2).all(|w| w[0].start_ms <= w[1].start_ms),
        "{rows:?}"
    );
}
