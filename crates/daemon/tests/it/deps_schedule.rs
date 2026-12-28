// SPDX-License-Identifier: GPL-3.0-or-later

//! s1419: a `kind = "deps"` schedule on a real daemon and a fixture project. The command prints
//! a list committed to the base; one task is filed per group, and a group task whose branch
//! conflicts with the base is filed again.

use crate::support;
use mason_core::*;
use mason_daemon::Daemon;
use serde_json::json;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use support::*;

const TITLE: &str = "Dependency updates: cargo, patch";

fn schedule(extra: &str) -> String {
    format!(
        "[schedule.deps]\nkind = \"deps\"\nevery = \"weekly\"\ncommand = \"echo noise >&2; cat deps.tsv\"\n{extra}"
    )
}

/// A release of `name`, `days` old.
fn release(name: &str, days: u64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    format!(
        "cargo\t{name}\t1.0.0\t1.0.1\t{}\thttps://example.com/{name}\n",
        now - days * 86_400
    )
}

fn world(extra: &str, list: &str) -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new("true", json!({}));
    s.write_project("scratch", "true", &schedule(extra));
    s.push_files(&[("deps.tsv", list), ("Cargo.toml", "one\n")], "fixture");
    let d = s.start();
    (s, d)
}

fn run(d: &Arc<Daemon>) -> String {
    mason_daemon::introspect::run_now(d, "scratch/deps").unwrap()
}

/// The group's tasks, oldest first.
fn group_tasks(d: &Arc<Daemon>) -> Vec<Task> {
    let w = d.world().unwrap();
    w.tasks
        .values()
        .filter(|t| t.title == TITLE)
        .cloned()
        .collect()
}

#[test]
fn one_grouped_task_is_proposed_for_the_release_old_enough() {
    let list = format!("{}{}", release("young", 3), release("settled", 10));
    let (_s, d) = world("", &list);
    let said = run(&d);
    assert!(said.contains("1 too young"), "{said}");
    assert!(said.contains("proposed #"), "{said}");
    assert_eq!(d.world().unwrap().tasks.len(), 1, "{said}");
    let t = &group_tasks(&d)[0];
    assert_eq!(t.state, State::Proposed);
    assert_eq!(t.priority, Priority::Normal);
    assert!(t.body.contains("`settled` 1.0.0 -> 1.0.1"), "{}", t.body);
    assert!(t.body.contains("https://example.com/settled"), "{}", t.body);
    assert!(!t.body.contains("young"), "{}", t.body);
    // The open task stands: a second run files nothing.
    let again = run(&d);
    assert!(again.contains("filed nothing"), "{again}");
    assert_eq!(d.world().unwrap().tasks.len(), 1);
}

#[test]
fn a_level_named_in_queue_is_filed_as_queued() {
    let (_s, d) = world("queue = [\"patch\"]\n", &release("settled", 10));
    let said = run(&d);
    assert!(said.contains("queued #"), "{said}");
    let tasks = group_tasks(&d);
    assert_eq!(tasks.len(), 1, "{said}");
    assert_ne!(tasks[0].state, State::Proposed);
}

#[test]
fn a_malformed_line_fails_the_run_and_files_nothing() {
    let list = format!("{}cargo\tbroken\n", release("settled", 10));
    let (_s, d) = world("", &list);
    let said = run(&d);
    assert!(said.starts_with("failed:"), "{said}");
    assert!(said.contains("line 2:"), "{said}");
    assert!(d.world().unwrap().tasks.is_empty(), "{said}");
}

