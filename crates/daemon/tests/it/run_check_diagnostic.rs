// SPDX-License-Identifier: GPL-3.0-or-later

//! #2074: `run_check` with `suite` and `tests` runs one suite of the test step, whatever its
//! level, as a diagnostic: it answers with the suite's output and is never a green. The test step
//! after it still runs that suite. No assertion here is about time.

use crate::support;
use mason_core::*;
use mason_daemon::http::render_logs;
use serde_json::{json, Value};
use support::*;

const DEF: &str = r#"schema = 1
start = "develop"

[resource.compile]
count = 1

[resource.test-suite]
count = 1

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
uses = { compile = 1, test-suite = 1 }
suites = ["fast", "slow", "norerun"]
on_red = "develop"
max_rounds = 2
next = "land"

[step.land]
type = "landing"
category = "landing"

[suite.fast]
command = "echo RAN-FAST; printf '1..1\\nok 1\\n'"
dev_command = "echo RAN-FAST-DEV {tests_for_change}; printf '1..1\\nok 1\\n'"
parser = "tap"
min_tests = 1
level = "unit"

[suite.slow]
command = "echo RAN-SLOW-WHOLE; printf '1..1\\nok 1\\n'"
rerun = "echo RAN-SLOW-FILTERED {tests}; echo DIAG-PRINT-LINE; printf '1..1\\nok 1\\n'"
parser = "tap"
min_tests = 1
level = "gpu"

[suite.norerun]
command = "echo RAN-NORERUN; printf '1..1\\nok 1\\n'"
parser = "tap"
min_tests = 1
level = "gpu"

[binding.unit]
when = ["development", "test_step"]

[binding.gpu]
when = ["test_step"]

[impact]
"**" = ["fast", "slow", "norerun"]
"#;

fn run(def: &str, calls: &[Value]) -> String {
    let mut turns = vec![
        json!({"sh": "echo '// x' >> a.txt && git add -A && git -c user.name=t -c user.email=t@t commit -qm change"}),
    ];
    for c in calls {
        turns.push(json!({"call": {"tool": "run_check", "args": c}}));
    }
    turns.push(
        json!({"call": {"tool": "submit_change", "args": {"summary": "change", "head": "$HEAD"}}}),
    );
    let s = Scratch::new(
        "false",
        json!({"steps": {"develop": vec![Value::Array(turns)]}}),
    );
    s.push_files(
        &[(".mason/mason.toml", def), ("a.txt", "a\n")],
        "project setup",
    );
    let d = s.start();
    let t = file_task_as(&d, "Diag", "Please do it.", true, TrustSource::Owner, false);
    wait_state(&d, t, State::Landed, 120);
    render_logs(&d, t.0)
}

#[test]
fn a_diagnostic_run_of_a_suite_above_development_runs_it_filtered_and_returns_its_output() {
    let logs = run(
        DEF,
        &[json!({"name": "tests", "suite": "slow", "tests": ["X"]})],
    );
    assert!(logs.contains("RAN-SLOW-FILTERED 'X'"), "{logs}");
    assert!(logs.contains("DIAG-PRINT-LINE"), "{logs}");
    assert!(logs.contains("Diagnostic run"), "{logs}");
    assert!(!logs.contains("RAN-FAST-DEV"), "{logs}");
    // The test step after it still schedules the suite, whole.
    assert!(logs.contains("RAN-SLOW-WHOLE"), "{logs}");
}

#[test]
fn a_diagnostic_run_without_filters_or_of_an_unknown_suite_is_refused() {
    let logs = run(
        DEF,
        &[
            json!({"name": "tests", "suite": "slow"}),
            json!({"name": "tests", "suite": "bogus", "tests": ["X"]}),
            json!({"name": "tests", "suite": "norerun", "tests": ["X"]}),
        ],
    );
    assert!(logs.contains("needs `tests`"), "{logs}");
    assert!(logs.contains("Valid suites: fast, slow, norerun"), "{logs}");
    assert!(logs.contains("no way to run named tests"), "{logs}");
    assert!(!logs.contains("RAN-SLOW-FILTERED"), "{logs}");
}
