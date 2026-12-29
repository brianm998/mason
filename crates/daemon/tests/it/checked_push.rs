// SPDX-License-Identifier: GPL-3.0-or-later

//! `mason push` (#4316): a push to the base that landing did not make is linted, built and
//! tested first, and a plain push is refused by the hook. Real git, real suites; no timing is
//! asserted, every wait is for a state.

use crate::support;
use mason_core::ProjectId;
use mason_daemon::push::{install_hook, push, Report, Request, OVERRIDE_KIND};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use support::lw::*;
use support::*;

const TOML: &str = "mode = \"direct\"\nwindow = \"1s\"\nmax_size = 5\nverify = \"before\"\n\
     [[tier]]\nname = \"batch\"\nsuites = [\"alpha\", \"beta\"]\n\
     [[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n";

fn world() -> W {
    world_built_tweaked(TOML, "", &[], false, &|d| d)
}

fn pid(w: &W) -> ProjectId {
    w.d.project_id_by_name("scratch").unwrap()
}

fn origin_tip(w: &W) -> String {
    sh(&w.s.origin, &["rev-parse", "main"]).trim().to_string()
}

/// A session's worktree off the base, with `files` committed.
fn session(w: &W, files: &[(&str, &str)]) -> (PathBuf, String) {
    let dir = w.s.root.path().join("session");
    sh(&w.s.repo, &["fetch", "-q", "origin"]);
    sh(
        &w.s.repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "session",
            dir.to_str().unwrap(),
            "origin/main",
        ],
    );
    for (p, body) in files {
        let f = dir.join(p);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, body).unwrap();
    }
    sh(&dir, &["add", "-A"]);
    sh(
        &dir,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "session change",
        ],
    );
    let head = sh(&dir, &["rev-parse", "HEAD"]).trim().to_string();
    (dir, head)
}

fn request(cwd: &Path, head: &str, why: Option<&str>) -> Request {
    Request {
        cwd: cwd.to_path_buf(),
        head: head.to_string(),
        override_reason: why.map(str::to_string),
        who: "tester".into(),
    }
}

/// Push, and what was said on the way.
fn pushed(w: &W, req: &Request) -> (Report, Vec<String>) {
    let said = Mutex::new(vec![]);
    let r = push(&w.d, pid(w), req, &|l| {
        said.lock().unwrap().push(l.to_string())
    });
    (r, said.into_inner().unwrap())
}

#[test]
fn a_green_tree_is_pushed_as_the_commit_that_was_checked() {
    let w = world();
    let (dir, head) = session(&w, &[("a/x.txt", "1\n")]);
    let (r, _) = pushed(&w, &request(&dir, &head, None));
    assert!(r.pushed, "{r:?}");
    assert_eq!(r.commit, head);
    assert_eq!(origin_tip(&w), head);
    // Checked, not only pushed: lint ran and the changed product was built and tested.
    assert!(r.output.contains("lint: clean"), "{}", r.output);
    assert!(r.output.contains("alpha: the batch builds"), "{}", r.output);
    assert!(w.d.store.interventions(0).unwrap().is_empty());
}

#[test]
fn a_red_check_pushes_nothing_and_names_the_failure() {
    let w = world();
    let before = origin_tip(&w);
    let (dir, head) = session(&w, &[("a/red.alpha", "1\n")]);
    let (r, _) = pushed(&w, &request(&dir, &head, None));
    assert!(!r.pushed, "{r:?}");
    assert!(r.failed.iter().any(|f| f == "alpha"), "{r:?}");
    assert!(r.message.contains("alpha"), "{}", r.message);
    assert!(r.output.contains("alpha"), "{}", r.output);
    assert_eq!(origin_tip(&w), before);
    // An override skips the tests, never lint.
    sh(&dir, &["mv", "a/red.alpha", "a/red.lint"]);
    sh(
        &dir,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "lint red",
        ],
    );
    let head = sh(&dir, &["rev-parse", "HEAD"]).trim().to_string();
    let (r, _) = pushed(&w, &request(&dir, &head, Some("in a hurry")));
    assert!(!r.pushed, "{r:?}");
    assert!(r.failed.iter().any(|f| f == "lint"), "{r:?}");
    assert_eq!(origin_tip(&w), before);
    assert!(w.d.store.interventions(0).unwrap().is_empty());
}

