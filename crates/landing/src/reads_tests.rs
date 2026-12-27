// SPDX-License-Identifier: GPL-3.0-or-later
//! Every answer given without git, or from memory, against git's own. Launches are counted
//! (`spawns_on_this_thread`), never timed.

use std::path::{Path, PathBuf};

use crate::git::{command, common_dir, run, run_bytes, show_raw, spawns_on_this_thread};

fn g(dir: &Path, args: &[&str]) -> String {
    let o = command()
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

/// git, asked directly: its trimmed output, or its exit code.
fn truth(dir: &Path, args: &[&str]) -> Result<String, Option<i32>> {
    let o = command().args(args).current_dir(dir).output().unwrap();
    if o.status.success() {
        Ok(String::from_utf8_lossy(&o.stdout).trim().to_string())
    } else {
        Err(o.status.code())
    }
}

/// Twice, so that a remembered answer is compared as well as a fresh one.
fn same(dir: &Path, args: &[&str]) {
    let want = truth(dir, args);
    for round in ["first", "again"] {
        let got = run(dir, args).map_err(|e| e.code);
        assert_eq!(got, want, "{round}: git {args:?} in {}", dir.display());
    }
}

fn launches() -> usize {
    spawns_on_this_thread(file!())
}

fn commit(dir: &Path, file: &str, text: &str) -> String {
    std::fs::write(dir.join(file), text).unwrap();
    g(dir, &["add", "-A"]);
    g(dir, &["commit", "-q", "-m", file]);
    g(dir, &["rev-parse", "HEAD"])
}

/// A clone with loose, packed, symbolic, tagged and ambiguous refs, and a linked worktree.
struct World {
    _tmp: tempfile::TempDir,
    repo: PathBuf,
    wt: PathBuf,
    bare: PathBuf,
    first: String,
}

fn world() -> World {
    let tmp = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(tmp.path()).unwrap();
    let origin = root.join("origin.git");
    let repo = root.join("repo");
    g(&root, &["init", "-q", "--bare", "-b", "main", "origin.git"]);
    g(&root, &["clone", "-q", "origin.git", "repo"]);
    g(&repo, &["checkout", "-q", "-B", "main"]);
    std::fs::create_dir(repo.join("src")).unwrap();
    let first = commit(&repo, "src/a.rs", "fn a() {}\n");
    g(&repo, &["push", "-q", "origin", "main"]);
    g(&repo, &["remote", "set-head", "origin", "main"]);
    g(&repo, &["tag", "light"]);
    g(&repo, &["tag", "-a", "-m", "noted", "annotated"]);
    g(&repo, &["branch", "cafe"]);
    g(&repo, &["branch", "nest/inner"]);
    g(&repo, &["branch", "twice"]);
    commit(&repo, "b.txt", "b\n");
    g(&repo, &["tag", "twice"]);
    g(
        &repo,
        &["worktree", "add", "-q", "../wt", "-b", "side", "main"],
    );
    let wt = root.join("wt");
    commit(&wt, "side.txt", "side\n");
    g(&repo, &["branch", "topic", "side"]);
    World {
        repo,
        wt,
        bare: origin,
        _tmp: tmp,
        first,
    }
}

const NAMES: &[&str] = &[
    "HEAD",
    "main",
    "origin/main",
    "origin",
    "origin/HEAD",
    "side",
    "topic",
    "light",
    "annotated",
    "cafe",
    "nest",
    "nest/inner",
    "twice",
    "heads/main",
    "tags/light",
    "remotes/origin/main",
    "refs/heads/main",
    "refs/tags/annotated",
    "refs/remotes/origin/main",
    "refs/remotes/origin/HEAD",
    "refs/heads/nope",
    "nope",
    "ORIG_HEAD",
    "HEAD~1",
    "main^",
    "@",
    "src",
    "b.txt",
    "../x",
    "-x",
];

/// The names that depend on the directory asked from, for the directories after the first.
const HERE: &[&str] = &["HEAD", "main", "origin/main", "topic", "nope"];

/// Ask every supported question about every name.
fn ask_all(w: &World, dir: &Path, names: &[&str]) {
    for n in names {
        same(dir, &["rev-parse", n]);
        same(dir, &["rev-parse", "--verify", n]);
        same(
            dir,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{n}^{{commit}}"),
            ],
        );
        same(
            dir,
            &["rev-parse", "--verify", "-q", &format!("{n}^{{commit}}")],
        );
        same(dir, &["rev-parse", &format!("{n}^{{tree}}")]);
        same(dir, &["show", &format!("{n}:src/a.rs")]);
        same(dir, &["show", &format!("{n}:nope")]);
        same(dir, &["show", &format!("{n}:src")]);
        same(dir, &["ls-tree", "-r", "--name-only", n]);
        same(dir, &["ls-tree", n, "--", "src"]);
        same(dir, &["merge-base", "main", n]);
        same(dir, &["merge-base", "--is-ancestor", n, "origin/main"]);
        same(dir, &["merge-base", "--is-ancestor", "origin/main", n]);
        same(dir, &["rev-list", "--count", &format!("origin/main..{n}")]);
        same(dir, &["diff", "--name-only", &format!("origin/main...{n}")]);
        same(dir, &["diff", "--name-status", "origin/main", n]);
    }
    for n in [
        "refs/heads/main",
        "refs/heads/nest",
        "refs/heads/nope",
        "refs/tags/annotated",
    ] {
        same(dir, &["show-ref", "--verify", "--quiet", n]);
    }
    same(dir, &["rev-parse", &w.first]);
    same(dir, &["rev-parse", &w.first[..8]]);
    same(dir, &["rev-parse", &format!("{}^{{tree}}", w.first)]);
    same(dir, &["rev-parse", &format!("{}^{{tree}}", "1".repeat(40))]);
    same(
        dir,
        &["merge-base", "--is-ancestor", &"1".repeat(40), "HEAD"],
    );
    same(dir, &["show", &format!("{}:src/a.rs", w.first)]);
    for q in [
        &["rev-parse", "--git-dir"][..],
        &["rev-parse", "--git-common-dir"],
        &["rev-parse", "--git-path", "index.lock"],
        &["rev-parse", "--git-path", "HEAD.lock"],
        &["rev-parse", "--git-path", "info/exclude"],
    ] {
        same(dir, q);
    }
}

