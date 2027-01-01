// SPDX-License-Identifier: GPL-3.0-or-later

//! The base-red wait of a suite read by an extension parser: the base run is judged with that
//! parser, and a parser that cannot judge it leaves no verdict on the base.

use crate::support;
use mason_core::*;
use mason_daemon::plugins::{record_approval, scan_commit, Approval};
use mason_store::BaseProfile;
use serde_json::json;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use support::*;

const DEFINITION: &str = r#"schema = 1
start = "develop"

[resource.test-suite]
count = 1

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
uses = { test-suite = 1 }
suites = ["checks"]
on_red = "develop"
max_rounds = 3
next = "land"

[suite.checks]
command = "sh checks.sh"
parser = "plugin:lines"
min_tests = 3
level = "unit"

[step.land]
type = "landing"
category = "landing"
"#;

const MANIFEST: &str = "name = \"lines\"\nversion = \"1.0.0\"\nprotocol = 3\n\
    provides = [\"parser:lines\"]\nrun = \"python3 parser.py\"\n";

/// Reads `PASS name` lines; refuses output that says `GARBLED`.
const PARSER: &str = r#"import json, sys
for line in sys.stdin:
    if not line.strip():
        continue
    msg = json.loads(line)
    if "id" not in msg:
        continue
    method, reply = msg["method"], {"jsonrpc": "2.0", "id": msg["id"]}
    if method == "initialize":
        reply["result"] = {"protocol": 3, "name": "lines", "version": "1.0.0",
                           "provides": ["parser:lines"], "config_schema": {"type": "object"}}
    elif method == "parser.parse" and "GARBLED" in msg["params"]["text"]:
        reply["error"] = {"code": -32000, "message": "cannot read this output"}
    elif method == "parser.parse":
        words = [l.split(" ", 1) for l in msg["params"]["text"].splitlines()]
        reply["result"] = {"tests": [{"name": w[1], "passed": True}
                                     for w in words if len(w) == 2 and w[0] == "PASS"]}
    else:
        reply["result"] = None
    print(json.dumps(reply), flush=True)
    if method == "shutdown":
        break
"#;

const GOOD: &str = "#!/bin/sh\necho \"PASS a\"\necho \"PASS b\"\necho \"PASS c\"\n";
/// One test where three are needed.
const THIN: &str = "#!/bin/sh\necho \"PASS a\"\n";

const PARSER_PATH: &str = ".mason/extensions/lines/parser.py";

fn approve(s: &Scratch, d: &Arc<mason_daemon::Daemon>) {
    let p = project(d);
    let tip = tip(d);
    let hash = scan_commit(&p.path, &tip)
        .get("lines")
        .unwrap()
        .hash
        .clone();
    record_approval(
        &s.config_dir,
        "scratch",
        &Approval {
            name: "lines".into(),
            hash,
            by: "owner".into(),
            at_ms: 1,
        },
    )
    .unwrap();
}

fn project(d: &Arc<mason_daemon::Daemon>) -> mason_daemon::config::ProjectCfg {
    let pid = d.project_id_by_name("scratch").unwrap();
    d.project(pid).unwrap().clone()
}

/// The base branch's commit, fetched now: a push is not seen until then.
fn tip(d: &Arc<mason_daemon::Daemon>) -> String {
    let p = project(d);
    d.fetch_remote(d.project_id_by_name("scratch").unwrap())
        .unwrap();
    mason_landing::git::rev_parse(&p.path, &p.base_ref()).unwrap()
}

fn daemon(s: &Scratch) -> Arc<mason_daemon::Daemon> {
    s.start_with(|c| {
        c.env_retry = Duration::from_millis(200);
        c.base_red_poll = Duration::from_millis(200);
    })
}

/// A daemon on a base with this `checks.sh`, and an agent that makes `change`.
fn world(checks: &str, change: &str) -> (Scratch, Arc<mason_daemon::Daemon>) {
    let sh =
        format!("{change} && git add -A && git -c user.name=t -c user.email=t@t commit -qm change");
    let s = Scratch::new(
        "false",
        json!({"steps": {"develop": [json!([
            {"sh": sh},
            {"call": {"tool": "submit_change", "args": {"summary": "change", "head": "$HEAD"}}}
        ])]}}),
    );
    s.push_files(
        &[
            (".mason/mason.toml", DEFINITION),
            (".mason/extensions/lines/manifest.toml", MANIFEST),
            (PARSER_PATH, PARSER),
            ("checks.sh", checks),
        ],
        "project setup",
    );
    let d = daemon(&s);
    approve(&s, &d);
    (s, d)
}

