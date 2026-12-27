// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 2495: in a `holds = "owner"` project the owner is asked before the test step, not at
//! landing. The test command writes `started` and then blocks until `go` exists, so "no test run
//! started" and "the branch moved while it ran" are file states, never timings.

use crate::support;
use mason_core::*;
use mason_daemon::selfguard;
use std::path::{Path, PathBuf};
use support::lw::*;
use support::*;

const GATE: &str = "crates/testing/src/verdict.rs";

struct Fx {
    w: W,
    dir: tempfile::TempDir,
}

impl Fx {
    fn file(&self, n: &str) -> PathBuf {
        self.dir.path().join(n)
    }
}

fn fixture() -> Fx {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().display().to_string();
    let cmd = format!("touch {p}/started; while [ ! -f {p}/go ] && kill -0 {owner} 2>/dev/null; do sleep 0.1; done", owner = std::process::id());
    let w = world_full(
        "mode = \"direct\"\nwindow = \"0s\"\n",
        &|_| "[self]\nholds = \"owner\"\nreview = \"owner\"\n".to_string(),
        &[(GATE, "// the verdict\n"), ("docs/notes.md", "notes\n")],
        &cmd,
        true,
    );
    Fx { w, dir }
}

fn owner(w: &W) -> String {
    w.d.cfg.owner_names[0].clone()
}

fn commit_all(dir: &Path, msg: &str) {
    sh(dir, &["add", "-A"]);
    sh(
        dir,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            msg,
        ],
    );
}

fn write(dir: &Path, files: &[(&str, &str)]) {
    for (p, body) in files {
        let f = dir.join(p);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, body).unwrap();
    }
}

/// A task that starts at its test step with a branch carrying `files`.
pub(crate) fn task_at_test(w: &W, files: &[(&str, &str)]) -> TaskId {
    let t = file_task_as(&w.d, "edit a verdict", "x", true, TrustSource::Owner, false);
    let pid = w.d.project_id_by_name("scratch").unwrap();
    let br = format!("mason/scratch/t{}", t.0);
    let tmp = w.s.root.path().join(format!("mk{}", t.0));
    retry_git(&w.s.repo, &["fetch", "-q", "origin"]);
    add_worktree(&w.s.repo, &br, &tmp);
    write(&tmp, files);
    commit_all(&tmp, "the change");
    retry_git(
        &w.s.repo,
        &["worktree", "remove", "--force", tmp.to_str().unwrap()],
    );
    let def = w.d.current_def(pid);
    w.d.emit(EventKind::Admitted {
        task: t,
        entry: Some(Entry {
            def: def.hash.clone(),
            step: "test".into(),
            state: State::Testing,
            route: Route::Flag,
        }),
    })
    .unwrap();
    t
}

/// Move the task's branch with `edit` applied on top of `onto` (a ref), without checking it out.
fn move_branch(w: &W, t: TaskId, onto: &str, edit: &dyn Fn(&Path)) {
    let br = format!("mason/scratch/t{}", t.0);
    let tmp = w.s.root.path().join(format!("mv{}", t.0));
    retry_git(
        &w.s.repo,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            tmp.to_str().unwrap(),
            onto,
        ],
    );
    edit(&tmp);
    if tmp.join(".git").exists() {
        sh(&tmp, &["add", "-A"]);
        let dirty = !sh(&tmp, &["status", "--porcelain"]).trim().is_empty();
        if dirty {
            commit_all(&tmp, "another commit");
        }
    }
    let sha = sh(&tmp, &["rev-parse", "HEAD"]);
    retry_git(
        &w.s.repo,
        &["worktree", "remove", "--force", tmp.to_str().unwrap()],
    );
    retry_git(
        &w.s.repo,
        &["update-ref", &format!("refs/heads/{br}"), sha.trim()],
    );
}

fn hold(w: &W, t: TaskId) -> Option<mason_store::HoldRow> {
    w.d.store.hold(t.0).unwrap()
}

fn waits_before_tests(fx: &Fx, t: TaskId) {
    wait_for("the hold", 60, || hold(&fx.w, t).is_some());
    wait_for("the wait", 60, || {
        task_of(&fx.w.d, t).activity != Activity::Running
    });
    assert!(!fx.file("started").exists(), "the tests started unasked");
    assert!(!fx.w.landed(t));
}

