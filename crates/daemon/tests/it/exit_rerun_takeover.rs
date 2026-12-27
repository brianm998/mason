// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! #4146: a restart does not start a test step's reruns of exit scripts again from the
//! beginning. A real daemon is stopped during a further rerun and another started over the same
//! store; which verdicts still count is then decided by the functions the step calls.

use crate::support::*;
use mason_core::*;
use mason_daemon::daemon::now_ms;
use mason_daemon::suites::{rerun_left, script_hash, KeptVerdict};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

const DEF: &str = r#"schema = 1
start = "develop"

[resource.compile]
count = 1

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
suites = ["exit"]
on_red = "develop"
max_rounds = 3
next = "land"

[step.land]
type = "landing"
category = "landing"

[suite.exit]
command = "sh run-changed-exit-scripts.sh"
parser = "regex"
pass_regex = '^PASS (.+)$'
fail_regex = '^FAIL (.+)$'
min_tests = 1
level = "unit"
"#;

/// A project whose suite is the exit runner, with the scripts `s89` and `s90`, and a task whose
/// change adds `ids` (`s91` is its reserved number). `body` is the
/// runner after it has logged what it was asked for; `$n` counts the runs, this one included, and
/// `$HOLD` is a file that is there until the test takes it away.
struct World {
    s: Scratch,
    runs: PathBuf,
    hold: PathBuf,
}

impl World {
    fn new(ids: &[&str], body: &str) -> World {
        let scripts: String = ids
            .iter()
            .map(|id| format!("echo x > scripts/exit/{id}.sh && "))
            .collect();
        let write = format!("mkdir -p scripts/exit && {scripts}echo x > u.txt && git add -A && git -c user.name=t -c user.email=t@t commit -qm u");
        let commit = serde_json::json!([
            {"sh": write},
            {"call": {"tool": "submit_change", "args": {"summary": "u", "head": "$HEAD"}}}
        ]);
        let s = Scratch::new("false", serde_json::json!({"steps": {"develop": [commit]}}));
        let runs = s.root.path().join("runs");
        let hold = s.root.path().join("hold");
        std::fs::write(&hold, "").unwrap();
        let script = format!(
            "#!/bin/sh\necho \"asked $MASON_EXIT_ONLY\" >> '{0}'\nn=$(wc -l < '{0}' | tr -d ' ')\n{1}",
            runs.display(),
            body.replace("$HOLD", &format!("'{}'", hold.display())),
        );
        s.push_files(
            &[
                (".mason/mason.toml", DEF),
                ("run-changed-exit-scripts.sh", &script),
                ("scripts/exit/s89.sh", "x\n"),
                ("scripts/exit/s90.sh", "x\n"),
            ],
            "project setup",
        );
        s.write_project("scratch", "false", "diagnose = false");
        World { s, runs, hold }
    }

    fn start(&self) -> Arc<mason_daemon::Daemon> {
        self.s.start_with(|c| {
            c.env_retry = Duration::from_millis(200);
            c.auto_retry_delays = vec![];
        })
    }

    fn file(&self, d: &Arc<mason_daemon::Daemon>) -> TaskId {
        let base = std::process::Command::new("git")
            .args(["rev-parse", "main"])
            .current_dir(&self.s.origin)
            .output()
            .unwrap();
        let base = String::from_utf8(base.stdout).unwrap();
        d.store
            .put_baseline(
                base.trim(),
                "exit",
                &[],
                &["s89".into(), "s90".into()],
                1,
                now_ms(),
            )
            .unwrap();
        file_task_as(d, "Own", "Please do it.", true, TrustSource::Owner, false)
    }

    fn asked(&self) -> Vec<String> {
        std::fs::read_to_string(&self.runs)
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }
}

fn stop(d: Arc<mason_daemon::Daemon>) {
    d.shut_down();
    wait_for("the first daemon's jobs to let go", 60, || {
        d.jobs_running() == 0
    });
}

/// The files under `dir` whose name ends with `suffix`.
fn files(dir: &Path, suffix: &str) -> Vec<PathBuf> {
    let mut out = vec![];
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(files(&p, suffix));
        } else if p.to_string_lossy().ends_with(suffix) {
            out.push(p);
        }
    }
    out
}