#[test]
fn every_answer_is_the_one_git_gives() {
    let w = world();
    let inside = w.repo.join("src");
    let everywhere = || {
        ask_all(&w, &w.repo, NAMES);
        for dir in [&w.wt, &w.bare, &inside] {
            ask_all(&w, dir, HERE);
        }
    };
    everywhere();
    g(&w.repo, &["pack-refs", "--all"]);
    everywhere();
    // A loose ref newer than the packed one, a detached head, and a file named like a ref.
    commit(&w.wt, "more.txt", "more\n");
    g(&w.repo, &["update-ref", "refs/remotes/origin/main", "side"]);
    g(&w.repo, &["checkout", "-q", "--detach", "light"]);
    std::fs::write(w.repo.join("topic"), "a file\n").unwrap();
    everywhere();
}

#[test]
fn a_moved_ref_is_seen_at_once_and_what_a_commit_holds_is_asked_once() {
    let w = world();
    let tip = || {
        run(
            &w.repo,
            &["rev-parse", "--verify", "--quiet", "origin/main^{commit}"],
        )
        .unwrap()
    };
    let tree = || run(&w.wt, &["rev-parse", "HEAD^{tree}"]).unwrap();
    let file = || run(&w.repo, &["show", "origin/main:b.txt"]).map_err(|e| e.code);
    let old = tip();
    assert_eq!(old, w.first);
    assert!(file().is_err(), "not in the first commit");
    let old_tree = tree();

    let before = launches();
    for _ in 0..5 {
        assert_eq!(tip(), old);
        assert_eq!(tree(), old_tree);
        assert!(file().is_err());
        assert_eq!(run(&w.wt, &["rev-parse", "HEAD"]).unwrap().len(), 40);
        assert!(run(
            &w.repo,
            &["show-ref", "--verify", "--quiet", "refs/heads/side"]
        )
        .is_ok());
        assert_eq!(
            run(&w.wt, &["rev-parse", "--git-common-dir"]).unwrap(),
            w.repo.join(".git").display().to_string()
        );
    }
    assert_eq!(launches(), before, "nothing moved: no git");

    // The ref moves: loose, then packed, then deleted.
    g(&w.repo, &["update-ref", "refs/remotes/origin/main", "side"]);
    let moved = g(&w.repo, &["rev-parse", "side"]);
    assert_eq!(tip(), moved);
    assert_eq!(file(), Ok("b".to_string()));
    g(&w.repo, &["pack-refs", "--all"]);
    assert_eq!(tip(), moved);
    g(&w.repo, &["update-ref", "refs/remotes/origin/main", &old]);
    assert_eq!(tip(), old);
    g(&w.repo, &["update-ref", "-d", "refs/remotes/origin/main"]);
    same(
        &w.repo,
        &["rev-parse", "--verify", "--quiet", "origin/main^{commit}"],
    );
    assert!(file().is_err());

    commit(&w.wt, "new.txt", "new\n");
    assert_ne!(tree(), old_tree);
    same(&w.wt, &["rev-parse", "HEAD^{tree}"]);
}

