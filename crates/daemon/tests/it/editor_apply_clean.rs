// SPDX-License-Identifier: GPL-3.0-or-later

//! Applying an edit of one setting through the editor: only that file changes, final
//! newlines survive, the draft is clean afterwards, and the commit carries the
//! repository's identity and a sign-off.

use crate::support;
use mason_core::*;
use mason_daemon::editor;
use serde_json::json;
use support::lw::*;
use support::*;

fn sh_raw(cwd: &std::path::Path, args: &[&str]) -> String {
    let o = std::process::Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .unwrap();
    String::from_utf8_lossy(&o.stdout).into_owned()
}

#[test]
fn applying_a_landing_edit_touches_only_landing_and_leaves_a_clean_draft() {
    let w = world("mode = \"direct\"\nwindow = \"30s\"\n", &[]);
    let pid = w.d.project_id_by_name("scratch").unwrap();
    let who = w.d.cfg.owner_names[0].clone();
    sh(&w.s.repo, &["config", "user.name", "Repo Person"]);
    sh(&w.s.repo, &["config", "user.email", "repo@example.test"]);
    editor::operate(
        &w.d,
        pid,
        &json!({"op": "landing_set", "key": "max_size", "value": 12}),
    )
    .unwrap();
    assert_eq!(editor::model(&w.d, pid, "")["dirty"], true);
    let v = editor::apply(&w.d, pid, &who, "Bigger batches").unwrap();
    assert_eq!(v["applied"], true);
    let changed = sh(&w.s.origin, &["diff", "--name-only", "main~1", "main"]);
    assert_eq!(changed.trim(), ".mason/landing.toml", "{changed}");
    for f in [".mason/mason.toml", ".mason/landing.toml"] {
        let raw = sh_raw(&w.s.origin, &["show", &format!("main:{f}")]);
        assert!(raw.ends_with('\n'), "{f} keeps its final newline");
    }
    assert_eq!(
        editor::model(&w.d, pid, "")["dirty"],
        false,
        "no draft changes after apply"
    );
    let msg = sh(
        &w.s.origin,
        &["log", "-1", "--format=%an <%ae>%n%B", "main"],
    );
    assert!(msg.contains("Repo Person <repo@example.test>"), "{msg}");
    assert!(
        msg.contains("Signed-off-by: Repo Person <repo@example.test>"),
        "{msg}"
    );
    assert!(msg.contains("Edited in the MASON monitor by"), "{msg}");
}