#[test]
fn a_base_that_moved_is_folded_in_before_the_push() {
    let gate = std::env::temp_dir().join(format!("mason-push-gate-{}", std::process::id()));
    let entered = PathBuf::from(format!("{}.entered", gate.display()));
    std::fs::write(&gate, "").unwrap();
    let w = world();
    // The lint suite waits while the gate file is there, so the base moves during the check.
    let at = format!("{}\n", gate.display());
    let (dir, head) = session(&w, &[("gate.lint", at.as_str()), ("a/x.txt", "1\n")]);
    let (r, said) = std::thread::scope(|sc| {
        let going = sc.spawn(|| pushed(&w, &request(&dir, &head, None)));
        wait_for("the check to be in lint", 300, || entered.exists());
        // A move in a path the pushed change's suites cover: it can change the result.
        w.s.push_files(&[("a/other.txt", "2\n")], "someone else");
        std::fs::remove_file(&gate).unwrap();
        going.join().unwrap()
    });
    let _ = std::fs::remove_file(&entered);
    assert!(r.pushed, "{r:?} {said:?}");
    assert_ne!(r.commit, head);
    assert_eq!(origin_tip(&w), r.commit);
    assert!(w.on_main("a/x.txt") && w.on_main("a/other.txt"));
    assert!(
        said.iter().any(|l| l.contains("rechecking lint")),
        "{said:?}"
    );
}

#[test]
fn an_override_is_recorded_and_its_tip_is_tested_at_once() {
    let w = world();
    let (dir, head) = session(&w, &[("a/red.alpha", "1\n")]);
    let (r, _) = pushed(&w, &request(&dir, &head, Some("the fix needs it")));
    assert!(r.pushed, "{r:?}");
    assert_eq!(origin_tip(&w), head);
    let rows = w.d.store.interventions(0).unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].kind, OVERRIDE_KIND);
    assert_eq!(rows[0].reason, "the fix needs it");
    assert_eq!(rows[0].who, "tester");
    wait_for("the pushed tip to be tested", 300, || {
        w.d.store
            .postland_runs(Some("scratch"), 0, u64::MAX)
            .unwrap()
            .iter()
            .any(|run| run.tip == head)
    });
}

#[test]
fn the_hook_refuses_a_plain_push_and_lets_a_landing_through() {
    let w = world();
    let hook = w.s.repo.join(".git/hooks/pre-push");
    let text = install_hook(&hook, "main").unwrap();
    assert!(text.contains("base='main'"), "{text}");
    // Installing again is harmless; a hook that is someone else's is never replaced.
    install_hook(&hook, "main").unwrap();
    std::fs::write(w.s.repo.join(".git/hooks/other"), "#!/bin/sh\nexit 0\n").unwrap();
    let why = install_hook(&w.s.repo.join(".git/hooks/other"), "main").unwrap_err();
    assert!(why.contains("not replaced"), "{why}");

    let (dir, head) = session(&w, &[("a/x.txt", "1\n")]);
    let before = origin_tip(&w);
    let plain = std::process::Command::new("git")
        .args(["push", "origin", "HEAD:main"])
        .current_dir(&dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&plain.stderr).into_owned();
    assert!(!plain.status.success(), "{said}");
    assert!(said.contains("mason push"), "{said}");
    assert_eq!(origin_tip(&w), before);

    // `mason push` goes through, and so does MASON's own landing.
    let (r, _) = pushed(&w, &request(&dir, &head, None));
    assert!(r.pushed, "{r:?}");
    let task = w.task("lands with the hook there", &[("b/y.txt", "1\n")]);
    wait_for("the task to land", 300, || w.landed(task));
    assert!(w.on_main("b/y.txt"));
}
