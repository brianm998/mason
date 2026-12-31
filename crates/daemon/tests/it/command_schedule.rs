// SPDX-License-Identifier: GPL-3.0-or-later

//! #1403: a `kind = "command"` schedule runs the project's command in a clean checkout of the
//! base tip, records how it ended, skips when `if_changed` says nothing relevant changed, and
//! raises one alert while it fails. The clock is a parameter; nothing waits for time to pass.

use crate::support::*;
use mason_daemon::schedule::{self, Spec};
use mason_daemon::{command_schedule, Daemon};
use serde_json::json;
use std::path::Path;
use std::sync::Arc;

const T0: u64 = 1_800_000_000_000;
const HOUR: u64 = 3_600_000;
const NAME: &str = "scratch/cmd";

fn world(extra: &str) -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", extra);
    let d = s.start();
    (s, d)
}

fn spec_of(d: &Arc<Daemon>) -> (mason_daemon::config::ProjectCfg, Spec) {
    let pid = d.project_id_by_name("scratch").unwrap();
    let pc = d.project(pid).unwrap().clone();
    let spec = pc
        .schedules()
        .into_iter()
        .find(|s| s.name == "cmd")
        .expect("the schedule loaded");
    (pc, spec)
}

fn run_at(d: &Arc<Daemon>, now: u64) -> String {
    let (pc, spec) = spec_of(d);
    schedule::run_at(d, &pc, &spec, now)
}

fn due_at(d: &Arc<Daemon>, now: u64) -> bool {
    let (_, spec) = spec_of(d);
    let row = d.store.schedule(NAME).unwrap().unwrap();
    command_schedule::due(&row, &spec, now)
}

fn lines(p: &Path) -> Vec<String> {
    std::fs::read_to_string(p)
        .unwrap_or_default()
        .lines()
        .map(String::from)
        .collect()
}

fn alerts(d: &Arc<Daemon>) -> usize {
    mason_daemon::attention::alerts_now(d)
        .iter()
        .filter(|(k, _, _)| k.starts_with("schedule-failed:"))
        .count()
}

fn extra(command: &str, more: &str) -> String {
    format!("\n[schedule.cmd]\nkind = \"command\"\nevery = \"1h\"\ncommand = {command:?}\n{more}\n")
}

#[test]
fn an_hourly_command_runs_once_an_hour_in_a_clean_checkout_of_the_base_tip() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("ran");
    let cmd = format!(
        "echo \"$PWD $(git rev-parse HEAD) $MASON_PROJECT $MASON_SCHEDULE $MASON_BASE_SHA [$MASON_LAST_SUCCESS_SHA]\" >> {}",
        log.display()
    );
    let (_s, d) = world(&extra(&cmd, "env = { MARK = \"x\" }"));
    run_at(&d, T0);
    let got = lines(&log);
    assert_eq!(got.len(), 1, "{got:?}");
    let f: Vec<&str> = got[0].split_whitespace().collect();
    let tip = d.store.schedule(NAME).unwrap().unwrap().success_sha;
    assert_eq!(f[1], tip, "the checkout is the base tip");
    assert_eq!((f[2], f[3], f[4]), ("scratch", "cmd", tip.as_str()));
    assert_eq!(f[5], "[]", "no last success on the first run");
    assert!(!Path::new(f[0]).exists(), "the checkout is removed");
    // Not due at half an hour, due at the hour.
    assert!(!due_at(&d, T0 + HOUR / 2));
    assert!(due_at(&d, T0 + HOUR));
    run_at(&d, T0 + HOUR);
    let got = lines(&log);
    assert_eq!(got.len(), 2);
    assert!(got[1].ends_with(&format!("[{tip}]")), "{}", got[1]);
}

#[test]
fn if_changed_skips_until_a_matching_file_changed_and_a_failure_keeps_the_success_sha() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("ran");
    let cmd = format!("echo run >> {}; [ ! -f src/fail ]", log.display());
    let (s, d) = world(&extra(&cmd, "if_changed = [\"src/**\"]"));
    run_at(&d, T0);
    assert_eq!(lines(&log).len(), 1);
    let good = d.store.schedule(NAME).unwrap().unwrap().success_sha;
    assert!(!good.is_empty());
    // Nothing changed.
    let said = run_at(&d, T0 + HOUR);
    assert!(said.starts_with("skipped"), "{said}");
    assert_eq!(lines(&log).len(), 1);
    // A commit outside the globs.
    s.push_files(&[("docs/a.txt", "a")], "docs only");
    let said = run_at(&d, T0 + 2 * HOUR);
    assert!(said.starts_with("skipped"), "{said}");
    assert_eq!(lines(&log).len(), 1);
    // One inside them, and the run fails.
    s.push_files(&[("src/fail", "x")], "break it");
    let said = run_at(&d, T0 + 3 * HOUR);
    assert!(said.starts_with("failed"), "{said}");
    assert_eq!(lines(&log).len(), 2);
    let row = d.store.schedule(NAME).unwrap().unwrap();
    assert_eq!(row.success_sha, good, "a failed run does not move it");
    // Still changed since the last success, so the next run goes.
    run_at(&d, T0 + 4 * HOUR);
    assert_eq!(lines(&log).len(), 3);
}

