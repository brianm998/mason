// SPDX-License-Identifier: GPL-3.0-or-later

//! #1615: a failing test that prints a fake `test x::y ... FAILED` line files one fix task,
//! naming only the real test.

use crate::support::*;
use mason_daemon::basecheck::{record_red, Seen};
use mason_testing::model::{ParserKind, Suite};
use mason_testing::parse::parse;
use mason_testing::results::Status;
use serde_json::json;

const LOG: &str = "test real::one ... FAILED\ntest real::two ... ok\n\nfailures:\n\n\
    ---- real::one stdout ----\ntest x::y ... FAILED\ntest x::y ... FAILED\n\
    test x::y ... FAILED\ntest x::y ... FAILED\nthread 'real::one' panicked\n\n\
    failures:\n    real::one\n\ntest result: FAILED. 1 passed; 1 failed\n";

#[test]
fn a_fake_failed_line_in_captured_output_files_one_task_naming_the_real_test() {
    let card = json!({
        "ask": "Should the token expire after one hour or one day?",
        "why": "The ticket does not say and the security notes are silent on it.",
        "options": [{"label": "One hour", "recommended": true}, {"label": "One day"}],
        "evidence": ["the ticket"],
        "key": "k"
    });
    let s = Scratch::new(
        "false",
        json!({"steps": {"explore": [[{"call": {"tool": "ask", "args": card}}]]}}),
    );
    let d = s.start();
    let mut suite = Suite::new("tests", "x", ParserKind::Regex);
    suite.fail_regex = Some(r"^test (.+) \.\.\. FAILED$".into());
    let failed: Vec<String> = parse(ParserKind::Regex, LOG, &suite)
        .unwrap()
        .cases
        .iter()
        .filter(|c| matches!(c.status, Status::Fail(_)))
        .map(|c| c.name.clone())
        .collect();
    assert_eq!(failed, ["real::one"]);
    assert_eq!(
        mason_core::red_base::failing_tests(LOG)
            .keys()
            .collect::<Vec<_>>(),
        ["real::one"]
    );
    let pid = d.project_id_by_name("scratch").unwrap();
    let seen = Seen {
        project: pid,
        project_name: "scratch",
        task: 0,
        step: "tests",
        base: "7d00abe88f00",
        cmd: "cargo test",
        log_tail: "tail",
        run: None,
        follows: None,
    };
    record_red(&d, "tests", &seen, &failed);
    let tasks: Vec<_> = d
        .world()
        .unwrap()
        .tasks
        .values()
        .filter(|t| t.title.contains(" fail"))
        .cloned()
        .collect();
    assert_eq!(tasks.len(), 1);
    assert!(tasks[0].title.contains("real::one"));
    assert!(!tasks[0].body.contains("x::y"));
}
