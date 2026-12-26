// SPDX-License-Identifier: GPL-3.0-or-later

//! Stage 153: a red CI run is rerun only when its failed jobs are infrastructure. The fake
//! CI says so with an `infra:` line after its failed jobs. No timing is asserted: only how
//! many times CI was triggered and where the task ended up.
//!
//! #3800: a job that never got a runner (the fake's `norunner:` line) is rerun alone on the
//! same run, with the fake's `rerun` command, at most three times per wait.

use crate::support;
use std::path::{Path, PathBuf};
use support::lw::*;
use support::*;

fn triggers(log: &Path) -> usize {
    std::fs::read_to_string(log).map_or(0, |t| t.lines().count())
}

/// A fake CI whose first run is lost by the runner when `flaky`, and whose status names
/// a run whose output says so as infrastructure.
fn world(flaky: bool) -> (W, PathBuf) {
    let log = std::sync::Mutex::new(PathBuf::new());
    let toml = "mode = \"direct-ci\"\nwindow = \"30s\"\nmax_size = 1\nmax_fold = 4\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n";
    let w = world_with(
        toml,
        &|s| {
            let (trigger, status, l) = ci_scripts(s.root.path(), &s.origin);
            let st = s.root.path().join("ci-state");
            let lost = format!(
                "d='{st}/'$MASON_SHA; rm -rf $d; mkdir -p $d; echo \"$MASON_REF $MASON_SHA\" >> '{l}'; \
                 echo 'The runner has lost communication with the server' > $d/out; echo 1 > $d/rc; echo $MASON_SHA",
                st = st.display(),
                l = l.display()
            );
            let trigger = if flaky {
                format!(
                    "if [ -f '{l}' ]; then {trigger}; else {lost}; fi",
                    l = l.display()
                )
            } else {
                trigger
            };
            let status = status.replace(
                "echo integration;",
                "echo integration; if grep -q 'lost communication' $d/out; then echo 'infra: integration'; else echo 'infra:'; fi;",
            );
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

#[test]
fn a_runner_lost_red_is_rerun_once_and_lands_green() {
    let (w, log) = world(true);
    let t = w.task("fine", &[("x/ok.txt", "1")]);
    wait_for("it to land after the rerun", 120, || w.landed(t));
    assert_eq!(triggers(&log), 2, "one run lost, one rerun");
    assert!(w.on_main("x/ok.txt"));
}

#[test]
fn a_real_red_is_sent_back_without_a_second_run() {
    let (w, log) = world(false);
    let t = w.task("breaks CI", &[("red.integration", "x")]);
    wait_for("it to be sent back", 90, || w.sent_back(t).is_some());
    let why = w.sent_back(t).unwrap();
    assert!(why.contains("real failure"), "{why}");
    assert_eq!(triggers(&log), 1, "no rerun of a real failure");
    assert!(!w.on_main("red.integration"));
}

/// What the fake's `rerun` command does to a run whose job never got a runner.
#[derive(Clone, Copy)]
enum Rerun {
    /// The job runs and passes, but the old red is still read a few times first.
    Heals,
    /// The job never gets a runner again: a new attempt, red the same way.
    Never,
}

/// The `[ci]` section of a fake whose first run has a job that never got a runner (the jobs in
/// `failed`, of which `integration` is that job) and whose later triggers run the real checks.
/// Returns it with the trigger and rerun logs.
fn starved_ci(s: &Scratch, failed: &str, rerun: Rerun) -> (String, PathBuf, PathBuf) {
    let (trigger, status, log) = ci_scripts(s.root.path(), &s.origin);
    let st = s.root.path().join("ci-state");
    let reruns = st.join("reruns.log");
    let trigger = format!(
        "if [ -f '{l}' ]; then {trigger}; else d='{st}/'$MASON_SHA; mkdir -p $d; \
         echo \"$MASON_REF $MASON_SHA\" >> '{l}'; touch $d/starved; echo $MASON_SHA; fi",
        l = log.display(),
        st = st.display()
    );
    let status = format!(
        "d='{st}/'$MASON_RUN; if [ -f $d/starved ]; then \
         if [ -f $d/healed ]; then n=$(cat $d/lag); if [ $n = 0 ]; then echo green; exit 0; fi; echo $((n-1)) > $d/lag; fi; \
         a=$(cat $d/attempt 2>/dev/null || echo 1); echo red; echo '{failed}'; echo infra:; \
         echo 'norunner: integration'; echo \"attempt: $a\"; else {status}; fi",
        st = st.display()
    );
    let act = match rerun {
        Rerun::Heals => "echo 3 > $d/lag; touch $d/healed",
        Rerun::Never => "a=$(cat $d/attempt 2>/dev/null || echo 1); echo $((a+1)) > $d/attempt",
    };
    let act = format!(
        "d='{st}/'$MASON_RUN; echo $MASON_RUN >> '{r}'; {act}",
        st = st.display(),
        r = reruns.display()
    );
    let section = format!(
        "[ci]\nkind = \"command\"\ntrigger = \"{}\"\nstatus = \"{}\"\nrerun = \"{}\"\npoll_s = 1\ntimeout_s = 120\n",
        q(&trigger),
        q(&status),
        q(&act)
    );
    (section, log, reruns)
}

fn starved_world(failed: &str, rerun: Rerun) -> (W, PathBuf, PathBuf) {
    let logs = std::sync::Mutex::new((PathBuf::new(), PathBuf::new()));
    let toml = "mode = \"direct-ci\"\nwindow = \"30s\"\nmax_size = 1\nmax_fold = 4\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n";
    let w = world_with(
        toml,
        &|s| {
            let (section, triggers, reruns) = starved_ci(s, failed, rerun);
            *logs.lock().unwrap() = (triggers, reruns);
            section
        },
        &[],
    );
    let (t, r) = logs.lock().unwrap().clone();
    (w, t, r)
}

fn batch_notes(w: &W) -> String {
    let batches = w.d.store.batches(None, 50).unwrap();
    batches.iter().map(|b| format!("{}\n", b.note)).collect()
}

#[test]
fn a_job_that_never_got_a_runner_is_rerun_alone_and_lands() {
    let (w, log, reruns) = starved_world("integration", Rerun::Heals);
    let t = w.task("fine", &[("x/ok.txt", "1")]);
    wait_for("it to land after the job's rerun", 120, || w.landed(t));
    assert_eq!(triggers(&log), 1, "the whole CI is not run again");
    // The old red is still read after the rerun was asked: it is not rerun a second time.
    assert_eq!(triggers(&reruns), 1);
    let notes = batch_notes(&w);
    assert!(
        notes.contains("integration never got a runner; rerunning only that job (1 of 3)"),
        "{notes}"
    );
}

#[test]
fn a_job_that_never_gets_a_runner_stops_after_the_limit() {
    let (w, log, reruns) = starved_world("integration", Rerun::Never);
    let t = w.task("fine", &[("x/ok.txt", "1")]);
    wait_for("it to land on the second whole run", 180, || w.landed(t));
    assert_eq!(triggers(&reruns), 3, "three reruns of the job, no more");
    assert_eq!(triggers(&log), 2, "then the whole CI once more, as before");
    assert!(batch_notes(&w).contains("(3 of 3)"));
}

#[test]
fn a_real_failure_beside_a_missing_runner_is_not_rerun_here() {
    let (w, _, reruns) = starved_world("integration, other", Rerun::Never);
    let t = w.task("fine", &[("x/ok.txt", "1")]);
    wait_for("it to be sent back", 120, || w.sent_back(t).is_some());
    assert_eq!(triggers(&reruns), 0, "no rerun of failed jobs");
}

#[cfg(unix)]
const DEF: &str = r#"schema = 1
start = "develop"

[step.develop]
type = "agent"
category = "developing"
next = "land"

[step.land]
type = "landing"
category = "landing"
on_red = "develop"
max_rounds = 2

[suite.integration]
command = "sh checks.sh"
parser = "tap"
min_tests = 1
level = "unit"
"#;

/// The daemon is killed as it asks for the first rerun: the restarted one goes on with the
/// same run and has two reruns left, not three.
#[cfg(unix)]
#[test]
fn a_restart_keeps_the_rerun_count() {
    use std::time::{Duration, Instant};
    let script = serde_json::json!({"steps": {"develop": [[
        {"sh": "echo ok > ok.txt; git add -A && git -c user.name=t -c user.email=t@t commit -qm work"},
        {"call": {"tool": "submit_change", "args": {"summary": "done", "head": "$HEAD"}}}
    ]]}});
    let s = Scratch::new("true", script);
    let (section, log, reruns) = starved_ci(&s, "integration", Rerun::Never);
    let extra = format!("{}{section}", host_section(&s, false, false));
    s.write_project("scratch", "true", &extra);
    s.push_files(
        &[
            (".mason/mason.toml", DEF),
            (
                ".mason/landing.toml",
                "mode = \"direct-ci\"\nwindow = \"4s\"\nmax_size = 1\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n",
            ),
            (
                "checks.sh",
                "#!/bin/sh\necho \"1..1\"\necho \"ok 1 - integration\"\n",
            ),
        ],
        "setup",
    );
    sh(&s.repo, &["fetch", "-q", "origin"]);
    let mut first = s.masond(&[], &[("MASON_CRASH_AT", "ci_rerun")]);
    wait_for("the first daemon to answer", 120, || {
        first.child.try_wait().ok().flatten().is_some()
            || s.mason(&["status", "--json"]).status.success()
    });
    let _ = s.mason(&["task", "add", "one", "--body", "Do it.", "--explored"]);
    wait_for("the injected crash", 240, || {
        first.child.try_wait().unwrap().is_some()
    });
    assert_eq!(triggers(&reruns), 1);
    let mut second = s.masond(&[], &[]);
    let started = Instant::now();
    while !s.mason(&["status", "--json"]).status.success() {
        assert!(started.elapsed() < Duration::from_secs(240));
        if let Some(st) = second.child.try_wait().unwrap() {
            panic!("the restarted daemon exited: {st}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    wait_for("the task to land", 450, || {
        let out = s.mason(&["task", "show", "0", "--json"]).stdout;
        let v: serde_json::Value = serde_json::from_slice(&out).unwrap_or_default();
        v["state"].as_str() == Some("landed")
    });
    drop(second);
    kill_hosts(&s.data_dir);
    assert_eq!(triggers(&reruns), 3, "the restart does not reset the limit");
    assert_eq!(
        triggers(&log),
        2,
        "the first run was waited on again, then one whole run"
    );
}
