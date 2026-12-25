// SPDX-License-Identifier: GPL-3.0-or-later

//! `.mason/release.toml` in the editor's file set: read from the base commit, kept through
//! an apply, and an apply refuses text that does not parse, naming the line and field.

use crate::support;
use mason_core::*;
use mason_daemon::config::ReleaseCfg;
use mason_daemon::editor;
use serde_json::json;
use support::lw::*;
use support::*;

const GOOD: &str = r#"# SPDX-License-Identifier: GPL-3.0-or-later
schema = 1

[[train]]
name = "scratch"
tag = "v{version}-{build}"
provider = "script"

[train.build]
input = "BUILD"

[train.script]
command = "scripts/release.sh"
"#;

fn pid(w: &W) -> ProjectId {
    w.d.project_id_by_name("scratch").unwrap()
}

fn owner(w: &W) -> String {
    w.d.cfg.owner_names[0].clone()
}

fn insert(w: &W) {
    editor::operate(&w.d, pid(w), &json!({"op": "insert_step", "after": "develop", "name": "lint", "type": "command", "category": "developing", "fields": {"command": "true"}})).unwrap();
}

fn draft_release(w: &W) -> String {
    w.d.with_draft(pid(w), |st| st.current().release.clone())
        .unwrap()
}

#[test]
fn the_draft_reads_release_toml_from_the_base_commit() {
    let w = world(
        "mode = \"direct\"\nwindow = \"30s\"\n",
        &[(".mason/release.toml", GOOD)],
    );
    // The file is read byte for byte, final newline included.
    assert_eq!(draft_release(&w), GOOD);
    let w = world("mode = \"direct\"\nwindow = \"30s\"\n", &[]);
    assert_eq!(draft_release(&w), "", "no file reads as empty");
}

#[test]
fn applying_keeps_a_valid_release_toml() {
    let w = world(
        "mode = \"direct\"\nwindow = \"30s\"\n",
        &[(".mason/release.toml", GOOD)],
    );
    insert(&w);
    editor::apply(&w.d, pid(&w), &owner(&w), "Add lint").unwrap();
    assert_eq!(
        sh(&w.s.origin, &["show", "main:.mason/release.toml"]).trim_end(),
        GOOD.trim_end()
    );
}

#[test]
fn applying_refuses_a_release_toml_with_problems_and_names_them() {
    let bad = GOOD.replace("v{version}-{build}", "v{version}");
    let w = world(
        "mode = \"direct\"\nwindow = \"30s\"\n",
        &[(".mason/release.toml", &bad)],
    );
    insert(&w);
    let (code, why) = editor::apply(&w.d, pid(&w), &owner(&w), "x").unwrap_err();
    assert_eq!(code, 422);
    assert!(
        why.contains("release.toml:6: train[0].tag:") && why.contains("{build}"),
        "{why}"
    );
}

#[test]
fn a_reload_applies_an_edit_of_release_steps_alone() {
    let s = Scratch::new("true", happy_script());
    let file = s.config_dir.join("projects/scratch.toml");
    let text = std::fs::read_to_string(&file).unwrap();
    let release = "\n[release]\nkind = \"github-actions\"\nrepo = \"o/r\"\ntoken = \"env:T\"\n\
                   workflows = [\"release.yml\"]\n[release.steps]\n\"Old draft\" = \"draft\"\n";
    std::fs::write(&file, format!("{text}{release}")).unwrap();
    let d = s.start();
    let pid = d.project_id_by_name("scratch").unwrap();
    let steps = || match &d.project(pid).unwrap().services.release {
        Some(ReleaseCfg::GithubActions { train, .. }) => train.steps.clone(),
        other => panic!("{other:?}"),
    };
    assert_eq!(steps(), [("Old draft".to_string(), "draft".to_string())]);
    let edited = std::fs::read_to_string(&file)
        .unwrap()
        .replace("Old draft", "Upload installers");
    std::fs::write(&file, edited).unwrap();
    assert_eq!(d.reload_registration("scratch").unwrap(), ["release"]);
    assert_eq!(steps()[0].0, "Upload installers");
}
