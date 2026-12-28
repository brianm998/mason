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
    let script =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/nextest-run.py");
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
    let case = |n: &str| {
        r.cases
            .iter()
            .find(|c| c.name == n)
            .unwrap_or_else(|| panic!("{n}: {out}"))
    };
    assert_eq!(case("suites::a::passes").status, Status::Pass);
    assert_eq!(case("suites::a::passes").ms, Some(12));
    assert!(matches!(case("landing::goes_red").status, Status::Fail(_)));
    assert_eq!(case("landing::goes_red").ms, Some(1500));
    assert_eq!(case("codec::slow_one").ms, Some(12250));
    assert!(
        out.contains("stdout of the failing test"),
        "other lines pass through: {out}"
    );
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
    assert!(
        out.contains("test-shard: timed out: hang::forever"),
        "{out}"
    );
    let r = mason_testing::parse::parse(ParserKind::Regex, &out, &suite()).unwrap();
    let hung = r
        .cases
        .iter()
        .find(|c| c.name == "hang::forever")
        .expect(&out);
    assert!(
        matches!(hung.status, Status::Fail(_)),
        "a killed test is red: {out}"
    );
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
    let status = |n: &str| {
        r.cases
            .iter()
            .find(|c| c.name == n)
            .expect(&out)
            .status
            .clone()
    };
    assert!(matches!(status("suites::x::flaky"), Status::Fail(_)));
    assert_eq!(status("suites::x::steady"), Status::Pass);
    // Both attempts failing is red, and carries no mark.
    assert!(
        matches!(status("suites::x::broken"), Status::Fail(_)),
        "{out}"
    );
    assert_eq!(
        out.matches("suites::x::broken ... FAILED").count(),
        1,
        "{out}"
    );
}

/// The lines cargo-nextest 0.9.100 printed for a probe crate on a Mac: after `TRY n` a timeout is
/// `TMT` and an abort `ABRT`, and the summary repeats the red ones.
const REAL_RETRIES: &str = "
  TRY 1 ABRT [   0.006s] nxprobe tests::aborts
   RETRY 2/2 [         ] nxprobe tests::aborts
  TRY 2 ABRT [   0.006s] nxprobe tests::aborts
        LEAK [   0.108s] nxprobe tests::leaks
  TRY 1 SLOW [>  2.000s] nxprobe tests::hangs
TRY 1 TRMNTG [>  4.000s] nxprobe tests::hangs
   TRY 1 TMT [   4.006s] nxprobe tests::hangs
   RETRY 2/2 [         ] nxprobe tests::hangs
  TRY 2 SLOW [>  2.000s] nxprobe tests::hangs
TRY 2 TRMNTG [>  4.000s] nxprobe tests::hangs
   TRY 2 TMT [   4.007s] nxprobe tests::hangs
     Summary [   8.015s] 3 tests run: 1 passed (1 leaky), 1 failed, 1 timed out, 0 skipped
  TRY 2 ABRT [   0.006s] nxprobe tests::aborts
   TRY 2 TMT [   4.007s] nxprobe tests::hangs
";

#[test]
fn a_test_that_hangs_or_aborts_on_every_attempt_is_a_named_red() {
    let out = convert(REAL_RETRIES);
    let r = mason_testing::parse::parse(ParserKind::Regex, &out, &suite()).unwrap();
    let status = |n: &str| {
        r.cases
            .iter()
            .find(|c| c.name == n)
            .expect(&out)
            .status
            .clone()
    };
    assert!(matches!(status("tests::aborts"), Status::Fail(_)), "{out}");
    assert!(matches!(status("tests::hangs"), Status::Fail(_)), "{out}");
    assert_eq!(status("tests::leaks"), Status::Pass, "{out}");
    assert_eq!(out.matches("tests::hangs ... FAILED").count(), 1, "{out}");
    assert_eq!(out.matches("tests::aborts ... FAILED").count(), 1, "{out}");
    assert!(out.contains("test-shard: timed out: tests::hangs"), "{out}");
    assert!(still_running(&out).is_empty(), "{out}");
    // Reported as soon as the last attempt ends, so a run cut before its summary still names it.
    assert!(
        out.find("tests::hangs ... FAILED") < out.find("Summary ["),
        "{out}"
    );
}

#[test]
fn a_hang_that_passes_on_its_retry_is_flaky() {
    let out = convert(
        "TRY 1 TMT [   4.006s] nxprobe tests::once\n\
         RETRY 2/2 [         ] nxprobe tests::once\n\
         TRY 2 PASS [   0.010s] nxprobe tests::once\n",
    );
    let (passed, failed) = in_place_marks(&out);
    assert_eq!(passed, vec!["tests::once".to_string()], "{out}");
    assert!(failed.is_empty(), "{out}");
}

#[test]
fn every_status_that_is_not_a_pass_is_red() {
    for kind in [
        "FAIL",
        "FAIL + LEAK",
        "LEAK-FAIL",
        "XFAIL",
        "TIMEOUT",
        "SIGSEGV",
        "ABORT",
        "ABORT SIG 10",
        "NEWWORD",
        "TRY 2 SEGV",
        "TRY 2 SIG 10",
        "TRY 2 LKFAIL",
        "TRY 2 XFAIL",
        "TRY 2 NEWWORD",
    ] {
        let out = convert(&format!("{kind:>12} [   0.100s] mason-daemon::it a::b\n"));
        assert!(
            out.contains("test a::b ... FAILED <0.100s>"),
            "{kind}: {out}"
        );
    }
}

#[test]
fn a_red_keeps_its_name_when_another_binary_passed_a_test_of_that_name() {
    let out = convert(
        "        PASS [   0.010s] mason-core tests::round_trip\n\
         \x20       FAIL [   0.020s] mason-store tests::round_trip\n",
    );
    assert!(
        out.contains("test tests::round_trip ... ok <0.010s>"),
        "{out}"
    );
    assert!(
        out.contains("test tests::round_trip ... FAILED <0.020s>"),
        "{out}"
    );
}