#[test]
fn a_protected_change_waits_before_its_tests_and_lands_without_a_second_question() {
    let fx = fixture();
    let w = &fx.w;
    let t = task_at_test(w, &[(GATE, "// a change\n")]);
    waits_before_tests(&fx, t);
    let h = hold(w, t).unwrap();
    assert!(h.diff_hash.starts_with("p:"), "{}", h.diff_hash);
    assert!(selfguard::approve(&w.d, t, &owner(w)).unwrap());
    wait_for("the tests to start", 60, || fx.file("started").exists());
    std::fs::write(fx.file("go"), "").unwrap();
    wait_for("it to land", 120, || w.landed(t));
    let h = hold(w, t).unwrap();
    assert_eq!(h.approved_by.as_deref(), Some(owner(w).as_str()));
}

#[test]
fn the_approval_survives_a_rebase_and_an_unprotected_commit_but_not_a_protected_one() {
    let fx = fixture();
    let w = &fx.w;
    let t = task_at_test(w, &[(GATE, "// a change\n")]);
    waits_before_tests(&fx, t);
    selfguard::approve(&w.d, t, &owner(w)).unwrap();
    wait_for("the tests to start", 60, || fx.file("started").exists());
    // Develop moves on and the branch is rebased onto it, with a commit on a file that is not
    // protected: the protected hunks are the same.
    let br = format!("mason/scratch/t{}", t.0);
    let hand = w.s.root.path().join("mover");
    sh(
        w.s.root.path(),
        &[
            "clone",
            "-q",
            w.s.origin.to_str().unwrap(),
            hand.to_str().unwrap(),
        ],
    );
    write(&hand, &[("shared.txt", "base\nmore\n")]);
    commit_all(&hand, "develop moves");
    sh(&hand, &["push", "-q", "origin", "HEAD:main"]);
    retry_git(&w.s.repo, &["fetch", "-q", "origin"]);
    let old = retry_git(&w.s.repo, &["rev-parse", &br]);
    let tmp = w.s.root.path().join("rb");
    retry_git(
        &w.s.repo,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            tmp.to_str().unwrap(),
            old.trim(),
        ],
    );
    sh(
        &tmp,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "rebase",
            "-q",
            "origin/main",
        ],
    );
    write(&tmp, &[("docs/notes.md", "other notes\n")]);
    commit_all(&tmp, "notes");
    let sha = sh(&tmp, &["rev-parse", "HEAD"]);
    retry_git(
        &w.s.repo,
        &["worktree", "remove", "--force", tmp.to_str().unwrap()],
    );
    retry_git(
        &w.s.repo,
        &["update-ref", &format!("refs/heads/{br}"), sha.trim()],
    );
    std::fs::write(fx.file("go"), "").unwrap();
    wait_for("it to land with no second question", 120, || w.landed(t));
}

#[test]
fn a_second_commit_on_the_protected_file_asks_again_and_says_what_moved() {
    let fx = fixture();
    let w = &fx.w;
    let t = task_at_test(w, &[(GATE, "// a change\n")]);
    waits_before_tests(&fx, t);
    selfguard::approve(&w.d, t, &owner(w)).unwrap();
    wait_for("the tests to start", 60, || fx.file("started").exists());
    let br = format!("mason/scratch/t{}", t.0);
    move_branch(w, t, &br, &|d| {
        write(d, &[(GATE, "// a different change\n")])
    });
    std::fs::write(fx.file("go"), "").unwrap();
    wait_for("the second question", 120, || {
        hold(w, t).is_some_and(|h| {
            h.approved_by.is_none() && h.reasons.contains("moved since your approval")
        })
    });
    assert!(!w.landed(t));
    // Approving the new hunks lands it.
    selfguard::approve(&w.d, t, &owner(w)).unwrap();
    wait_for("it to land", 120, || w.landed(t));
}

#[test]
fn a_weakening_finding_keeps_the_exact_diff_approval() {
    let fx = fixture();
    let w = &fx.w;
    let weak = "#[test]\nfn t() {\n    std::thread::sleep(std::time::Duration::from_millis(200));\n    assert!(done());\n}\n";
    let t = task_at_test(w, &[(GATE, "// a change\n"), ("crates/x/tests/t.rs", weak)]);
    waits_before_tests(&fx, t);
    let h = hold(w, t).unwrap();
    assert!(!h.diff_hash.starts_with("p:"), "{}", h.diff_hash);
    selfguard::approve(&w.d, t, &owner(w)).unwrap();
    wait_for("the tests to start", 60, || fx.file("started").exists());
    // A commit on an unprotected file changes the exact diff: landing asks again.
    let br = format!("mason/scratch/t{}", t.0);
    move_branch(w, t, &br, &|d| write(d, &[("docs/notes.md", "other\n")]));
    std::fs::write(fx.file("go"), "").unwrap();
    wait_for("the second question", 120, || {
        hold(w, t).is_some_and(|h| h.approved_by.is_none())
    });
    assert!(!w.landed(t));
}
