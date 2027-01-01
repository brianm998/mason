// SPDX-License-Identifier: GPL-3.0-or-later

//! A red batch is searched cheaply: the task the failure points at is tried alone first, a
//! split of a CI red runs no local suite, and a CI that gave no answer (cancelled, lost its
//! runner) blames nobody and splits nothing. Nothing here asserts a duration.

use crate::support;
use mason_core::*;
use std::path::PathBuf;
use support::lw::*;
use support::*;

fn batch_notes(w: &W) -> Vec<String> {
    w.d.store
        .batches(Some("scratch"), 20)
        .unwrap()
        .iter()
        .map(|b| b.note.clone())
        .collect()
}

/// Every run of every batch's split search, as the task sets each one ran.
fn split_runs(w: &W) -> Vec<Vec<u64>> {
    w.d.store
        .batches(Some("scratch"), 20)
        .unwrap()
        .iter()
        .flat_map(|b| w.d.store.batch_splits(b.id).unwrap())
        .map(|r| r.tasks)
        .collect()
}

fn full_batch(size: usize) -> String {
    format!(
        "window = \"60s\"\nmax_size = {size}\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n"
    )
}

#[test]
fn the_task_the_failure_names_is_tried_alone_and_nothing_else_is_run() {
    // The red suite prints its own name, and only the culprit's change adds that word.
    let w = world(&full_batch(4), &[]);
    let a = w.task("one", &[("x/one.txt", "fine")]);
    let bad = w.task(
        "two",
        &[("x/red.integration", "integration is broken here")],
    );
    let c = w.task("three", &[("x/three.txt", "fine")]);
    let d = w.task("four", &[("x/four.txt", "fine")]);
    wait_for("the innocent three to land", 180, || {
        w.landed(a) && w.landed(c) && w.landed(d)
    });
    wait_for("the culprit to go back", 60, || w.sent_back(bad).is_some());
    // The suspect alone, then the base alone to show the red is not the base's. Nobody was
    // bisected.
    assert_eq!(split_runs(&w), vec![vec![bad.0], vec![]]);
    assert!(
        batch_notes(&w)
            .iter()
            .any(|n| n.contains(&format!("the failure pointed at #{}", bad.0))),
        "{:?}",
        batch_notes(&w)
    );
}

#[test]
fn a_wrong_guess_costs_one_run_and_the_search_still_finds_the_culprit() {
    // `docs` is the only change that adds the red suite's name, but it is green; the culprit
    // adds nothing the failure says.
    let w = world(&full_batch(4), &[]);
    let docs = w.task("docs", &[("x/docs.txt", "integration notes")]);
    let a = w.task("one", &[("x/one.txt", "fine")]);
    let bad = w.task("two", &[("x/red.integration", "boom")]);
    let c = w.task("three", &[("x/three.txt", "fine")]);
    wait_for("the innocent three to land", 180, || {
        w.landed(docs) && w.landed(a) && w.landed(c)
    });
    wait_for("the culprit to go back", 60, || w.sent_back(bad).is_some());
    assert!(w.sent_back(docs).is_none());
    // The guess was the first run, and it was green.
    assert_eq!(split_runs(&w).first(), Some(&vec![docs.0]));
    assert!(!w.on_main("x/red.integration"));
}

pub(crate) fn ci_toml(size: usize) -> String {
    format!("mode = \"direct-ci\"\nwindow = \"60s\"\nmax_size = {size}\nmax_fold = 4\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n")
}

fn ci_world(status_tail: &str, size: usize) -> (W, PathBuf) {
    let log = std::sync::Mutex::new(PathBuf::new());
    let toml = ci_toml(size);
    let w = world_with(
        &toml,
        &|s| {
            let (trigger, status, l) = ci_scripts(s.root.path(), &s.origin);
            // The same CI, its red optionally said to be infrastructure.
            let status = if status_tail.is_empty() {
                status
            } else {
                "echo red; echo integration; echo 'infra: integration'".to_string()
            };
            *log.lock().unwrap() = l;
            format!(
                "[ci]\nkind = \"command\"\ntrigger = \"{}\"\nstatus = \"{}\"\npoll_s = 1\ntimeout_s = 120\n",
                q(&trigger),
                q(&status)
            )
        },
        &[],
    );
    let l = log.lock().unwrap().clone();
    (w, l)
}

fn batch_logs(w: &W) -> Vec<String> {
    let mut out = vec![];
    for b in w.d.store.batches(Some("scratch"), 20).unwrap() {
        let dir =
            w.d.cfg
                .task_dir(0)
                .parent()
                .unwrap()
                .join("batches")
                .join(b.id.to_string());
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            if n.ends_with(".log") {
                out.push(n);
            }
        }
    }
    out.sort();
    out
}