#[test]
fn the_exit_duration_and_last_fifty_lines_are_in_health_and_the_whole_log_is_kept() {
    let (_s, d) = world(&extra("seq 1 80; echo oops >&2; exit 0", ""));
    run_at(&d, T0);
    let h = mason_daemon::introspect::health(&d);
    let row = h["schedules"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == NAME)
        .unwrap()
        .clone();
    let c = &row["command"];
    assert_eq!(c["exit"], 0, "{row}");
    assert!(c["duration_ms"].is_u64());
    let tail: Vec<&str> = c["tail"].as_str().unwrap().lines().collect();
    assert_eq!(tail.len(), 50);
    assert_eq!(tail.last(), Some(&"oops"));
    let log = std::fs::read_to_string(c["log"].as_str().unwrap()).unwrap();
    assert_eq!(log.lines().count(), 81, "the whole log is kept");
    assert!(row["last_status"].as_str().unwrap().starts_with("ok"));
}

#[test]
fn a_failing_command_raises_one_alert_however_often_it_fails_and_a_success_clears_it() {
    let dir = tempfile::tempdir().unwrap();
    let flag = dir.path().join("fail");
    std::fs::write(&flag, "").unwrap();
    let (_s, d) = world(&extra(&format!("[ ! -f {} ]", flag.display()), ""));
    assert_eq!(alerts(&d), 0);
    let said = run_at(&d, T0);
    assert!(said.starts_with("failed"), "{said}");
    assert_eq!(alerts(&d), 1);
    run_at(&d, T0 + HOUR);
    assert_eq!(alerts(&d), 1, "two failures in a row are one alert");
    assert_eq!(d.store.schedule(NAME).unwrap().unwrap().failures, 2);
    std::fs::remove_file(&flag).unwrap();
    run_at(&d, T0 + 2 * HOUR);
    assert_eq!(alerts(&d), 0, "the next success clears it");
}

#[test]
fn a_removed_or_renamed_schedule_ends_its_alert_and_a_returning_one_raises_it_again() {
    let (s, d) = world(&extra("false", ""));
    run_at(&d, T0);
    assert_eq!(alerts(&d), 1);
    let reload = |more: &str| {
        s.write_project("scratch", "true", more);
        d.reload_registration("scratch").unwrap();
    };
    let listed = || {
        let health = mason_daemon::introspect::health(&d);
        let rows = health["schedules"].as_array().unwrap();
        rows.iter().find(|r| r["name"] == NAME).cloned()
    };
    assert!(listed().is_some());
    reload("");
    assert_eq!(alerts(&d), 0, "removed");
    assert!(listed().is_none(), "removed");
    reload(&extra("false", "").replace("[schedule.cmd]", "[schedule.other]"));
    assert_eq!(alerts(&d), 0, "renamed");
    assert_eq!(d.store.schedule(NAME).unwrap().unwrap().failures, 1);
    reload(&extra("false", ""));
    assert_eq!(alerts(&d), 1, "back under the same name, with its history");
    assert_eq!(listed().unwrap()["command"]["failures"], 1);
}

#[test]
fn a_command_that_outlives_its_timeout_is_killed_and_fails() {
    let (_s, d) = world(&extra("sleep 60", "timeout = \"1s\""));
    let said = run_at(&d, T0);
    assert!(said.contains("timed out"), "{said}");
    assert_eq!(alerts(&d), 1);
    let row = d.store.schedule(NAME).unwrap().unwrap();
    assert_eq!(row.exit, -1);
}

#[test]
fn run_now_with_force_ignores_if_changed() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("ran");
    let cmd = format!("echo run >> {}", log.display());
    let (_s, d) = world(&extra(&cmd, "if_changed = [\"src/**\"]"));
    run_at(&d, T0);
    assert_eq!(lines(&log).len(), 1);
    let said = mason_daemon::introspect::run_now_forced(&d, NAME, false).unwrap();
    assert!(said.starts_with("skipped"), "{said}");
    assert_eq!(lines(&log).len(), 1);
    let said = mason_daemon::introspect::run_now_forced(&d, NAME, true).unwrap();
    assert!(said.starts_with("ok"), "{said}");
    assert_eq!(lines(&log).len(), 2, "forced: it ran with nothing changed");
}