#[test]
fn a_conflicted_group_task_is_filed_again_and_a_clean_one_is_left_alone() {
    let (s, d) = world("", &release("settled", 10));
    run(&d);
    let first = group_tasks(&d)[0].id;
    let pid = d.project_id_by_name("scratch").unwrap();
    let branch = d.project(pid).unwrap().branch(first.0);
    // The task's work, as a branch off the base.
    sh(&s.repo, &["fetch", "-q", "origin"]);
    sh(&s.repo, &["checkout", "-q", "-b", &branch, "origin/main"]);
    std::fs::write(s.repo.join("Cargo.toml"), "task\n").unwrap();
    sh(&s.repo, &["commit", "-q", "-am", "update"]);
    sh(&s.repo, &["checkout", "-q", "owner-work"]);

    // The base moves elsewhere: the branch still merges.
    s.push_files(&[("other.txt", "x\n")], "elsewhere");
    let clean = run(&d);
    assert!(clean.contains("filed nothing"), "{clean}");
    assert_eq!(group_tasks(&d).len(), 1);
    assert_eq!(state_of(&d, first), State::Proposed);

    // The base moves the same line: regenerated from the base.
    s.push_files(&[("Cargo.toml", "base\n")], "same line");
    let said = run(&d);
    assert!(
        said.contains(&format!("in place of the conflicted #{first}")),
        "{said}"
    );
    assert_eq!(state_of(&d, first), State::Canceled);
    let tasks = group_tasks(&d);
    assert_eq!(tasks.len(), 2, "{said}");
    assert_eq!(tasks[1].state, State::Proposed);
    wait_for("the conflicted branch to be deleted", 60, || {
        !mason_landing::git::branch_exists(&s.repo, &branch)
    });
}

