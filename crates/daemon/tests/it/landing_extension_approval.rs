// SPDX-License-Identifier: GPL-3.0-or-later

//! A landing batch whose suite is read by an extension parser the owner has not approved waits
//! for the approval: nothing runs, nobody is sent back, and the lane is free (decision 4776).

use crate::support;
use mason_core::*;
use mason_daemon::plugins::{record_approval, scan_commit, Approval};
use support::lw::*;
use support::*;

const DEFINITION: &str = r#"schema = 1
start = "develop"

[step.develop]
type = "agent"
category = "developing"
next = "land"

[step.land]
type = "landing"
category = "landing"
on_red = "develop"
max_rounds = 3

[impact]
"a/**" = ["alpha"]
"b/**" = ["beta"]

[suite.alpha]
command = "sh read.sh"
parser = "plugin:lines"
min_tests = 1
level = "unit"

[suite.beta]
command = "sh checks.sh beta"
parser = "tap"
min_tests = 1
level = "unit"
"#;

const MANIFEST: &str = "name = \"lines\"\nversion = \"1.0.0\"\nprotocol = 3\n\
    provides = [\"parser:lines\"]\nrun = \"python3 parser.py\"\n";
const MANIFEST_PATH: &str = ".mason/extensions/lines/manifest.toml";

/// Reads `PASS name` lines.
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
const PARSER_PATH: &str = ".mason/extensions/lines/parser.py";

const TOML: &str = "window = \"60s\"\nmax_size = 1\nparallel = 1\n\
    [[tier]]\nname = \"batch\"\nsuites = [\"alpha\", \"beta\"]\n";

/// A world whose `alpha` runs `read`; each run of it adds a line to `runs` beside the world.
fn world_of(max_size: usize, before: &str) -> (W, std::path::PathBuf, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let runs = dir.path().join("runs");
    let read = format!(
        "#!/bin/sh\necho run >> '{}'\n{before}echo 'PASS a'\n",
        runs.display()
    );
    let toml = TOML.replace("max_size = 1", &format!("max_size = {max_size}"));
    let w = world(
        &toml,
        &[
            (".mason/mason.toml", DEFINITION),
            (MANIFEST_PATH, MANIFEST),
            (PARSER_PATH, PARSER),
            ("read.sh", &read),
        ],
    );
    (w, runs, dir)
}

/// The base branch's commit, fetched now: a push is not seen until then.
fn tip(w: &W) -> String {
    let pid = w.d.project_id_by_name("scratch").unwrap();
    w.d.fetch_remote(pid).unwrap();
    let p = w.d.project(pid).unwrap();
    mason_landing::git::rev_parse(&p.path, &p.base_ref()).unwrap()
}

fn approve(w: &W) {
    let tip = tip(w);
    let pid = w.d.project_id_by_name("scratch").unwrap();
    let path = w.d.project(pid).unwrap().path.clone();
    let hash = scan_commit(&path, &tip).get("lines").unwrap().hash.clone();
    record_approval(
        &w.s.config_dir,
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

fn cards(w: &W) -> usize {
    mason_daemon::attention::alerts_now(&w.d)
        .iter()
        .filter(|(k, _, _)| k.starts_with("extension-approval:"))
        .count()
}

fn waits_for_approval(w: &W, t: TaskId) -> bool {
    matches!(
        &task_of(&w.d, t).activity,
        Activity::Waiting(WaitReason::On(on)) if mason_daemon::plugins::is_approval_wait(on)
    )
}

fn waiting(w: &W, t: TaskId) {
    wait_for_reporting(
        "the approval wait",
        120,
        || waits_for_approval(w, t),
        || describe_task(&w.d, t),
    );
}

fn lands(w: &W, t: TaskId) {
    wait_for_reporting(
        "the task to land",
        240,
        || w.landed(t),
        || describe_task(&w.d, t),
    );
}

#[test]
fn a_batch_whose_suite_parser_is_unapproved_waits_and_sends_nobody_back() {
    let (w, runs, _dir) = world_of(1, "");
    let t = w.task("a", &[("a/one.txt", "1")]);
    waiting(&w, t);
    assert_eq!(cards(&w), 1);
    assert_eq!(state_of(&w.d, t), State::Landing);
    assert!(w.sent_back(t).is_none());
    assert!(!runs.exists(), "no suite run is wasted");
}

#[test]
fn a_batch_of_three_waits_on_one_extension_and_raises_one_alert() {
    let (w, _runs, _dir) = world_of(3, "");
    let tasks: Vec<TaskId> = (1..=3)
        .map(|i| w.task(&format!("a{i}"), &[(&format!("a/{i}.txt"), "1")]))
        .collect();
    for t in &tasks {
        waiting(&w, *t);
    }
    assert_eq!(cards(&w), 1);
}

#[test]
fn the_batch_lands_once_the_parser_is_approved() {
    let (w, runs, _dir) = world_of(1, "");
    let t = w.task("a", &[("a/one.txt", "1")]);
    waiting(&w, t);
    approve(&w);
    lands(&w, t);
    assert!(w.sent_back(t).is_none());
    assert!(w.on_main("a/one.txt"));
    assert!(runs.exists());
    assert_eq!(cards(&w), 0);
}

#[test]
fn a_batch_that_does_not_need_the_suite_lands_while_another_waits() {
    let (w, _runs, _dir) = world_of(1, "");
    let held = w.task("a", &[("a/one.txt", "1")]);
    waiting(&w, held);
    let other = w.task("b", &[("b/two.txt", "2")]);
    lands(&w, other);
    assert!(
        waits_for_approval(&w, held),
        "{}",
        describe_task(&w.d, held)
    );
    assert!(w.sent_back(held).is_none());
    approve(&w);
    lands(&w, held);
    assert!(w.on_main("a/one.txt") && w.on_main("b/two.txt"));
}

#[test]
fn an_approval_withdrawn_during_the_run_is_a_wait_not_a_red() {
    let dir = tempfile::tempdir().unwrap();
    let (started, go) = (dir.path().join("started"), dir.path().join("go"));
    let hold = format!(
        "touch '{}'\nwhile [ ! -e '{}' ]; do sleep 0.1; done\n",
        started.display(),
        go.display()
    );
    let (w, _runs, _dir) = world_of(1, &hold);
    approve(&w);
    let t = w.task("a", &[("a/one.txt", "1")]);
    wait_for("the suite to run", 120, || started.exists());
    let changed = format!("{PARSER}# changed\n");
    w.s.push_files(&[(PARSER_PATH, &changed)], "change the parser");
    tip(&w);
    std::fs::write(&go, "").unwrap();
    waiting(&w, t);
    assert!(w.sent_back(t).is_none(), "not judged red");
    approve(&w);
    lands(&w, t);
    assert!(w.sent_back(t).is_none());
}

#[test]
fn a_refused_extension_ends_the_landing_wait() {
    let (w, runs, _dir) = world_of(1, "");
    let t = w.task("a", &[("a/one.txt", "1")]);
    waiting(&w, t);
    // The extension no longer provides the parser: nothing an approval would change.
    let other = MANIFEST.replace("parser:lines", "parser:other");
    w.s.push_files(&[(MANIFEST_PATH, &other)], "remove the parser");
    tip(&w);
    wait_for_reporting(
        "the ordinary rules to apply",
        240,
        || w.sent_back(t).is_some(),
        || describe_task(&w.d, t),
    );
    assert!(runs.exists());
    assert_eq!(cards(&w), 0);
}