fn file(d: &Arc<mason_daemon::Daemon>) -> TaskId {
    let t = file_task_as(d, "Waits", "Please do it.", true, TrustSource::Owner, false);
    wait_for("the base-red wait", 120, || {
        d.store.base_red(t.0).unwrap().is_some()
    });
    t
}

/// A task that waits because the suite proves too little at its base as on its branch.
fn waiting() -> (Scratch, Arc<mason_daemon::Daemon>, TaskId) {
    let (s, d) = world(THIN, "echo hi > hello.txt");
    let t = file(&d);
    (s, d, t)
}

fn stored(d: &Arc<mason_daemon::Daemon>, base: &str) -> Option<BaseProfile> {
    d.store.baseline_profile(base, "checks").unwrap()
}

#[test]
fn a_green_base_read_by_the_extension_parser_ends_the_wait() {
    let (s, d, t) = waiting();
    s.push_files(&[("checks.sh", GOOD)], "mend the base");
    wait_state(&d, t, State::Landed, 120);
    assert!(d.store.base_red(t.0).unwrap().is_none());
}

#[test]
fn an_approval_given_after_the_base_moved_lets_the_wait_end() {
    let (s, d, t) = waiting();
    let changed = format!("{PARSER}# changed\n");
    s.push_files(
        &[(PARSER_PATH, &changed), ("checks.sh", GOOD)],
        "mend the base and change the parser",
    );
    let mended = tip(&d);
    // The base-red wait becomes the approval wait, with the owner's alert.
    wait_for("the approval alert", 120, || alerted(&d, t));
    assert_eq!(stored(&d, &mended), None, "no verdict without the parser");
    assert_eq!(state_of(&d, t), State::Testing, "not blamed, not passed");
    assert!(d.store.base_red(t.0).unwrap().is_none());
    approve(&s, &d);
    wait_state(&d, t, State::Landed, 120);
}

#[test]
fn a_base_the_parser_cannot_read_is_run_once_and_not_stored() {
    let (s, d, t) = waiting();
    let runs = s.root.path().join("base-runs");
    // Only the runs at the base count: the filed fix task runs the suite in its own worktree.
    let garbled = format!(
        "#!/bin/sh\ncase $PWD in */base-checks) echo run >> '{}';; esac\necho GARBLED\n",
        runs.display()
    );
    s.push_files(&[("checks.sh", &garbled)], "garble the base");
    let tip = tip(&d);
    let count = |p: &Path| std::fs::read_to_string(p).map_or(0, |t| t.lines().count());
    wait_for("the run at the new base", 120, || count(&runs) == 1);
    // Several polls: the same base and parser are not run again.
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(count(&runs), 1);
    assert_eq!(stored(&d, &tip), None);
    assert_eq!(state_of(&d, t), State::Testing);
    s.push_files(&[("checks.sh", GOOD)], "mend the base");
    wait_state(&d, t, State::Landed, 120);
}

/// A wrong row an earlier build stored (a green base kept as proving nothing) holds a task whose
/// own run proves nothing. A restart drops it once and the waiting task looks at that base again,
/// although the base has not moved. The base is green, so the task's red is its own.
#[test]
fn a_restart_drops_the_wrong_row_and_the_tasks_own_red_sends_it_back() {
    let thin = format!("printf '%s' '{THIN}' > checks.sh");
    let (s, d) = world(GOOD, &thin);
    let base = tip(&d);
    let wrong = BaseProfile {
        names: vec!["a".into()],
        executed: 1,
        vacuous: true,
        ..Default::default()
    };
    d.store
        .put_baseline_profile(&base, "checks", &wrong, 1)
        .unwrap();
    let t = file(&d);
    let marker = d.cfg.data_dir.join("extension-parser-base-reds.dropped");
    d.shut_down();
    drop(d);
    // The build that wrote the row had not made the drop.
    let _ = std::fs::remove_file(&marker);
    let d = daemon(&s);
    wait_for("the send-back", 120, || {
        steps_run(&d, t).iter().filter(|s| *s == "develop").count() >= 2
    });
    assert!(d.store.base_red(t.0).unwrap().is_none());
    assert!(stored(&d, &base).is_some_and(|p| !p.vacuous && p.executed == 3));
    assert!(marker.exists(), "done once");
}

fn alerted(d: &Arc<mason_daemon::Daemon>, t: TaskId) -> bool {
    let key = format!("extension-approval:{}", t.0);
    mason_daemon::attention::alerts_now(d)
        .iter()
        .any(|(k, _, _)| *k == key)
}

fn develop_runs(d: &Arc<mason_daemon::Daemon>, t: TaskId) -> usize {
    steps_run(d, t).iter().filter(|s| *s == "develop").count()
}