#[test]
fn a_split_of_a_ci_red_runs_no_local_suite() {
    let (w, log) = ci_world("", 4);
    let ok: Vec<TaskId> = (0..3)
        .map(|i| w.task(&format!("fine {i}"), &[(&format!("x/ok{i}.txt"), "1")]))
        .collect();
    let bad = w.task("breaks CI", &[("red.integration", "x")]);
    wait_for("the good ones to land", 180, || {
        ok.iter().all(|t| w.landed(*t))
    });
    wait_for("the culprit to be sent back", 60, || {
        w.sent_back(bad).is_some()
    });
    assert!(!w.on_main("red.integration"));
    assert!(
        std::fs::read_to_string(&log).unwrap().lines().count() >= 3,
        "CI ran for the batch, the rerun and the split"
    );
    // The local suite ran for the whole batch, and in no round of the split.
    let logs = batch_logs(&w);
    assert!(
        logs.iter()
            .any(|n| n.ends_with("-alpha.log") && !n.contains("-bis")),
        "{logs:?}"
    );
    assert!(
        !logs
            .iter()
            .any(|n| n.ends_with("-alpha.log") && n.contains("-bis")),
        "{logs:?}"
    );
}

#[test]
fn a_ci_that_never_answers_blames_nobody_and_splits_nothing() {
    let (w, log) = ci_world("infra", 2);
    let a = w.task("one", &[("x/one.txt", "1")]);
    let b = w.task("two", &[("x/two.txt", "2")]);
    wait_for("the batch to be held", 120, || {
        batch_notes(&w)
            .iter()
            .any(|n| n.contains("CI could not verify it"))
    });
    // It ran and was rerun once; no task was searched for and none went back as the culprit.
    assert!(std::fs::read_to_string(&log).unwrap().lines().count() >= 2);
    assert!(split_runs(&w).is_empty(), "{:?}", split_runs(&w));
    assert!(!w.landed(a) && !w.landed(b));
    assert!(!batch_notes(&w)
        .iter()
        .any(|n| n.contains("reproduces it alone")));
}

/// A CI of two jobs read from the tree: `unit-a` is red over `broke.first`, `unit-b` over
/// `broke.second`. When `unit-a` is red the run also says `beside_a` of `unit-b` (#3919).
fn two_job_ci(beside_a: &str) -> W {
    let toml = ci_toml(4);
    world_with(
        &toml,
        &|s| {
            let (trigger, _, _) = ci_scripts(s.root.path(), &s.origin);
            let status = format!(
                "t='{}/ci-state/'$MASON_RUN/t; \
                 if [ -n \"$(find $t -name broke.first)\" ]; then echo red; echo unit-a; echo '{beside_a}'; \
                 elif [ -n \"$(find $t -name broke.second)\" ]; then echo red; echo unit-b; echo 'passed: unit-a'; \
                 else echo green; fi",
                s.root.path().display()
            );
            format!(
                "[ci]\nkind = \"command\"\ntrigger = \"{}\"\nstatus = \"{}\"\npoll_s = 1\ntimeout_s = 120\n",
                q(&trigger),
                q(&status)
            )
        },
        &[],
    )
}

#[test]
fn a_half_does_not_land_early_while_a_ci_job_of_the_red_round_was_cancelled() {
    let w = two_job_ci("unproven: unit-b");
    // The half that is green on `unit-a` holds the task that breaks `unit-b`.
    let second = w.task("one", &[("x/broke.second", "1")]);
    let two = w.task("two", &[("x/two.txt", "2")]);
    let first = w.task("three", &[("x/broke.first", "3")]);
    let four = w.task("four", &[("x/four.txt", "4")]);
    wait_for("the innocent two to land", 240, || {
        w.landed(two) && w.landed(four)
    });
    wait_for("both culprits to go back", 120, || {
        w.sent_back(first).is_some() && w.sent_back(second).is_some()
    });
    assert!(!w.on_main("x/broke.first") && !w.on_main("x/broke.second"));
    let notes = batch_notes(&w).join("\n");
    assert!(
        notes.contains("CI of the red round did not prove unit-b"),
        "{notes}"
    );
}

#[test]
fn a_half_lands_early_when_every_other_ci_job_of_the_red_round_was_green() {
    let w = two_job_ci("passed: unit-b");
    let ok: Vec<TaskId> = (0..3)
        .map(|i| w.task(&format!("fine {i}"), &[(&format!("x/ok{i}.txt"), "1")]))
        .collect();
    let bad = w.task("breaks CI", &[("x/broke.first", "x")]);
    wait_for("the good ones to land", 240, || {
        ok.iter().all(|t| w.landed(*t))
    });
    wait_for("the culprit to go back", 120, || w.sent_back(bad).is_some());
    let notes = batch_notes(&w).join("\n");
    assert!(
        notes.contains("green on the red test(s), nothing else left to run"),
        "{notes}"
    );
    assert!(!notes.contains("did not prove"), "{notes}");
}