#[test]
fn a_listing_by_commit_is_asked_once_and_the_common_directory_never() {
    let w = world();
    let list = || run_bytes(&w.repo, &["ls-tree", "-r", "-z", "--full-tree", &w.first]).unwrap();
    let want = command()
        .args(["ls-tree", "-r", "-z", "--full-tree", &w.first])
        .current_dir(&w.repo)
        .output()
        .unwrap()
        .stdout;
    assert_eq!(list(), want);
    let before = launches();
    assert_eq!(list(), want);
    let common = w.repo.join(".git");
    assert_eq!(common_dir(&w.wt), Some(common.clone()));
    assert_eq!(common_dir(&w.repo.join("src")), Some(common));
    assert_eq!(launches(), before);
}

#[test]
fn a_failure_names_the_ref_the_caller_named() {
    let w = world();
    for _ in 0..2 {
        let e = run(&w.repo, &["show", "origin/main:nope"]).unwrap_err();
        assert_eq!(e.args, ["show", "origin/main:nope"]);
        assert!(e.stderr.contains("'origin/main'"), "{}", e.stderr);
    }
    assert!(show_raw(&w.repo, "origin/main", "src/a.rs").unwrap() == b"fn a() {}\n");
}

#[test]
fn a_commit_that_arrives_later_is_not_answered_from_before() {
    let w = world();
    let other = w.repo.with_file_name("other");
    g(
        w.repo.parent().unwrap(),
        &["clone", "-q", "origin.git", "other"],
    );
    let tip = commit(&w.repo, "late.txt", "late\n");
    let shown = format!("{tip}:late.txt");
    let questions: [&[&str]; 4] = [
        &["show", &shown],
        &["ls-tree", "--name-only", &tip],
        &["merge-base", "--is-ancestor", &w.first, &tip],
        &["rev-list", "--count", &format!("{}..{tip}", w.first)],
    ];
    for q in questions {
        same(&other, q);
        same(&other, q);
    }
    g(&w.repo, &["push", "-q", "origin", "HEAD:refs/heads/late"]);
    g(&other, &["fetch", "-q", "origin"]);
    for q in questions {
        same(&other, q);
    }
    assert_eq!(run(&other, &["show", &shown]).unwrap(), "late");
    // A path the commit does not hold is asked twice, then remembered.
    let none = format!("{tip}:none");
    for _ in 0..2 {
        same(&other, &["show", &none]);
    }
    let before = launches();
    assert!(run(&other, &["show", &none]).is_err());
    assert_eq!(launches(), before);
}

#[test]
fn replaced_history_and_odd_ref_files_are_left_to_git() {
    let w = world();
    let side = g(&w.repo, &["rev-parse", "side"]);
    let ask = || same(&w.repo, &["merge-base", "--is-ancestor", "side", "main"]);
    ask();
    // `side` now reads as the first commit, which `main` holds.
    g(&w.repo, &["replace", &side, &w.first]);
    ask();
    g(&w.repo, &["pack-refs", "--all"]);
    ask();
    g(&w.repo, &["replace", "-d", &side]);
    ask();

    let loose = w.repo.join(".git/refs/heads/odd");
    for text in [
        "",
        "junk\n",
        "0000000000000000000000000000000000000000\n",
        "ref: refs/heads/nope\n",
        "ref: ../../x\n",
    ] {
        std::fs::write(&loose, text).unwrap();
        same(
            &w.repo,
            &["rev-parse", "--verify", "--quiet", "odd^{commit}"],
        );
        same(&w.repo, &["rev-parse", "odd"]);
    }
    // A ref to a commit that is not there.
    std::fs::write(&loose, format!("{}\n", "1".repeat(40))).unwrap();
    same(
        &w.repo,
        &["rev-parse", "--verify", "--quiet", "odd^{commit}"],
    );
    same(&w.repo, &["rev-parse", "odd"]);
    std::fs::remove_file(&loose).unwrap();
    // A ref file that is a symbolic link; Windows has no `std::os::unix`.
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(w.repo.join(".git/refs/heads/main"), &loose).unwrap();
        same(
            &w.repo,
            &["rev-parse", "--verify", "--quiet", "odd^{commit}"],
        );
    }
}

#[test]
fn an_unborn_head_and_a_directory_that_is_no_repository_answer_as_git_does() {
    let d = tempfile::tempdir().unwrap();
    let none = d.path().join("none");
    let new = d.path().join("new");
    std::fs::create_dir_all(&none).unwrap();
    g(d.path(), &["init", "-q", "new"]);
    for dir in [&none, &new] {
        same(dir, &["rev-parse", "HEAD"]);
        same(dir, &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]);
        same(dir, &["rev-parse", "--git-dir"]);
        same(dir, &["show-ref", "--verify", "--quiet", "refs/heads/main"]);
        same(dir, &["merge-base", "--is-ancestor", "HEAD", "HEAD"]);
    }
}