/// A task filed while the parser is not approved, once it waits for the approval. Each run of
/// the suite adds a line to the returned file.
fn unapproved() -> (
    Scratch,
    Arc<mason_daemon::Daemon>,
    TaskId,
    tempfile::TempDir,
) {
    let runs = tempfile::tempdir().unwrap();
    let checks = format!(
        "{GOOD}echo run >> '{}'\n",
        runs.path().join("runs").display()
    );
    let (s, d) = world(&checks, "echo hi > hello.txt");
    // Take the approval away again: new parser bytes on the base.
    let changed = format!("{PARSER}# changed\n");
    s.push_files(&[(PARSER_PATH, &changed)], "change the parser");
    tip(&d);
    let t = file_task_as(
        &d,
        "Waits",
        "Please do it.",
        true,
        TrustSource::Owner,
        false,
    );
    wait_for("the approval alert", 120, || alerted(&d, t));
    (s, d, t, runs)
}

#[test]
fn an_unapproved_parser_makes_the_task_wait_and_the_approval_runs_the_suite() {
    let (s, d, t, runs) = unapproved();
    assert_eq!(state_of(&d, t), State::Testing);
    assert_eq!(develop_runs(&d, t), 1, "no send-back, no round spent");
    assert!(!runs.path().join("runs").exists(), "no run is wasted");
    // The wait is found again after a restart.
    d.shut_down();
    drop(d);
    let d = daemon(&s);
    wait_for("the approval alert again", 120, || alerted(&d, t));
    assert!(!runs.path().join("runs").exists());
    approve(&s, &d);
    wait_state(&d, t, State::Landed, 120);
    assert_eq!(develop_runs(&d, t), 1);
}

#[test]
fn a_skip_ends_the_wait_for_the_parsers_approval() {
    let (_s, d, t, _runs) = unapproved();
    mason_daemon::suites::skip(&d, t, "suite:checks", "not now", "owner", false).unwrap();
    wait_state(&d, t, State::Landed, 120);
    // The test step never ran it: its notes say so. (Landing and debts may run it later.)
    let notes = std::fs::read_to_string(d.task_dir(t).join("test-notes.txt")).unwrap_or_default();
    assert!(notes.contains("checks: skipped"), "{notes}");
    assert!(!alerted(&d, t));
}

#[test]
fn dropping_the_suite_ends_the_wait_for_the_parsers_approval() {
    let (s, d, t, _runs) = unapproved();
    let other =
        "[suite.other]\ncommand = \"echo 'ok 1 - a'\"\nparser = \"tap\"\nmin_tests = 0\nlevel = \"unit\"\n";
    let dropped = DEFINITION.replace(r#"suites = ["checks"]"#, r#"suites = ["other"]"#) + other;
    s.push_files(&[(".mason/mason.toml", &dropped)], "drop the suite");
    wait_for("the wait to end", 120, || !alerted(&d, t));
    wait_state(&d, t, State::Landed, 120);
    assert_eq!(develop_runs(&d, t), 1);
}

#[test]
fn a_cancel_ends_the_wait_for_the_parsers_approval() {
    let (_s, d, t, _runs) = unapproved();
    d.emit(EventKind::Canceled {
        task: t,
        delete_branch: false,
    })
    .unwrap();
    wait_state(&d, t, State::Canceled, 120);
    assert!(!alerted(&d, t));
}

/// The base changes the parser while the suite runs: its red says only that the parser is not
/// approved, so the task is not sent back for it.
#[test]
fn a_parser_changed_while_the_suite_runs_sends_nothing_back() {
    let dir = tempfile::tempdir().unwrap();
    let (started, go) = (dir.path().join("started"), dir.path().join("go"));
    let checks = format!(
        "{GOOD}touch '{}'\nwhile [ ! -e '{}' ]; do sleep 0.1; done\n",
        started.display(),
        go.display()
    );
    let (s, d) = world(&checks, "echo hi > hello.txt");
    let t = file_task_as(
        &d,
        "Waits",
        "Please do it.",
        true,
        TrustSource::Owner,
        false,
    );
    wait_for("the suite to run", 120, || started.exists());
    let changed = format!("{PARSER}# changed\n");
    s.push_files(&[(PARSER_PATH, &changed)], "change the parser");
    tip(&d);
    std::fs::write(&go, "").unwrap();
    wait_for("the approval alert", 120, || alerted(&d, t));
    assert_eq!(develop_runs(&d, t), 1, "not sent back");
    approve(&s, &d);
    wait_state(&d, t, State::Landed, 120);
    assert_eq!(develop_runs(&d, t), 1);
}
