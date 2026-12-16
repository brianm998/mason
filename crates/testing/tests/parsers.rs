// SPDX-License-Identifier: GPL-3.0-or-later

//! A fixture for every parser, including a vacuous pass for each, and the
//! verdict each one produces.

use mason_testing::parse::parse;
use mason_testing::verdict::{judge, Verdict};
use mason_testing::{ParserKind, Suite};

fn fixture(dir: &str, file: &str) -> String {
    std::fs::read_to_string(format!(
        "{}/tests/fixtures/{dir}/{file}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap_or_else(|e| panic!("{dir}/{file}: {e}"))
}

fn suite(kind: ParserKind) -> Suite {
    let mut s = Suite::new("s", "x", kind);
    if kind == ParserKind::Regex {
        s.pass_regex = Some(r"^\[ok\] (\S+)".into());
        s.fail_regex = Some(r"^\[FAIL\] ([^:]+)".into());
    }
    s
}

struct Row {
    kind: ParserKind,
    dir: &'static str,
    ext: &'static str,
    /// executed, passed, skipped in the green fixture
    green: [usize; 3],
    failing: &'static [&'static str],
}

const TABLE: &[Row] = &[
    Row {
        kind: ParserKind::Junit,
        dir: "junit",
        ext: "xml",
        green: [2, 2, 1],
        failing: &["calc.Adder.divides", "calc.Adder.parses"],
    },
    Row {
        kind: ParserKind::Tap,
        dir: "tap",
        ext: "tap",
        green: [2, 2, 1],
        failing: &["subtracts"],
    },
    Row {
        kind: ParserKind::Xctest,
        dir: "xctest",
        ext: "txt",
        green: [2, 2, 1],
        failing: &["-[CalcTests.CalcTests testSub]"],
    },
    Row {
        kind: ParserKind::SwiftTesting,
        dir: "swift-testing",
        ext: "txt",
        green: [2, 2, 0],
        failing: &["divide()"],
    },
    Row {
        kind: ParserKind::Nextest,
        dir: "nextest",
        ext: "txt",
        green: [2, 2, 1],
        failing: &["mason-core ids::tests::timestamps"],
    },
    Row {
        kind: ParserKind::Pytest,
        dir: "pytest",
        ext: "txt",
        green: [2, 2, 1],
        failing: &[
            "tests/test_calc.py::test_div",
            "tests/test_calc.py::test_parse",
        ],
    },
    Row {
        kind: ParserKind::Gradle,
        dir: "gradle",
        ext: "txt",
        green: [2, 2, 1],
        failing: &["com.example.CalcTest > divides()"],
    },
    Row {
        kind: ParserKind::Playwright,
        dir: "playwright",
        ext: "json",
        green: [2, 2, 1],
        failing: &["login.spec.ts > signs out"],
    },
    Row {
        kind: ParserKind::Cucumber,
        dir: "cucumber",
        ext: "json",
        green: [1, 1, 1],
        failing: &["Login > bad password", "Login > undefined step"],
    },
    Row {
        kind: ParserKind::Regex,
        dir: "regex",
        ext: "txt",
        green: [2, 2, 0],
        failing: &["checks/beta"],
    },
];

#[test]
fn every_parser_reads_its_green_fixture() {
    for r in TABLE {
        let res = parse(
            r.kind,
            &fixture(r.dir, &format!("green.{}", r.ext)),
            &suite(r.kind),
        )
        .unwrap();
        assert_eq!(
            [res.executed(), res.passed(), res.skipped()],
            r.green,
            "{} green: {:?}",
            r.kind.name(),
            res.cases
        );
        assert!(res.failures().is_empty(), "{}", r.kind.name());
        assert_eq!(
            judge(&res, r.green[0] as u32, Some(0)),
            Verdict::Green,
            "{} is green with proof",
            r.kind.name()
        );
    }
}

#[test]
fn every_parser_reads_its_red_fixture() {
    for r in TABLE {
        let res = parse(
            r.kind,
            &fixture(r.dir, &format!("red.{}", r.ext)),
            &suite(r.kind),
        )
        .unwrap();
        let mut got = res.failed_names();
        got.sort();
        let mut want: Vec<String> = r.failing.iter().map(|s| s.to_string()).collect();
        want.sort();
        assert_eq!(got, want, "{} red: {:?}", r.kind.name(), res.cases);
        assert!(
            matches!(judge(&res, 1, Some(1)), Verdict::Red { .. }),
            "{}",
            r.kind.name()
        );
    }
}

#[test]
fn every_parser_has_a_vacuous_pass_and_it_is_red() {
    for r in TABLE {
        let res = parse(
            r.kind,
            &fixture(r.dir, &format!("vacuous.{}", r.ext)),
            &suite(r.kind),
        )
        .unwrap();
        assert_eq!(
            res.executed(),
            0,
            "{} vacuous: {:?}",
            r.kind.name(),
            res.cases
        );
        // The tool exited 0 and nothing failed, and it is still not green.
        assert!(
            matches!(
                judge(&res, 1, Some(0)),
                Verdict::Vacuous { executed: 0, .. }
            ),
            "{}",
            r.kind.name()
        );
        // Even with a minimum of zero, at least one test must run.
        assert!(
            matches!(judge(&res, 0, Some(0)), Verdict::Vacuous { .. }),
            "{}",
            r.kind.name()
        );
    }
}

#[test]
fn the_table_covers_every_parser() {
    for k in ParserKind::ALL {
        assert!(
            TABLE.iter().any(|r| r.kind == k),
            "{} has no fixtures",
            k.name()
        );
    }
}

#[test]
fn junit_reads_attribute_quirks() {
    let s = suite(ParserKind::Junit);
    let r = parse(
        ParserKind::Junit,
        "<testsuite><testcase name='single quoted' classname='c'/><testcase name=\"x\" id=\"1\" classname=\"a\" timename=\"no\"></testcase><testcases/></testsuite>",
        &s,
    )
    .unwrap();
    assert_eq!(r.names(), vec!["c.single quoted", "a.x"]);
}

#[test]
fn structured_formats_that_are_not_what_they_claim_are_errors_not_vacuous() {
    for k in [ParserKind::Playwright, ParserKind::Cucumber] {
        assert!(
            parse(k, "this is not json", &suite(k)).is_err(),
            "{}",
            k.name()
        );
    }
    let mut bad = Suite::new("s", "x", ParserKind::Regex);
    assert!(parse(ParserKind::Regex, "x", &bad).is_err(), "no patterns");
    bad.pass_regex = Some("(".into());
    assert!(parse(ParserKind::Regex, "x", &bad).is_err(), "bad pattern");
}

#[test]
fn a_nextest_retry_is_one_case_and_the_failure_wins() {
    let r = parse(
        ParserKind::Nextest,
        "        PASS [ 0.1s] a b\n        FAIL [ 0.1s] a b\n        PASS [ 0.1s] c d\n",
        &suite(ParserKind::Nextest),
    )
    .unwrap();
    assert_eq!(r.executed(), 2);
    assert_eq!(r.failed_names(), vec!["a b"]);
}

#[test]
fn xctest_reads_what_xcodebuild_prints_for_an_app_hosted_bundle() {
    // Xcode 16 on, a test bundle hosted in an app is reported as `Test case '…' passed on
    // '<destination>' (…)`, with a lower-case "case" (this is DiskFree's real output).
    let r = parse(
        ParserKind::Xctest,
        &fixture("xctest", "hosted.txt"),
        &suite(ParserKind::Xctest),
    )
    .unwrap();
    assert_eq!(
        [r.executed(), r.passed(), r.skipped()],
        [3, 2, 1],
        "{:?}",
        r.cases
    );
    assert_eq!(r.failed_names(), vec!["AppTests/divides()"]);
    assert!(r.names().contains(&"LegacyTests.testAdd()".to_string()));
}

// s778: the clippy suite prints warnings, then one `test clippy_clean` line; the regex parser reads
// only that line, so a clean run passes and one with warnings fails.
fn clippy_suite() -> Suite {
    let mut s = Suite::new("clippy", "x", ParserKind::Regex);
    s.pass_regex = Some(r"^test (.+) \.\.\. ok$".into());
    s.fail_regex = Some(r"^test (.+) \.\.\. FAILED$".into());
    s
}

#[test]
fn the_clippy_suite_output_is_one_pass_or_one_named_failure() {
    let s = clippy_suite();
    let clean = parse(ParserKind::Regex, "test clippy_clean ... ok\n", &s).unwrap();
    assert_eq!((clean.executed(), clean.passed()), (1, 1));
    let warned = "warning: unused import: `std::fmt`\n --> src/a.rs:1:5\nerror: could not compile `a`\ntest clippy_clean ... FAILED\n";
    let r = parse(ParserKind::Regex, warned, &s).unwrap();
    assert_eq!((r.executed(), r.passed()), (1, 0));
}

#[test]
fn credit_regex_lines_become_credited_cases_and_plain_passes_stay_passes() {
    let mut s = Suite::new("s", "x", ParserKind::Regex);
    s.pass_regex = Some(r"^PASS (.+)$".into());
    s.credit_regex = Some(r"\((?:cached|from cargo-workspace)\)$|^PASS none$".into());
    let log = "PASS s1\nPASS s2 (cached)\nPASS s3 (from cargo-workspace)\nPASS none\nNONE\n";
    let r = parse(ParserKind::Regex, log, &s).unwrap();
    assert_eq!(r.cases.len(), 4, "NONE matches nothing");
    assert_eq!(r.credited(), 3);
    assert_eq!((r.executed(), r.passed()), (1, 1));
    assert!(!r.cases[0].credited);
    // Without credit_regex the same lines all execute (the old behaviour is opt-out).
    s.credit_regex = None;
    let r = parse(ParserKind::Regex, log, &s).unwrap();
    assert_eq!((r.executed(), r.credited()), (4, 0));
    // A bad credit_regex is an error, as a bad pass_regex is.
    s.credit_regex = Some("(".into());
    assert!(parse(ParserKind::Regex, log, &s).is_err());
}

// s2888: the time a JUnit `<testcase>` and an XCTest result line carry reaches `Case.ms`.
#[test]
fn junit_keeps_each_cases_time_as_milliseconds() {
    let r = parse(
        ParserKind::Junit,
        "<testsuite><testcase name='a' classname='c' time=\"0.123\"/><testcase name='b' classname='c' time='12'/><testcase name='d' classname='c' time='abc'/><testcase name='e' classname='c' time='-1'/><testcase name='f' classname='c'/></testsuite>",
        &suite(ParserKind::Junit),
    )
    .unwrap();
    assert_eq!(r.names(), vec!["c.a", "c.b", "c.d", "c.e", "c.f"]);
    assert_eq!(r.passed(), 5);
    let ms: Vec<Option<u64>> = r.cases.iter().map(|c| c.ms).collect();
    assert_eq!(ms, vec![Some(123), Some(12000), None, None, None]);
}

#[test]
fn a_skipped_junit_case_has_no_time() {
    let r = parse(
        ParserKind::Junit,
        "<testsuite><testcase name='a' classname='c' time='1.5'><skipped/></testcase></testsuite>",
        &suite(ParserKind::Junit),
    )
    .unwrap();
    assert_eq!(r.skipped(), 1);
    assert_eq!(r.cases[0].ms, None);
}

#[test]
fn xctest_lines_give_the_trailing_seconds_in_both_forms() {
    let text = "Test Case '-[A b]' passed (0.1 seconds).\nTest case 'A/c()' passed on 'My Mac - App (123)' (0.1 seconds)\nTest Case '-[A d]' failed (2 seconds).\nTest case 'A/e()' passed on 'Mac (123)'\n";
    let r = parse(ParserKind::Xctest, text, &suite(ParserKind::Xctest)).unwrap();
    assert_eq!(r.names(), vec!["-[A b]", "A/c()", "-[A d]", "A/e()"]);
    let ms: Vec<Option<u64>> = r.cases.iter().map(|c| c.ms).collect();
    assert_eq!(ms, vec![Some(100), Some(100), Some(2000), None]);
}

#[test]
fn test_times_of_a_parsed_junit_document_are_the_timed_cases_only() {
    let r = parse(
        ParserKind::Junit,
        "<testsuite><testcase name='a' classname='c' time='0.5'/><testcase name='b' classname='c'/></testsuite>",
        &suite(ParserKind::Junit),
    )
    .unwrap();
    assert_eq!(r.test_times(), vec![("c.a".to_string(), 500)]);
}