/// #4009: MASON's own `command`, `scripts/outdated.py`, on a small tree with every ecosystem and
/// recorded registry answers, so no network.
#[cfg(unix)]
#[test]
fn masons_own_list_command_prints_lines_the_schedule_accepts() {
    let dir = tempfile::tempdir().unwrap();
    let (tree, recorded) = (dir.path().join("tree"), dir.path().join("recorded"));
    let put = |root: &std::path::Path, path: &str, text: &str| {
        let at = root.join(path);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(at, text).unwrap();
    };
    const INDEX: &str = "registry+https://github.com/rust-lang/crates.io-index";
    put(
        &tree,
        "Cargo.lock",
        &format!(
            "version = 4\n\n[[package]]\nname = \"mine\"\nversion = \"0.1.0\"\ndependencies = [\n \"dep 1.0.0+spec-1\",\n \"mason-workspace-hack\",\n]\n\n\
             [[package]]\nname = \"mason-workspace-hack\"\nversion = \"0.1.0\"\ndependencies = [\n \"hacked\",\n]\n\n\
             [[package]]\nname = \"dep\"\nversion = \"1.0.0+spec-1\"\nsource = \"{INDEX}\"\ndependencies = [\n \"transitive\",\n]\n\n\
             [[package]]\nname = \"dep\"\nversion = \"0.9.0\"\nsource = \"{INDEX}\"\n\n\
             [[package]]\nname = \"hacked\"\nversion = \"1.0.0\"\nsource = \"{INDEX}\"\n\n\
             [[package]]\nname = \"transitive\"\nversion = \"1.0.0\"\nsource = \"{INDEX}\"\n"
        ),
    );
    put(
        &tree,
        "clients/swift/Package.resolved",
        r#"{"pins":[{"identity":"swift-thing","location":"https://github.com/o/swift-thing.git","state":{"version":"1.0.0"}}],"version":3}"#,
    );
    put(
        &tree,
        "clients/compose/app/build.gradle.kts",
        "plugins {\n    kotlin(\"jvm\") version \"2.1.0\"\n}\ndependencies {\n    implementation(\"g.h:lib:1.0.0\")\n    implementation(\"androidx.bom:managed\")\n}\n",
    );
    let sha = "0123456789abcdef0123456789abcdef01234567";
    put(
        &tree,
        ".github/workflows/ci.yml",
        &format!(
            "steps:\n  - uses: o/act/sub@{sha} # v4.1.0\n  - uses: o/branch@{sha} # master\n  - uses: ./.github/actions/x\n"
        ),
    );

    let date = "2026-01-02T03:04:05.123456+00:00";
    let unix = "1767323045";
    put(
        &recorded,
        "crates.io/api/v1/crates/dep/versions",
        &format!(
            r#"{{"versions":[{{"num":"1.0.1+spec-1","created_at":"{date}","yanked":false}},
                {{"num":"1.0.2","created_at":"{date}","yanked":true}},
                {{"num":"1.1.0-rc.1","created_at":"{date}","yanked":false}},
                {{"num":"1.0.0+spec-1","created_at":"{date}","yanked":false}}]}}"#
        ),
    );
    put(
        &recorded,
        "api.github.com/repos/o/swift-thing/releases",
        r#"[{"tag_name":"1.1.0","published_at":"2026-01-02T03:04:05Z","html_url":"https://github.com/o/swift-thing/releases/tag/1.1.0"},
            {"tag_name":"1.2.0","published_at":"2026-01-02T03:04:05Z","prerelease":true}]"#,
    );
    // A notes link outside the format's characters is left out, not the release.
    put(
        &recorded,
        "api.github.com/repos/o/act/releases",
        r#"[{"tag_name":"v4.2.0","published_at":"2026-01-02T03:04:05Z","html_url":"https://example.com/a b"}]"#,
    );
    // Not on Maven Central, found in the next repository.
    put(
        &recorded,
        "repo1.maven.org/maven2/g/h/lib/maven-metadata.xml.404",
        "",
    );
    let lib = "dl.google.com/dl/android/maven2/g/h/lib";
    put(
        &recorded,
        &format!("{lib}/maven-metadata.xml"),
        "<metadata><versioning><versions><version>1.0.0</version><version>1.0.3</version></versions></versioning></metadata>",
    );
    put(
        &recorded,
        &format!("{lib}/1.0.3/lib-1.0.3.pom"),
        "Fri, 02 Jan 2026 03:04:05 GMT",
    );
    let plugin =
        "repo1.maven.org/maven2/org/jetbrains/kotlin/jvm/org.jetbrains.kotlin.jvm.gradle.plugin";
    put(
        &recorded,
        &format!("{plugin}/maven-metadata.xml"),
        "<version>2.1.0</version>",
    );

    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/outdated.py");
    let list = || {
        std::process::Command::new("python3")
            .arg("-I")
            .arg(&script)
            .arg("--recorded")
            .arg(&recorded)
            .current_dir(&tree)
            .output()
            .expect("python3 runs")
    };
    let out = list();
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success(), "{said}");
    let printed = String::from_utf8(out.stdout).unwrap();
    assert_eq!(
        printed.lines().collect::<Vec<_>>(),
        [
            format!("cargo\tdep\t1.0.0\t1.0.1\t{unix}\thttps://crates.io/crates/dep/1.0.1"),
            format!("swift\tswift-thing\t1.0.0\t1.1.0\t{unix}\thttps://github.com/o/swift-thing/releases/tag/1.1.0"),
            format!("gradle\tg.h:lib\t1.0.0\t1.0.3\t{unix}\thttps://maven.google.com/web/index.html#g.h:lib:1.0.3"),
            format!("github-actions\to/act\tv4.1.0\tv4.2.0\t{unix}\t"),
        ],
        "{said}"
    );
    assert!(said.contains("notes link"), "{said}");
    assert!(said.contains("o/branch: the version 'master'"), "{said}");
    let accepted = mason_core::deps::parse_lines(&printed).unwrap();
    assert_eq!(accepted.len(), 4);
    assert_eq!(mason_core::deps::propose(&accepted, u64::MAX, 0).len(), 4);

    // A registry that does not answer fails the whole list: nothing is printed.
    std::fs::remove_file(recorded.join("api.github.com/repos/o/act/releases")).unwrap();
    let out = list();
    assert!(!out.status.success());
    assert!(out.stdout.is_empty(), "{:?}", out.stdout);
}
