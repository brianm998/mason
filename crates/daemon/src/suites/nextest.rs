// SPDX-License-Identifier: GPL-3.0-or-later

//! The cargo-workspace suite runs under cargo-nextest (#3347, decision 3137). nextest's status
//! lines are turned into libtest's by `scripts/nextest-run.py --convert`; these tests feed that
//! filter lines in nextest's format and read its output with the suite's own regex parser and the
//! daemon's own readers of a run's text. Neither cargo nor nextest runs here; nothing is timed.

use super::judge::still_running;
use super::run::in_place_marks;
use mason_testing::{ParserKind, Status, Suite};
use std::io::Write;
use std::process::{Command, Stdio};

fn convert(input: &str) -> String {
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/nextest-run.py");
    let mut child = Command::new("python3")
        .arg("-I")
        .arg(script)
        .arg("--convert")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("python3 runs");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    String::from_utf8(out.stdout).unwrap()
}

/// The suite as `.mason/mason.toml` declares it: the regex parser over libtest's lines.
fn suite() -> Suite {
    let mut s = Suite::new("cargo-workspace", "x", ParserKind::Regex);
    s.pass_regex = Some(r"^test (.+) \.\.\. ok(?: <[0-9.]+s>)?$".into());
    s.fail_regex = Some(r"^test (.+) \.\.\. FAILED(?: <[0-9.]+s>)?$".into());
    s
}

#[test]
fn nextest_json_lines_parse_to_pass_fail_and_time() {
    let out = convert(
        "        PASS [   0.012s] mason-daemon suites::a::passes\n\
         \x20       FAIL [   1.500s] mason-daemon::it landing::goes_red\n\
         ------- stdout of the failing test\n\
         \x20       PASS [  12.250s] mason-core codec::slow_one\n",
    );
    let r = mason_testing::parse::parse(ParserKind::Regex, &out, &suite()).unwrap();
    let case = |n: &str| r.cases.iter().find(|c| c.name == n).unwrap_or_else(|| panic!("{n}: {out}"));
    assert_eq!(case("suites::a::passes").status, Status::Pass);
    assert_eq!(case("suites::a::passes").ms, Some(12));
    assert!(matches!(case("landing::goes_red").status, Status::Fail(_)));
    assert_eq!(case("landing::goes_red").ms, Some(1500));
    assert_eq!(case("codec::slow_one").ms, Some(12250));
    assert!(out.contains("stdout of the failing test"), "other lines pass through: {out}");
}

#[test]
fn a_test_killed_by_terminate_after_is_a_timeout_not_a_hang() {
    let out = convert(
        "        SLOW [>  60.000s] mason-daemon::it hang::forever\n\
         \x20       SLOW [> 120.000s] mason-daemon::it hang::forever\n\
         \x20   TIMEOUT [ 300.010s] mason-daemon::it hang::forever\n\
         \x20       PASS [   0.100s] mason-daemon::it other::fine\n",
    );
    // The test has a result, so the run is not one that was killed with it still running.
    assert!(still_running(&out).is_empty(), "{out}");
    assert!(out.contains("test-shard: timed out: hang::forever"), "{out}");
    let r = mason_testing::parse::parse(ParserKind::Regex, &out, &suite()).unwrap();
    let hung = r.cases.iter().find(|c| c.name == "hang::forever").expect(&out);
    assert!(matches!(hung.status, Status::Fail(_)), "a killed test is red: {out}");
    assert_eq!(hung.ms, Some(300010));
    // The same test with no result line is what a killed *run* leaves behind.
    let cut = convert("        SLOW [>  60.000s] mason-daemon::it hang::forever\n");
    assert_eq!(still_running(&cut), vec!["hang::forever".to_string()]);
}

#[test]
fn pass_on_retry_is_recorded_flaky() {
    let out = convert(
        "    TRY 1 FAIL [   0.400s] mason-daemon suites::x::flaky\n\
         \x20   TRY 2 PASS [   0.300s] mason-daemon suites::x::flaky\n\
         \x20       PASS [   0.010s] mason-daemon suites::x::steady\n\
         \x20   TRY 1 FAIL [   0.200s] mason-daemon suites::x::broken\n\
         \x20   TRY 2 FAIL [   0.200s] mason-daemon suites::x::broken\n",
    );
    // The daemon reads a failed line plus the in-place mark as a flaky pass.
    let (passed, failed) = in_place_marks(&out);
    assert_eq!(passed, vec!["suites::x::flaky".to_string()], "{out}");
    assert!(failed.is_empty(), "{out}");
    let r = mason_testing::parse::parse(ParserKind::Regex, &out, &suite()).unwrap();
    let status = |n: &str| r.cases.iter().find(|c| c.name == n).expect(&out).status.clone();
    assert!(matches!(status("suites::x::flaky"), Status::Fail(_)));
    assert_eq!(status("suites::x::steady"), Status::Pass);
    // Both attempts failing is red, and carries no mark.
    assert!(matches!(status("suites::x::broken"), Status::Fail(_)), "{out}");
    assert_eq!(out.matches("suites::x::broken ... FAILED").count(), 1, "{out}");
}
