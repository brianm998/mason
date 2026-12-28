// SPDX-License-Identifier: GPL-3.0-or-later

//! #3173: a step out on GitHub shows each job's live state, not a count frozen until the job
//! ends: "job k/n running M min on <runner>", the test count labelled "as of <time>, k of n jobs
//! reported", and, while failed tests are run again, "rerunning N failed tests" with its time.
//! Display only. The jobs are scripted and the clock is passed in, so no timing is asserted.

use crate::support;
use mason_adapters::github::ActionJob;
use mason_core::progress::Progress;
use mason_core::{ProjectId, StepRunId, TaskId};
use mason_daemon::shard_count::Tracker;
use support::lw::*;

const NOW: u64 = 1_797_501_900_000; // 2026-12-17T10:05:00Z

fn job(id: u64, k: u32, status: &str, started: Option<&str>) -> ActionJob {
    ActionJob {
        id,
        name: format!("run ({k})"),
        status: status.into(),
        started_at: started.map(String::from),
        labels: vec!["ubuntu-24.04".into()],
        ..Default::default()
    }
}

/// A world with a seeded step run; its record as the task page would read it.
fn seeded() -> (W, TaskId, StepRunId) {
    let w = world("window = \"2s\"\nmax_size = 1\n", &[]);
    let (t, r) = (TaskId(7), StepRunId(70));
    w.d.progress_seed(t, ProjectId(1), Progress::new(r.0, "test", NOW - 3_600_000));
    (w, t, r)
}

fn record(w: &W, t: TaskId) -> Progress {
    w.d.progress_of_task(t).pop().expect("the run's record")
}

#[test]
fn a_running_github_job_shows_its_state_and_elapsed_time() {
    let (w, t, r) = seeded();
    let jobs = vec![
        job(1, 0, "completed", Some("2026-12-17T09:40:00Z")),
        job(2, 1, "in_progress", Some("2026-12-17T09:53:00Z")),
        job(3, 2, "queued", None),
    ];
    let u = Tracker::new(None).poll_at(&jobs, false, |_| None, NOW);
    mason_daemon::shard_count::apply(&w.d, r, "unit", &u);
    let live = record(&w, t).live_lines(NOW);
    assert!(live.contains(&"job 1/3 done".to_string()), "{live:?}");
    assert!(
        live.contains(&"job 2/3 running 12 min on ubuntu-24.04".to_string()),
        "{live:?}"
    );
    assert!(live.contains(&"job 3/3 queued".to_string()), "{live:?}");
}

#[test]
fn a_count_from_finished_jobs_is_labelled_as_of() {
    let (w, t, r) = seeded();
    let jobs = vec![
        job(1, 0, "completed", Some("2026-12-17T09:40:00Z")),
        job(2, 1, "in_progress", Some("2026-12-17T09:53:00Z")),
    ];
    let mut s = mason_testing::Suite::new("t", "true", mason_testing::ParserKind::Regex);
    s.pass_regex = Some(r"^PASS (\w+)".into());
    s.fail_regex = Some(r"^FAIL (\w+)".into());
    let u = Tracker::new(Some(&s)).poll_at(
        &jobs,
        true,
        |_| Some("PASS a\nPASS b\nPASS c\n".into()),
        NOW,
    );
    mason_daemon::shard_count::apply(&w.d, r, "unit", &u);
    let live = record(&w, t).live_lines(NOW);
    assert_eq!(
        live[0], "tests as of 10:05 UTC, 1 of 2 jobs reported",
        "{live:?}"
    );
    assert!(
        live.contains(&"job 1/2 done, 3 tests".to_string()),
        "{live:?}"
    );
    // The pushed cell (what both monitors and `task show` read) carries the same lines.
    let cell =
        mason_daemon::progress::cell_of(&record(&w, t), mason_protocol::CellState::Part, "x");
    assert_eq!(cell.live, live);
    // Both monitors draw the cell's `doing` line on the card: it carries the same lines.
    assert!(
        cell.doing.starts_with("tests as of 10:05 UTC"),
        "{}",
        cell.doing
    );
}

#[test]
fn the_rerun_phase_shows_what_it_reruns() {
    let (w, t, r) = seeded();
    w.d.progress_rerun(r, Some(3));
    let live = record(&w, t).live_lines(record(&w, t).rerun.unwrap().1 + 125_000);
    assert_eq!(live, vec!["rerunning 3 failed tests, 2 min".to_string()]);
    w.d.progress_rerun(r, None);
    assert!(record(&w, t).live_lines(NOW).is_empty());
}