#[test]
fn a_restart_during_a_further_rerun_does_not_repeat_the_passes_before_it() {
    // Run 1 is the suite, run 2 the single rerun, runs 3 to 7 the further reruns of the own
    // script. Run 5 waits.
    let w = World::new(
        &["s91"],
        "if [ $n = 1 ]; then echo 'FAIL s91'; exit 1; fi\n\
         if [ $n = 5 ]; then while [ -e $HOLD ]; do sleep 1; done; fi\necho 'PASS s91'\n",
    );
    let d = w.start();
    let t = w.file(&d);
    wait_for("the third further rerun", 120, || w.asked().len() == 5);
    stop(d);
    let d = w.start();
    std::fs::remove_file(&w.hold).unwrap();
    wait_state(&d, t, State::Landed, 120);
    // The run in flight is taken over; the three passes before it are not made again.
    assert_eq!(w.asked().len(), 7, "{:?}", w.asked());
}

#[test]
fn a_cancelled_rerun_keeps_the_scripts_it_had_answered() {
    // The single rerun (run 2) passes s89 and waits before s90.
    let w = World::new(
        &["s91"],
        "if [ $n = 1 ]; then echo 'PASS s91'; echo 'FAIL s89'; echo 'FAIL s90'; exit 1; fi\n\
         if [ $n = 2 ]; then echo 'PASS s89'; while [ -e $HOLD ]; do sleep 1; done; fi\n\
         case \"$MASON_EXIT_ONLY\" in *s89*) echo 'PASS s89';; esac\necho 'PASS s90'\n",
    );
    let d = w.start();
    let t = w.file(&d);
    wait_for("the rerun to answer s89", 120, || {
        files(&w.s.data_dir, ".log").iter().any(|p| {
            p.to_string_lossy().contains("-r-exit")
                && std::fs::read_to_string(p).is_ok_and(|t| t.contains("PASS s89"))
        })
    });
    stop(d);
    // As after an update that words the command differently: the run on record is not taken over.
    let record = files(&w.s.data_dir, "-r-exit.attempts");
    assert_eq!(record.len(), 1, "{record:?}");
    let text = std::fs::read_to_string(&record[0]).unwrap();
    let mut fields: Vec<&str> = text.trim_end().split('\t').collect();
    fields[1] = "another-command";
    std::fs::write(&record[0], fields.join("\t") + "\n").unwrap();
    let d = w.start();
    wait_state(&d, t, State::Landed, 120);
    std::fs::remove_file(&w.hold).unwrap();
    let asked = w.asked();
    assert!(
        asked[2].contains("s90.sh") && !asked[2].contains("s89.sh"),
        "{asked:?}"
    );
}

fn verdict(cwd: &Path, id: &str, red: Option<&str>) -> KeptVerdict {
    KeptVerdict {
        pass: 1,
        tree: "TREE".into(),
        id: id.into(),
        script: script_hash(cwd, id),
        red: red.map(str::to_string),
    }
}

#[test]
fn only_scripts_without_a_verdict_for_this_tree_and_text_run_again() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path();
    std::fs::create_dir_all(cwd.join("scripts/exit")).unwrap();
    for id in ["s1", "s2", "s3"] {
        std::fs::write(cwd.join(format!("scripts/exit/{id}.sh")), id).unwrap();
    }
    let kept = [
        verdict(cwd, "s1", None),
        verdict(cwd, "s2", Some("s2 (over 900 s)")),
    ];
    let asked: Vec<String> = ["s1", "s2", "s3"].map(String::from).to_vec();
    let left = |pass, tree| rerun_left(&kept, pass, tree, cwd, &asked);
    let (red, run) = left(1, "TREE");
    assert_eq!(red, ["s2 (over 900 s)"]);
    assert_eq!(run, ["s3"]);
    // Another pass or another tree has no verdict yet.
    assert_eq!(left(2, "TREE").1, asked);
    assert_eq!(left(1, "OTHER").1, asked);
    // A script whose text changed runs again.
    std::fs::write(cwd.join("scripts/exit/s1.sh"), "changed").unwrap();
    assert_eq!(left(1, "TREE").1, ["s1", "s3"]);
}
