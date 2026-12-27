// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! #3979: a test executable killed beside a flaky test does not let the run close as "passed
//! only on a rerun", and a rerun that reports no result for a requested test is no pass of it.

use crate::support;
use mason_core::*;
use std::sync::Arc;
use support::*;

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
suites = ["checks"]
on_red = "develop"
max_rounds = 3
next = "land"

[step.land]
type = "landing"
category = "landing"

[suite.checks]
command = "sh checks.sh"
rerun = "sh rerun.sh {tests}"
parser = "regex"
pass_regex = '^test (.+) \.\.\. ok$'
fail_regex = '^test (.+) \.\.\. FAILED$'
min_tests = 1
level = "unit"
"#;

/// Run one task against `checks` and `rerun`, and give the feedback it was sent back with.
fn sent_back_with(checks: &str, rerun: &str) -> (Scratch, Arc<mason_daemon::Daemon>, String) {
    let commit = serde_json::json!([
        {"sh": "echo x > u.txt && git add -A && git -c user.name=t -c user.email=t@t commit -qm u"},
        {"call": {"tool": "submit_change", "args": {"summary": "u", "head": "$HEAD"}}}
    ]);
    let s = Scratch::new("false", serde_json::json!({"steps": {"develop": [commit]}}));
    s.push_files(
        &[
            (".mason/mason.toml", DEF),
            ("checks.sh", checks),
            ("rerun.sh", rerun),
        ],
        "project setup",
    );
    let d = s.start_with(|c| c.auto_retry_delays = vec![]);
    let t = file_task_as(&d, "Own", "Please do it.", true, TrustSource::Owner, false);
    let sent_back = || {
        d.store
            .read_since(0, 100_000)
            .unwrap()
            .iter()
            .any(|e| matches!(&e.event.kind, EventKind::SentBack { task, .. } if *task == t))
    };
    wait_for("the red to go back to development", 120, sent_back);
    // The feedback is on file before the send-back shows.
    let feedback = std::fs::read_to_string(d.task_dir(t).join("feedback-history.txt")).unwrap();
    assert_ne!(state_of(&d, t), State::Landed);
    (s, d, feedback)
}

#[test]
fn a_killed_binary_beside_a_flaky_test_fails_the_step_and_names_the_test() {
    let checks = r#"cat <<'EOF'
     Running tests/it/main.rs (target/debug/deps/it-1)

running 2 tests
test quick ... ok
test hung has been running for over 60 seconds
(timed out after 1500 s)
error: test failed, to rerun pass `-p a --test it` (exit status 124)
     Running unittests src/lib.rs (target/debug/deps/a-2)

running 1 test
test racy ... FAILED

test result: FAILED. 0 passed; 1 failed
error: test failed, to rerun pass `-p a --lib` (exit status 101)
EOF
exit 1
"#;
    let (_s, d, feedback) = sent_back_with(checks, "echo 'test racy ... ok'\n");
    assert!(feedback.contains("Not finished: hung"), "{feedback}");
    assert!(feedback.contains("exit status 124"), "{feedback}");
    assert!(d.store.flaky_since(0).unwrap().is_empty());
}

#[test]
fn a_rerun_that_skips_a_requested_test_is_not_a_pass() {
    let checks = "echo 'test one ... FAILED'\necho 'test two ... FAILED'\nexit 1\n";
    // Asked for both, it reports only the first.
    let (_s, d, feedback) = sent_back_with(checks, "echo 'test one ... ok'\n");
    assert!(feedback.contains("Failing: two."), "{feedback}");
    assert!(feedback.contains("passed on rerun: one."), "{feedback}");
    assert!(d.store.flaky_since(0).unwrap().is_empty());
}
