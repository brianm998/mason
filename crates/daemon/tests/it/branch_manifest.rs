// SPDX-License-Identifier: GPL-3.0-or-later

//! #1988: a branch's extension manifest is read only from the base once it lands, so the test
//! step parses it with the running daemon first. A manifest this build refuses is a red that
//! names the file and the refusal, and no command of the step runs. A valid change passes.

use crate::support;
use mason_core::*;
use serde_json::{json, Value};
use support::*;

const DEF: &str = r#"schema = 1
start = "develop"

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
command = "echo COMMAND-RAN; exit 0"
max_rounds = 1
on_red = "develop"
next = "land"

[step.land]
type = "landing"
category = "landing"
"#;

fn develop(manifest: &str) -> Value {
    let dir = ".mason/extensions/ext";
    json!([
        {"sh": format!(
            "mkdir -p {dir} && printf '%s\\n' '{manifest}' > {dir}/manifest.toml && \
             printf '#!/bin/sh\\n' > {dir}/n.sh && git add -A && \
             git -c user.name=t -c user.email=t@t commit -qm ext")},
        {"call": {"tool": "submit_change", "args": {"summary": "ext", "head": "$HEAD"}}}
    ])
}

fn world(manifest: &str) -> (Scratch, std::sync::Arc<mason_daemon::Daemon>) {
    let s = Scratch::new("true", json!({"steps": {"develop": [develop(manifest)]}}));
    s.write_project(
        "scratch",
        "true",
        "auto_retry = false\nprotect_minimal = false\n",
    );
    s.push_files(&[(".mason/mason.toml", DEF)], "project setup");
    let d = s.start();
    (s, d)
}

const REFUSED: &str = r#"name = "ext"
version = "1.0.0"
protocol = 3
provides = ["bogus:x"]
run = "./n.sh""#;

const FINE: &str = r#"name = "ext"
version = "1.0.0"
protocol = 3
provides = ["notice:x"]
run = "./n.sh""#;

#[test]
fn a_manifest_this_daemon_refuses_is_red_with_the_file_and_the_refusal_and_runs_nothing() {
    let (_s, d) = world(REFUSED);
    let t = file_task(&d, "Add a refused extension");
    wait_state(&d, t, State::Failed, 600);
    let h = std::fs::read_to_string(d.task_dir(t).join("feedback-history.txt")).unwrap_or_default();
    assert!(
        h.contains(".mason/extensions/ext/manifest.toml")
            && h.contains("is not something a plugin can provide"),
        "{h}"
    );
    assert!(!h.contains("COMMAND-RAN"), "{h}");
}

#[test]
fn a_manifest_this_daemon_accepts_passes_the_check() {
    let (_s, d) = world(FINE);
    let t = file_task(&d, "Add a fine extension");
    wait_state(&d, t, State::Landed, 600);
}
