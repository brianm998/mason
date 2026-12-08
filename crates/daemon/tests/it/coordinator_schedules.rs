// SPDX-License-Identifier: GPL-3.0-or-later

//! #2011: with `[nodes] coordinator_only` and no node, a due command schedule records that it
//! waits for a node and runs nothing in the checkout; `runs_here = true` runs it here and
//! `mason health` says so. A marker file the command would create shows whether it ran.

use crate::support::*;
use mason_daemon::schedule;
use mason_daemon::Daemon;
use serde_json::json;
use std::path::Path;
use std::sync::Arc;

const T0: u64 = 1_800_000_000_000;
const NAME: &str = "scratch/cmd";

fn world(marker: &Path, more: &str) -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new("true", json!({"steps": {}}));
    std::fs::write(
        s.config_dir.join("daemon.toml"),
        "[nodes]\nenabled = true\ncoordinator_only = true\n",
    )
    .unwrap();
    s.write_project(
        "scratch",
        "true",
        &format!(
            "\n[schedule.cmd]\nkind = \"command\"\nevery = \"1h\"\ntimeout = \"1s\"\n\
             command = {:?}\n{more}\n",
            format!("touch {}", marker.display())
        ),
    );
    let d = s.start();
    wait_for("the switch to be read", 30, || {
        mason_daemon::place::coordinator_only(&d)
    });
    (s, d)
}

fn run(d: &Arc<Daemon>) -> String {
    let pid = d.project_id_by_name("scratch").unwrap();
    let pc = d.project(pid).unwrap().clone();
    let spec = pc
        .schedules()
        .into_iter()
        .find(|s| s.name == "cmd")
        .unwrap();
    schedule::run_at(d, &pc, &spec, T0)
}

#[test]
fn with_no_node_a_command_schedule_waits_and_nothing_runs_in_the_checkout() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("ran");
    let (_s, d) = world(&marker, "");
    let said = run(&d);
    assert!(said.contains("waiting for a node"), "{said}");
    assert!(said.contains("coordinator_only"), "{said}");
    assert!(!marker.exists(), "the command ran on the coordinator");
    let row = d.store.schedule(NAME).unwrap().unwrap();
    assert_eq!(row.failures, 0, "waiting is not a failure");
    assert!(row.last_status.contains("waiting for a node"), "{row:?}");
}

#[test]
fn runs_here_keeps_a_light_command_on_this_mac_and_health_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("ran");
    let (_s, d) = world(&marker, "runs_here = true");
    let said = run(&d);
    assert!(said.starts_with("ok"), "{said}");
    assert!(marker.exists(), "the opted-in command did not run here");
    let h = mason_daemon::introspect::health(&d);
    let line = h["schedules"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == NAME)
        .map(|r| r["runs_here_line"].clone())
        .unwrap();
    assert!(line.as_str().unwrap().contains("runs_here"), "{line}");
}