/// The base's JVM test file; a member that adds `awkward` to it breaks the class's set-up.
const JVM: &str = "class PrivateFilesTest {\n    // set-up\n    @Test fun `a private temp file`() {}\n\n\n\n\n\n    // end\n}\n";

/// A Gradle job's red as GitHub serves it: a warning, and a trace that names line 2.
const GRADLE: &str = "2027-01-01T20:36:00.0Z w: file:///D:/a/r/r/Other.kt:9:1 deprecated\n\
    2027-01-01T20:36:57.0Z PrivateFilesTest > opens() FAILED\n\
    2027-01-01T20:36:57.1Z     java.nio.file.InvalidPathException at PlatformTest.kt:2\n\
    2027-01-01T20:36:57.2Z PrivateFilesTest > a private temp file(Path) FAILED\n\
    2027-01-01T20:36:57.3Z     java.nio.file.InvalidPathException at PlatformTest.kt:2\n";

/// Lands the three tasks of [`JVM`] over GitHub's red with `ladder`, `flaky` on record as a
/// flaky test. The reason `bad` went back, the split runs made and `bad` itself.
fn traced(ladder: &str, flaky: Option<&str>) -> (String, Vec<Vec<u64>>, u64, Vec<String>) {
    // GitHub's red: the trace names the line only `bad` added, and one failing test the base
    // already has, so authorship cannot say.
    let f = crate::ci_fetch::Fake::start();
    let toml = format!("{}[on_red]\nladder = [{ladder}]\n", ci_toml(3));
    let w = world_with(&toml, &|_| f.ci_section(), &[("PlatformTest.kt", JVM)]);
    let job = |run: u64, job: u64, end: &str| {
        f.put(&format!("run-{run}.json"), format!("{{\"id\": {run}}}"));
        f.put(
            &format!("jobs-{run}.json"),
            format!(
                "[{{\"id\": {job}, \"name\": \"linux\", \"status\": \"completed\", \"conclusion\": \"{end}\"}}]"
            ),
        );
        f.put(&format!("artifacts-{run}.json"), "[]");
    };
    job(7, 70, "failure");
    job(8, 80, "success");
    f.put("log-70.txt", GRADLE);
    f.put("issues.json", "[]");
    f.put("origin-path", w.s.origin.display().to_string());
    f.put(
        "ci-red.json",
        "{\"marker\": \"t/bad.marker\", \"red\": 7, \"green\": 8}",
    );
    if let Some(test) = flaky {
        w.d.store
            .record_flaky("linux", test, 99, mason_daemon::daemon::now_ms(), false)
            .unwrap();
    }
    let adds = JVM.replacen("// set-up\n", "private val awkward = 1\n", 1);
    let edits = JVM.replacen("    // end\n", "    // the end\n", 1);
    let bad = w.task(
        "adds a field",
        &[("PlatformTest.kt", &adds), ("t/bad.marker", "1")],
    );
    let beside = w.task("edits the same file", &[("PlatformTest.kt", &edits)]);
    let other = w.task("elsewhere", &[("x/ok.txt", "1")]);
    wait_for_reporting(
        "the other two to land",
        240,
        || w.landed(beside) && w.landed(other),
        || format!("{:?}", batch_notes(&w)),
    );
    wait_for("the culprit to go back", 60, || w.sent_back(bad).is_some());
    let why = w.sent_back(bad).unwrap();
    (why, split_runs(&w), bad.0, batch_notes(&w))
}

#[test]
fn a_ci_trace_that_names_one_members_line_tries_the_batch_without_it_first() {
    let (why, splits, _, notes) = traced("\"rerun-failed\", \"blame-by-author\", \"bisect\"", None);
    assert!(
        why.contains("PlatformTest.kt:2") && why.contains("green without it"),
        "{why}\n{notes:?}"
    );
    // No split and no run of the suspect alone.
    assert!(splits.is_empty(), "{splits:?}");
}

#[test]
fn a_ci_trace_sends_nobody_back_on_one_run_for_a_test_on_record_as_flaky() {
    let (why, splits, bad, notes) = traced(
        "\"rerun-failed\", \"blame-by-author\", \"bisect\"",
        // As the records name it: the log says `PrivateFilesTest > opens()`.
        Some("io.github.r.PrivateFilesTest.opens()"),
    );
    // The trace only picks whom the search asks first.
    assert!(!why.contains("green without it"), "{why}\n{notes:?}");
    assert_eq!(splits.first(), Some(&vec![bad]), "{splits:?}");
}

#[test]
fn a_ci_trace_sends_nobody_back_on_one_run_for_a_red_seen_once() {
    let (why, splits, bad, notes) = traced("\"blame-by-author\", \"bisect\"", None);
    assert!(!why.contains("green without it"), "{why}\n{notes:?}");
    assert_eq!(splits.first(), Some(&vec![bad]), "{splits:?}");
}
