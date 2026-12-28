// SPDX-License-Identifier: GPL-3.0-or-later

//! #3460: the placement audit. One idle macOS node; each kind of suite is placed by the real
//! decision. No clocks are asserted.

use crate::support::*;
use mason_daemon::place::{decide, Place};
use mason_daemon::placement_audit::{audit, facts_for_suite, report_lines};
use mason_testing::{ParserKind, Suite};

fn suite(name: &str, f: impl FnOnce(&mut Suite)) -> (Suite, bool) {
    let mut s = Suite::new(name, "true", ParserKind::Tap);
    f(&mut s);
    (s, false)
}

fn suites() -> Vec<(Suite, bool)> {
    vec![
        suite("plain", |_| {}),
        suite("no-github", |s| s.github = false),
        suite("stays-here", |s| s.remote = false),
        suite("linux", |s| s.runs_on = Some("ubuntu-latest".into())),
        suite("windows", |s| s.runs_on = Some("windows-2022".into())),
        suite("only-github", |s| s.github_only = true),
    ]
}

fn where_of(rows: &[(Suite, bool)], name: &str) -> Place {
    let (s, d) = rows.iter().find(|(s, _)| s.name == name).unwrap();
    decide(&facts_for_suite(s, Some("macos-14"), *d, false))
}

#[test]
fn a_node_with_room_takes_every_suite_that_may_leave_github() {
    let rows = suites();
    for name in ["plain", "no-github"] {
        assert!(
            matches!(where_of(&rows, name), Place::Node { .. }),
            "{name}"
        );
    }
    assert!(matches!(where_of(&rows, "stays-here"), Place::Local { .. }));
    for name in ["linux", "windows", "only-github"] {
        assert!(where_of(&rows, name).is_github(), "{name}");
    }
}

#[test]
fn the_audit_lists_the_reason_each_suite_stays_on_github() {
    let report = audit("p", Some("macos-14"), false, &suites());
    let github: Vec<&str> = report["rows"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["stays_on_github"] == true)
        .map(|r| r["suite"].as_str().unwrap())
        .collect();
    assert_eq!(github, ["linux", "windows", "only-github"]);
    let lines = report_lines(&report).join("\n");
    assert!(lines.contains("github_only"));
    assert_eq!(lines.matches("which this machine cannot give").count(), 2);
    for r in report["rows"].as_array().unwrap() {
        let text = r["text"].as_str().unwrap();
        if r["stays_on_github"] != true {
            assert!(!text.contains("github_only") && !text.contains("cannot give"));
        }
    }
}

#[test]
fn the_audit_does_not_start_anything() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let seen = mason_daemon::place::seen(None).len();
    let landing = mason_daemon::place::landing_runs().len();
    let report = mason_daemon::placement_audit::audit_view(&d, "scratch").expect("project");
    assert!(report["rows"].is_array());
    assert_eq!(mason_daemon::place::seen(None).len(), seen);
    assert_eq!(mason_daemon::place::landing_runs().len(), landing);
}
