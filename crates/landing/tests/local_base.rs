// SPDX-License-Identifier: GPL-3.0-or-later

//! `sync_local_base` (#2587): real git, a bare repository standing in for the remote, a checkout
//! registered on `main`. Landing keeps that checkout's base current by fast-forward only.

use mason_landing::direct::{DirectLanding, Landed};
use mason_landing::git;
use mason_landing::promote::{sync_local_base, SyncOutcome};
use std::path::{Path, PathBuf};

struct Fx {
    _d: tempfile::TempDir,
    root: PathBuf,
    origin: PathBuf,
    repo: PathBuf,
}

fn sh(cwd: &Path, args: &[&str]) -> String {
    mason_landing::git::quiet_test_repos();
    git::run(cwd, args).unwrap_or_else(|e| panic!("{e}"))
}

fn commit_file(cwd: &Path, name: &str, body: &str, msg: &str) -> String {
    std::fs::write(cwd.join(name), body).unwrap();
    sh(cwd, &["add", "-A"]);
    sh(cwd, &["commit", "-q", "-m", msg]);
    sh(cwd, &["rev-parse", "HEAD"])
}

impl Fx {
    fn new() -> Fx {
        let d = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(d.path()).unwrap();
        let origin = root.join("origin.git");
        let repo = root.join("repo");
        std::fs::create_dir_all(&origin).unwrap();
        sh(&origin, &["init", "-q", "--bare", "-b", "main"]);
        sh(&root, &["clone", "-q", origin.to_str().unwrap(), "repo"]);
        sh(&repo, &["checkout", "-q", "-b", "main"]);
        commit_file(&repo, "README", "hi\n", "init");
        sh(&repo, &["push", "-q", "origin", "main"]);
        Fx {
            root,
            origin,
            repo,
            _d: d,
        }
    }

    /// Another clone pushes a commit to the remote's main.
    fn someone_pushes(&self, file: &str, body: &str) -> String {
        let other = self.root.join(format!("other-{file}"));
        sh(
            &self.root,
            &[
                "clone",
                "-q",
                self.origin.to_str().unwrap(),
                other.to_str().unwrap(),
            ],
        );
        let c = commit_file(&other, file, body, &format!("other {file}"));
        sh(&other, &["push", "-q", "origin", "HEAD:main"]);
        c
    }

    fn sync(&self) -> SyncOutcome {
        sync_local_base(&self.repo, "origin", "main")
    }

    fn head(&self, rev: &str) -> String {
        sh(&self.repo, &["rev-parse", rev])
    }

    /// Move the registered checkout off `main`, so no worktree has it checked out.
    fn detach(&self) {
        sh(&self.repo, &["checkout", "-q", "--detach"]);
    }
}

#[test]
fn behind_and_not_checked_out_is_moved() {
    let fx = Fx::new();
    fx.detach();
    let tip = fx.someone_pushes("a.txt", "a\n");
    let before = fx.head("main");
    assert_eq!(
        fx.sync(),
        SyncOutcome::Moved {
            from: before,
            to: tip.clone()
        }
    );
    assert_eq!(fx.head("main"), tip);
}

#[test]
fn behind_and_checked_out_clean_is_fast_forwarded_with_its_files() {
    let fx = Fx::new();
    let tip = fx.someone_pushes("a.txt", "a\n");
    assert!(matches!(fx.sync(), SyncOutcome::Moved { .. }));
    assert_eq!(fx.head("main"), tip);
    assert_eq!(fx.head("HEAD"), tip);
    assert_eq!(
        std::fs::read_to_string(fx.repo.join("a.txt")).unwrap(),
        "a\n"
    );
    assert_eq!(fx.sync(), SyncOutcome::Current);
}

#[test]
fn an_untracked_file_is_kept() {
    let fx = Fx::new();
    std::fs::write(fx.repo.join("notes.txt"), "mine\n").unwrap();
    let tip = fx.someone_pushes("a.txt", "a\n");
    assert!(matches!(fx.sync(), SyncOutcome::Moved { .. }));
    assert_eq!(fx.head("main"), tip);
    assert_eq!(
        std::fs::read_to_string(fx.repo.join("notes.txt")).unwrap(),
        "mine\n"
    );
}

#[test]
fn a_tracked_edit_to_a_file_the_remote_changed_is_refused_and_untouched() {
    let fx = Fx::new();
    let before = fx.head("main");
    fx.someone_pushes("README", "theirs\n");
    std::fs::write(fx.repo.join("README"), "my edit\n").unwrap();
    match fx.sync() {
        SyncOutcome::Refused { path, .. } => assert_eq!(path, fx.repo),
        o => panic!("{o:?}"),
    }
    assert_eq!(fx.head("main"), before);
    assert_eq!(
        std::fs::read_to_string(fx.repo.join("README")).unwrap(),
        "my edit\n"
    );
}

#[test]
fn ahead_and_diverged_are_left_alone_with_counts() {
    let fx = Fx::new();
    let mine = commit_file(&fx.repo, "mine.txt", "m\n", "mine");
    assert_eq!(
        fx.sync(),
        SyncOutcome::Diverged {
            ahead: 1,
            behind: 0
        }
    );
    assert_eq!(fx.head("main"), mine);
    fx.someone_pushes("a.txt", "a\n");
    fx.someone_pushes("b.txt", "b\n");
    assert_eq!(
        fx.sync(),
        SyncOutcome::Diverged {
            ahead: 1,
            behind: 2
        }
    );
    assert_eq!(fx.head("main"), mine);
}

fn land(fx: &Fx, wt: &Path, file: &str) -> Landed {
    let landing = fx.root.join("land");
    DirectLanding {
        repo: &fx.repo,
        task_wt: wt,
        task_branch: "mason/t1",
        landing_wt: &landing,
        base: "main",
        remote: Some("origin"),
        push_backoff: &[],
    }
    .land(&mut || true, &|_| {})
    .unwrap_or_else(|e| panic!("landing {file}: {e}"))
}

#[test]
fn direct_landings_keep_the_registered_base_current_and_spare_local_commits() {
    let fx = Fx::new();
    let wt = fx.root.join("wt/t1");
    git::ensure_worktree(&fx.repo, &wt, "mason/t1", "origin/main").unwrap();
    for f in ["one.txt", "two.txt"] {
        let c = commit_file(&wt, f, "x\n", f);
        assert!(matches!(land(&fx, &wt, f), Landed::Promoted { .. }));
        assert_eq!(sh(&fx.origin, &["rev-parse", "main"]), fx.head("main"));
        assert!(fx.repo.join(f).exists());
        let _ = c;
    }
    // A local commit in the checkout: the next landing leaves it alone.
    let mine = commit_file(&fx.repo, "mine.txt", "m\n", "mine");
    commit_file(&wt, "three.txt", "x\n", "three");
    assert!(matches!(
        land(&fx, &wt, "three.txt"),
        Landed::Promoted { .. }
    ));
    assert_eq!(fx.head("main"), mine);
    assert_ne!(sh(&fx.origin, &["rev-parse", "main"]), mine);
}
