// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]
// Unix-only: step hosts and shell commands.

//! A build is counted as its output arrives: units compiled out of the usual number from past
//! builds, shown beside the step's own count and never in it.

use crate::support::*;
use mason_core::buildcount::{history_key, suite_sub, CHECK_SUB};
use mason_core::checks::CheckPhase;
use mason_core::progress::{Progress, Source};
use mason_core::{ProjectId, StepRunId, TaskId};
use mason_daemon::buildfeed::BuildFeed;
use mason_daemon::hostedcheck::{run_with, CheckProgress, CheckSpec};
use std::sync::Arc;
use std::time::Duration;

fn seeded(d: &Arc<mason_daemon::daemon::Daemon>, run: u64) -> StepRunId {
    let id = StepRunId(run);
    let mut p = Progress::new(run, "develop", 0);
    p.begin_agent(None, 0);
    d.progress_seed(TaskId(run), ProjectId(1), p);
    id
}

#[test]
fn a_checks_build_counts_its_compiling_lines_with_the_usual_total() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let work = tempfile::tempdir().unwrap();
    let run = seeded(&d, 9101);
    let project = d.project(ProjectId(1)).expect("a project").id.clone();
    // Five past builds of 8, 10, 10, 12 and 20 crates: the usual figure is the high end of the
    // middle half.
    for (i, n) in [8u64, 10, 10, 12, 20].into_iter().enumerate() {
        d.store
            .record_history(
                &project,
                1,
                100 + i as u64,
                &history_key("tests"),
                n,
                0,
                0,
                1,
            )
            .unwrap();
    }
    let i = d.check_begin(run, "full");
    d.check_edit(run, i, |c, now| c.enter(CheckPhase::Building, now));
    let cmd =
        "for c in a b c d e; do echo \"   Compiling $c v0.1.0\"; done; echo '    Finished test'";
    let sp = CheckSpec {
        id_prefix: "t0r1-build".into(),
        log_dir: work.path().join("logs"),
        cmd: cmd.into(),
        build: None,
        cwd: work.path().to_path_buf(),
        env: vec![],
        limit: Duration::from_secs(60),
        tree: "tree-build".into(),
        stop: None,
        holds: Default::default(),
        label: String::new(),
        place: None,
        global: false,
        reuse_delivered: false,
    };
    let pr = CheckProgress {
        run,
        check: i,
        name: CHECK_SUB.into(),
        suite: None,
        watch: None,
        build: Some("tests".into()),
    };
    let r = run_with(&d, &sp, Some(&pr), &mason_daemon::remote::Grant::attached()).unwrap();
    assert!(r.passed);
    let p = d.progress_of(run.0).unwrap();
    let sub = p
        .subs
        .iter()
        .find(|s| s.name == CHECK_SUB)
        .expect("a build sub");
    assert_eq!((sub.unit.as_str(), sub.done.value), ("crates", 5));
    assert_eq!(sub.total.source, Source::History);
    assert_eq!(sub.total.value, 12);
    assert!(p
        .check_short(1000)
        .starts_with("check: building 5 of ~12 crates"));
}

#[test]
fn a_cached_build_has_no_sub_count() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let run = seeded(&d, 9102);
    let mut feed = BuildFeed::of_suite(&d, run, "cargo");
    feed.feed(b"    Finished test profile in 0.3s\n");
    assert!(d.progress_of(run.0).unwrap().subs.is_empty());
}

#[test]
fn a_passed_build_records_its_units_and_the_usual_total_is_offered_next() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let project = d.project(ProjectId(1)).expect("a project").id.clone();
    for (k, n) in [30u64, 40, 40, 50, 60].into_iter().enumerate() {
        let run = seeded(&d, 9200 + k as u64);
        let mut feed = BuildFeed::of_suite(&d, run, "cargo");
        for _ in 0..n {
            feed.feed(b"   Compiling x v1.0.0\n");
        }
        // The count is no part of the step's own figure.
        let p = d.progress_of(run.0).unwrap();
        assert!(p.subs.iter().any(|s| s.name == suite_sub("cargo")));
        d.progress_build_done(run, "cargo");
    }
    let samples = d
        .store
        .history_samples(&project, &history_key("cargo"))
        .unwrap();
    assert_eq!(samples.len(), 5);
    let run = seeded(&d, 9300);
    assert_eq!(d.build_history_total(run, "cargo"), Some(50));
    let mut feed = BuildFeed::of_suite(&d, run, "cargo");
    feed.feed(b"   Compiling x v1.0.0\n");
    let p = d.progress_of(run.0).unwrap();
    let sub = p
        .subs
        .iter()
        .find(|s| s.name == suite_sub("cargo"))
        .unwrap();
    assert_eq!((sub.done.value, sub.total.value), (1, 50));
    assert_eq!(sub.total.source, Source::History);
}

#[test]
fn a_fixture_build_counts_five_units_before_the_first_test() {
    use mason_testing::{LiveCount, ParserKind, Suite};
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let run = seeded(&d, 9400);
    let suite = Suite::new("fixture", "true", ParserKind::Tap);
    let mut live = LiveCount::new(suite.parser, &suite).unwrap();
    let mut feed = BuildFeed::of_suite(&d, run, "fixture");
    let output = "   Compiling a v0.1.0\n   Compiling b v0.1.0\n   Compiling c v0.1.0\n   \
                  Compiling d v0.1.0\n   Compiling e v0.1.0\n    Finished test\n\
                  TAP version 13\n1..1\nok 1 - first\n";
    let (build, tests) = output.split_at(output.find("TAP").unwrap());
    feed.feed(build.as_bytes());
    live.feed(build.as_bytes());
    let p = d.progress_of(run.0).unwrap();
    let sub = p
        .subs
        .iter()
        .find(|s| s.name == suite_sub("fixture"))
        .unwrap();
    assert_eq!((sub.unit.as_str(), sub.done.value), ("crates", 5));
    assert_eq!(live.counts().passed, 0, "no test is counted yet");
    live.feed(tests.as_bytes());
    assert_eq!(live.counts().passed, 1);
    // The tests' output adds nothing to the build.
    feed.feed(tests.as_bytes());
    let p = d.progress_of(run.0).unwrap();
    let sub = p
        .subs
        .iter()
        .find(|s| s.name == suite_sub("fixture"))
        .unwrap();
    assert_eq!(sub.done.value, 5);
}
