// SPDX-License-Identifier: GPL-3.0-or-later

//! The integration branch against real git: merging a batch, conflicts and the
//! resolver, a moved base, and repeating every step.

use mason_landing::batch::{Batch, BatchTask, Finish};
use mason_landing::git;
use std::path::{Path, PathBuf};

static NO_KNOWN: mason_landing::resolve::Resolvers = mason_landing::resolve::Resolvers {
    migrations: Vec::new(),
    sorted_lines: Vec::new(),
    generated_lists: Vec::new(),
    append_lines: Vec::new(),
    sorted_rows: Vec::new(),
    token_lines: Vec::new(),
    generated: Vec::new(),
};

struct Fx {
    _d: tempfile::TempDir,
    root: PathBuf,
    origin: PathBuf,
    repo: PathBuf,
    int_wt: PathBuf,
}

fn sh(cwd: &Path, args: &[&str]) -> String {
    mason_landing::git::quiet_test_repos();
    git::run(cwd, args).unwrap_or_else(|e| panic!("{e}"))
}

fn write_commit(cwd: &Path, name: &str, body: &str) {
    std::fs::write(cwd.join(name), body).unwrap();
    sh(cwd, &["add", "-A"]);
    sh(cwd, &["commit", "-q", "-m", &format!("edit {name}")]);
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
        write_commit(&repo, "shared.txt", "one\n");
        sh(&repo, &["push", "-q", "origin", "main"]);
        Fx {
            int_wt: root.join("int"),
            origin,
            repo,
            root,
            _d: d,
        }
    }

    /// A branch off the remote's main with one commit.
    fn branch(&self, name: &str, file: &str, body: &str) -> BatchTask {
        let wt = self.root.join(format!("wt-{name}"));
        git::ensure_worktree(&self.repo, &wt, &format!("mason/{name}"), "origin/main").unwrap();
        write_commit(&wt, file, body);
        let head = sh(&wt, &["rev-parse", "HEAD"]);
        BatchTask {
            id: name.trim_start_matches('t').parse().unwrap(),
            branch: format!("mason/{name}"),
            head,
            removes: vec![],
        }
    }

    fn batch<'a>(&'a self, resolver: Option<&'a str>, remote: bool) -> Batch<'a> {
        Batch {
            repo: &self.repo,
            int_wt: &self.int_wt,
            int_branch: "mason/int/p/b1",
            base: "main",
            remote: remote.then_some("origin"),
            resolver,
            json_union: &[],
            known: &NO_KNOWN,
            agent: None,
            check: None,
            max_fold: 3,
            push_backoff: &[],
        }
    }

    fn origin_main(&self) -> String {
        sh(&self.origin, &["rev-parse", "main"])
    }
}

fn nop(_: &str) {}

#[test]
fn a_commit_made_after_the_task_was_pinned_does_not_join_the_batch() {
    let fx = Fx::new();
    let t1 = fx.branch("t1", "a.txt", "a\n");
    // The branch moves on after the BatchTask was made (a retry, a resumed session).
    let wt = fx.root.join("wt-t1");
    write_commit(&wt, "late.txt", "late\n");
    let late = sh(&wt, &["rev-parse", "HEAD"]);
    assert_ne!(late, t1.head);
    let b = fx.batch(None, true);
    let a = b.assemble(std::slice::from_ref(&t1), &nop).unwrap();
    assert_eq!(a.merged, vec![1]);
    assert!(fx.int_wt.join("a.txt").is_file());
    assert!(!fx.int_wt.join("late.txt").exists());
    let log = sh(&fx.int_wt, &["log", "--format=%H", "-n", "20"]);
    assert!(!log.contains(&late));
    // And again: every round merges the same pinned commit.
    let a = b.assemble(&[t1], &nop).unwrap();
    assert_eq!(a.merged, vec![1]);
    assert!(!fx.int_wt.join("late.txt").exists());
}

#[test]
fn a_head_that_differs_from_the_tested_one_is_reported_moved() {
    let fx = Fx::new();
    let t1 = fx.branch("t1", "a.txt", "a\n");
    let t2 = fx.branch("t2", "b.txt", "b\n");
    let mut tested = std::collections::HashMap::new();
    tested.insert(1, t1.head.clone());
    tested.insert(2, "0000".to_string());
    let moved = mason_landing::batch::moved_after_testing(&[t1, t2], &tested);
    assert_eq!(moved, vec![2]);
}

#[test]
fn a_clean_batch_merges_and_promotes() {
    let fx = Fx::new();
    let ts = [
        fx.branch("t1", "a.txt", "a\n"),
        fx.branch("t2", "b.txt", "b\n"),
        fx.branch("t3", "c.txt", "c\n"),
    ];
    let b = fx.batch(None, true);
    let a = b.assemble(&ts, &nop).unwrap();
    assert_eq!(a.merged, [1, 2, 3]);
    assert!(a.ejected.is_empty() && a.already.is_empty());
    assert_eq!(b.union_diff(&a), ["a.txt", "b.txt", "c.txt"]);
    // A refused push moves nothing (task 4179).
    let base = fx.origin_main();
    let held = b
        .finish_gated(&a, &|| Box::new(()), &mut |_| true, &nop, &|| false)
        .unwrap()
        .unwrap();
    assert!(matches!(held, Finish::Withheld), "{held:?}");
    assert_eq!(fx.origin_main(), base);
    let f = b.finish(&a, &mut |_| true, &nop).unwrap().unwrap();
    let Finish::Promoted { commit, folds } = f else {
        panic!("{f:?}")
    };
    assert_eq!(folds, 0);
    assert_eq!(fx.origin_main(), commit);
}

#[test]
fn a_task_conflicting_only_with_a_mate_is_deferred_and_the_rest_land() {
    let fx = Fx::new();
    let t1 = fx.branch("t1", "shared.txt", "from one\n");
    let t2 = fx.branch("t2", "shared.txt", "from two\n");
    let t3 = fx.branch("t3", "c.txt", "c\n");
    let b = fx.batch(None, true);
    let a = b.assemble(&[t1, t2, t3], &nop).unwrap();
    assert_eq!(a.merged, [1, 3]);
    assert!(a.ejected.is_empty());
    assert_eq!(a.deferred.len(), 1);
    assert_eq!(a.deferred[0].id, 2);
    assert_eq!(a.deferred[0].with, [1]);
    assert_eq!(a.deferred[0].files, "shared.txt");
    // The merge was undone: the tree is clean and holds only the others.
    assert_eq!(sh(&fx.int_wt, &["status", "--porcelain"]), "");
    assert_eq!(
        std::fs::read_to_string(fx.int_wt.join("shared.txt")).unwrap(),
        "from one\n"
    );
}

#[test]
fn a_task_conflicting_with_the_base_is_ejected() {
    let fx = Fx::new();
    let t1 = fx.branch("t1", "shared.txt", "from one\n");
    let t2 = fx.branch("t2", "shared.txt", "from two\n");
    let t3 = fx.branch("t3", "c.txt", "c\n");
    // t1 lands elsewhere; the base now conflicts with t2, and t1 is not in the batch.
    let b = fx.batch(None, true);
    let a = b.assemble(&[t1], &nop).unwrap();
    b.finish(&a, &mut |_| true, &nop).unwrap().unwrap();
    let a = b.assemble(&[t2, t3], &nop).unwrap();
    assert_eq!(a.merged, [3]);
    assert!(a.deferred.is_empty());
    assert_eq!(a.ejected.len(), 1);
    assert_eq!(a.ejected[0].id, 2);
    assert_eq!(a.ejected[0].files, "shared.txt");
    // It says which base commit changed the file.
    assert_eq!(a.ejected[0].base_changes.lines().count(), 1);
}

#[test]
fn a_deferred_task_goes_first_in_the_next_batch_when_its_mate_did_not_land() {
    let fx = Fx::new();
    let t1 = fx.branch("t1", "shared.txt", "from one\n");
    let t2 = fx.branch("t2", "shared.txt", "from two\n");
    let b = fx.batch(None, true);
    let a = b.assemble(&[t1, t2.clone()], &nop).unwrap();
    assert_eq!(a.deferred.len(), 1);
    // t1 fails verification and never lands; t2 assembles alone, cleanly.
    let a = b.assemble(&[t2], &nop).unwrap();
    assert_eq!(a.merged, [2]);
    assert!(a.deferred.is_empty() && a.ejected.is_empty());
}

#[test]
fn the_resolver_can_resolve_a_conflict() {
    let fx = Fx::new();
    let t1 = fx.branch("t1", "shared.txt", "from one\n");
    let t2 = fx.branch("t2", "shared.txt", "from two\n");
    let b = fx.batch(Some("printf 'both\\n' > shared.txt"), true);
    let a = b.assemble(&[t1, t2], &nop).unwrap();
    assert_eq!(a.merged, [1, 2]);
    assert_eq!(a.resolved, [2]);
    assert!(a.ejected.is_empty());
    assert_eq!(
        std::fs::read_to_string(fx.int_wt.join("shared.txt")).unwrap(),
        "both\n"
    );
    assert_eq!(sh(&fx.int_wt, &["status", "--porcelain"]), "");
}

#[test]
fn a_resolver_that_fails_or_leaves_conflicts_sets_aside_only_that_task() {
    let fx = Fx::new();
    let t1 = fx.branch("t1", "shared.txt", "from one\n");
    let t2 = fx.branch("t2", "shared.txt", "from two\n");
    for cmd in ["exit 1", "true"] {
        let b = fx.batch(Some(cmd), true);
        let a = b.assemble(&[t1.clone(), t2.clone()], &nop).unwrap();
        assert_eq!((a.merged.clone(), a.deferred.len()), (vec![1], 1), "{cmd}");
        assert_eq!(sh(&fx.int_wt, &["status", "--porcelain"]), "");
    }
}

#[test]
fn assembling_again_gives_the_same_batch() {
    let fx = Fx::new();
    let ts = [
        fx.branch("t1", "a.txt", "a\n"),
        fx.branch("t2", "b.txt", "b\n"),
    ];
    let b = fx.batch(None, true);
    let first = b.assemble(&ts, &nop).unwrap();
    // Dirt from a crash: an untracked file and a stray edit.
    std::fs::write(fx.int_wt.join("junk"), "x").unwrap();
    std::fs::write(fx.int_wt.join("a.txt"), "changed").unwrap();
    let again = b.assemble(&ts, &nop).unwrap();
    assert_eq!(again.merged, first.merged);
    assert_eq!(again.base_tip, first.base_tip);
    assert_eq!(b.union_diff(&again), b.union_diff(&first));
    assert!(!fx.int_wt.join("junk").exists());
}

#[test]
fn a_task_already_in_the_base_is_not_landed_twice() {
    let fx = Fx::new();
    let ts = [
        fx.branch("t1", "a.txt", "a\n"),
        fx.branch("t2", "b.txt", "b\n"),
    ];
    let b = fx.batch(None, true);
    let a = b.assemble(&ts, &nop).unwrap();
    b.finish(&a, &mut |_| true, &nop).unwrap().unwrap();
    let landed = fx.origin_main();
    // A crash after promote: the same batch is assembled and finished again.
    let a2 = b.assemble(&ts, &nop).unwrap();
    assert_eq!(a2.already, [1, 2]);
    assert!(a2.merged.is_empty());
    let f = b.finish(&a2, &mut |_| true, &nop).unwrap().unwrap();
    assert!(matches!(f, Finish::Promoted { .. }));
    assert_eq!(fx.origin_main(), landed, "the base did not move again");
}

#[test]
fn finishing_twice_without_reassembling_does_not_double_land() {
    let fx = Fx::new();
    let ts = [fx.branch("t1", "a.txt", "a\n")];
    let b = fx.batch(None, true);
    let a = b.assemble(&ts, &nop).unwrap();
    b.finish(&a, &mut |_| true, &nop).unwrap().unwrap();
    let landed = fx.origin_main();
    b.finish(&a, &mut |_| true, &nop).unwrap().unwrap();
    assert_eq!(fx.origin_main(), landed);
}

#[test]
fn a_moved_base_is_folded_in_and_reverified() {
    let fx = Fx::new();
    let ts = [fx.branch("t1", "a.txt", "a\n")];
    let b = fx.batch(None, true);
    let a = b.assemble(&ts, &nop).unwrap();
    // Someone lands first.
    let other = fx.root.join("other");
    sh(
        &fx.root,
        &[
            "clone",
            "-q",
            fx.origin.to_str().unwrap(),
            other.to_str().unwrap(),
        ],
    );
    write_commit(&other, "z.txt", "z\n");
    sh(&other, &["push", "-q", "origin", "HEAD:main"]);

    let mut moved_seen = vec![];
    let f = b
        .finish(
            &a,
            &mut |m| {
                moved_seen = m.to_vec();
                true
            },
            &nop,
        )
        .unwrap()
        .unwrap();
    let Finish::Promoted { commit, folds } = f else {
        panic!("{f:?}")
    };
    assert_eq!(folds, 1);
    assert_eq!(moved_seen, ["z.txt"]);
    assert_eq!(fx.origin_main(), commit);
    // Both are in the base.
    sh(&fx.origin, &["cat-file", "-e", "main:z.txt"]);
    sh(&fx.origin, &["cat-file", "-e", "main:a.txt"]);
}

#[test]
fn red_after_the_fold_does_not_promote() {
    let fx = Fx::new();
    let ts = [fx.branch("t1", "a.txt", "a\n")];
    let b = fx.batch(None, true);
    let a = b.assemble(&ts, &nop).unwrap();
    let other = fx.root.join("other");
    sh(
        &fx.root,
        &[
            "clone",
            "-q",
            fx.origin.to_str().unwrap(),
            other.to_str().unwrap(),
        ],
    );
    write_commit(&other, "z.txt", "z\n");
    sh(&other, &["push", "-q", "origin", "HEAD:main"]);
    let before = fx.origin_main();
    let r = b.finish(&a, &mut |_| false, &nop).unwrap();
    assert!(r.is_err());
    assert_eq!(fx.origin_main(), before);
}

#[test]
fn a_moved_base_that_conflicts_is_reported() {
    let fx = Fx::new();
    let ts = [fx.branch("t1", "shared.txt", "mine\n")];
    let b = fx.batch(None, true);
    let a = b.assemble(&ts, &nop).unwrap();
    let other = fx.root.join("other");
    sh(
        &fx.root,
        &[
            "clone",
            "-q",
            fx.origin.to_str().unwrap(),
            other.to_str().unwrap(),
        ],
    );
    write_commit(&other, "shared.txt", "theirs\n");
    sh(&other, &["push", "-q", "origin", "HEAD:main"]);
    let f = b.finish(&a, &mut |_| true, &nop).unwrap().unwrap();
    assert!(
        matches!(f, Finish::Conflict(ref s) if s.contains("shared.txt")),
        "{f:?}"
    );
}

#[test]
fn without_a_remote_the_local_base_moves_by_compare_and_swap() {
    let fx = Fx::new();
    // The repo checkout has main; move it off so the branch is free to update.
    sh(&fx.repo, &["checkout", "-q", "--detach"]);
    let ts = [fx.branch("t1", "a.txt", "a\n")];
    let b = fx.batch(None, false);
    let a = b.assemble(&ts, &nop).unwrap();
    let Finish::Promoted { commit, .. } = b.finish(&a, &mut |_| true, &nop).unwrap().unwrap()
    else {
        panic!()
    };
    assert_eq!(sh(&fx.repo, &["rev-parse", "main"]), commit);
}

#[test]
fn a_checked_out_local_base_is_refused() {
    let fx = Fx::new();
    let ts = [fx.branch("t1", "a.txt", "a\n")];
    let b = fx.batch(None, false);
    let a = b.assemble(&ts, &nop).unwrap();
    let f = b.finish(&a, &mut |_| true, &nop).unwrap().unwrap();
    assert!(matches!(f, Finish::LocalBaseCheckedOut(_)), "{f:?}");
}

/// Push a commit to the remote's main from a second clone.
fn land_elsewhere(fx: &Fx, file: &str) {
    let other = fx.root.join("other");
    if !other.exists() {
        sh(
            &fx.root,
            &[
                "clone",
                "-q",
                fx.origin.to_str().unwrap(),
                other.to_str().unwrap(),
            ],
        );
    }
    sh(&other, &["pull", "-q", "origin", "main"]);
    write_commit(&other, file, "x\n");
    sh(&other, &["push", "-q", "origin", "HEAD:main"]);
}

#[test]
fn the_lock_is_not_held_while_reverify_runs() {
    use std::sync::atomic::{AtomicI32, Ordering::SeqCst};
    let fx = Fx::new();
    let ts = [fx.branch("t1", "a.txt", "a\n")];
    let b = fx.batch(None, true);
    let a = b.assemble(&ts, &nop).unwrap();
    land_elsewhere(&fx, "z.txt");
    let held = AtomicI32::new(0);
    let took = AtomicI32::new(0);
    struct G<'a>(&'a AtomicI32);
    impl Drop for G<'_> {
        fn drop(&mut self) {
            self.0.fetch_sub(1, SeqCst);
        }
    }
    let lock = || -> mason_landing::batch::Guard<'_> {
        held.fetch_add(1, SeqCst);
        took.fetch_add(1, SeqCst);
        Box::new(G(&held))
    };
    let mut ran = 0;
    let f = b
        .finish_with(
            &a,
            &lock,
            &mut |_| {
                ran += 1;
                assert_eq!(held.load(SeqCst), 0, "the lock is held during reverify");
                true
            },
            &nop,
        )
        .unwrap()
        .unwrap();
    assert!(matches!(f, Finish::Promoted { folds: 1, .. }), "{f:?}");
    assert_eq!(ran, 1);
    assert_eq!(
        took.load(SeqCst),
        2,
        "one hold for the fold, one for the promote"
    );
    assert_eq!(held.load(SeqCst), 0);
}

#[test]
fn a_base_that_moves_during_reverify_is_folded_and_verified_again() {
    {
        let fx = Fx::new();
        let ts = [fx.branch("t1", "a.txt", "a\n")];
        let b = fx.batch(None, true);
        let a = b.assemble(&ts, &nop).unwrap();
        land_elsewhere(&fx, "z.txt");
        let mut verified: Vec<(String, Vec<String>)> = vec![];
        let wt = fx.int_wt.clone();
        let f = b
            .finish(
                &a,
                &mut |m| {
                    // The tree verified is the tree in the worktree right now.
                    verified.push((git::rev_parse(&wt, "HEAD").unwrap(), m.to_vec()));
                    if verified.len() == 1 {
                        land_elsewhere(&fx, "y.txt");
                    }
                    true
                },
                &nop,
            )
            .unwrap()
            .unwrap();
        let Finish::Promoted { commit, folds } = f else {
            panic!("{f:?}")
        };
        assert_eq!(folds, 2);
        assert_eq!(verified.len(), 2, "re-verified after the second move");
        assert_eq!(verified[1].1, ["y.txt"]);
        // What was promoted is exactly what was last verified.
        assert_eq!(verified[1].0, commit);
        assert_eq!(fx.origin_main(), commit);
        for f in ["a.txt", "z.txt", "y.txt"] {
            sh(&fx.origin, &["cat-file", "-e", &format!("main:{f}")]);
        }
    }
}

#[test]
fn a_base_that_keeps_moving_during_reverify_is_never_promoted_unverified() {
    let fx = Fx::new();
    let ts = [fx.branch("t1", "a.txt", "a\n")];
    let b = fx.batch(None, true);
    let a = b.assemble(&ts, &nop).unwrap();
    land_elsewhere(&fx, "z0.txt");
    let mut n = 0;
    let f = b
        .finish(
            &a,
            &mut |_| {
                n += 1;
                land_elsewhere(&fx, &format!("m{n}.txt"));
                true
            },
            &nop,
        )
        .unwrap()
        .unwrap();
    assert!(matches!(f, Finish::BaseKeptMoving), "{f:?}");
    let _ = sh(&fx.origin, &["rev-parse", "main"]);
    assert!(
        git::run(&fx.origin, &["cat-file", "-e", "main:a.txt"]).is_err(),
        "an unverified tree reached the base"
    );
}

/// A task branched before the base landed `landed_line` next to the line it changed.
fn conflicting_with_landed_line(fx: &Fx) -> (BatchTask, BatchTask) {
    let t1 = fx.branch("t1", "shared.txt", "mine\n");
    let t3 = fx.branch("t3", "c.txt", "c\n");
    write_commit(&fx.repo, "shared.txt", "one\nlanded_line(1, 2);\n");
    sh(&fx.repo, &["push", "-q", "origin", "main"]);
    (t1, t3)
}

#[test]
fn a_resolution_that_drops_a_landed_line_is_undone_and_the_rest_land() {
    let fx = Fx::new();
    let (t1, t3) = conflicting_with_landed_line(&fx);
    let b = fx.batch(Some("printf 'mine\\n' > shared.txt"), true);
    let a = b.assemble(&[t1, t3], &nop).unwrap();
    assert_eq!(a.merged, [3]);
    assert!(a.resolved.is_empty() && a.ejected.is_empty());
    assert_eq!(a.unkept.len(), 1);
    assert_eq!(a.unkept[0].id, 1);
    assert_eq!(a.unkept[0].lines[0].line, "landed_line(1, 2);");
    assert_eq!(a.unkept[0].lines[0].file, "shared.txt");
    // The merge was undone: clean tree, the base's content.
    assert_eq!(sh(&fx.int_wt, &["status", "--porcelain"]), "");
    assert_eq!(
        std::fs::read_to_string(fx.int_wt.join("shared.txt")).unwrap(),
        "one\nlanded_line(1, 2);\n"
    );
    let f = b.finish(&a, &mut |_| true, &nop).unwrap().unwrap();
    assert!(matches!(f, Finish::Promoted { .. }), "{f:?}");
    assert_eq!(sh(&fx.origin, &["show", "main:c.txt"]), "c");
}

#[test]
fn a_resolution_that_keeps_the_landed_line_is_accepted() {
    let fx = Fx::new();
    let (t1, _) = conflicting_with_landed_line(&fx);
    let b = fx.batch(
        Some("printf 'mine\\nlanded_line(1, 2);\\n' > shared.txt"),
        true,
    );
    let a = b.assemble(&[t1], &nop).unwrap();
    assert_eq!((a.merged.clone(), a.resolved.clone()), (vec![1], vec![1]));
    assert!(a.unkept.is_empty());
}

#[test]
fn a_listed_removal_lets_the_resolution_through() {
    use mason_landing::audit::Removal;
    let fx = Fx::new();
    let (mut t1, _) = conflicting_with_landed_line(&fx);
    t1.removes = vec![Removal {
        file: "shared.txt".into(),
        line: "landed_line(1, 2);".into(),
    }];
    let b = fx.batch(Some("printf 'mine\\n' > shared.txt"), true);
    let a = b.assemble(&[t1], &nop).unwrap();
    assert_eq!(a.resolved, [1]);
    assert!(a.unkept.is_empty());
}

#[cfg(unix)]
#[test]
fn a_batch_push_the_remote_rejects_once_is_tried_again() {
    use std::os::unix::fs::PermissionsExt;
    let fx = Fx::new();
    let ts = [fx.branch("t1", "a.txt", "a\n")];
    let hook = fx.origin.join("hooks/pre-receive");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(
        &hook,
        "#!/bin/sh\nif [ -e \"$GIT_DIR/seen\" ]; then exit 0; fi\ntouch \"$GIT_DIR/seen\"\nexit 1\n",
    )
    .unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    let b = Batch {
        push_backoff: &[std::time::Duration::ZERO; 2],
        ..fx.batch(None, true)
    };
    let a = b.assemble(&ts, &nop).unwrap();
    let f = b.finish(&a, &mut |_| true, &nop).unwrap().unwrap();
    let Finish::Promoted { commit, .. } = f else {
        panic!("{f:?}")
    };
    assert_eq!(fx.origin_main(), commit);
}

const CAT: &str = "{\n  \"a\": \"1\"\n}\n";

/// A catalogue on main, then two tasks that each add a key to it.
fn catalogue_tasks(fx: &Fx, v1: &str, v2: &str) -> [BatchTask; 2] {
    write_commit(&fx.repo, "L.json", CAT);
    sh(&fx.repo, &["push", "-q", "origin", "main"]);
    [fx.branch("t1", "L.json", v1), fx.branch("t2", "L.json", v2)]
}

#[test]
fn json_union_lands_two_tasks_adding_different_keys() {
    let fx = Fx::new();
    let ts = catalogue_tasks(
        &fx,
        "{\n  \"a\": \"1\",\n  \"b\": \"2\"\n}\n",
        "{\n  \"a\": \"1\",\n  \"c\": \"3\"\n}\n",
    );
    let globs = ["*.json".to_string()];
    let b = Batch {
        json_union: &globs,
        ..fx.batch(None, true)
    };
    let a = b.assemble(&ts, &nop).unwrap();
    assert_eq!(a.merged, [1, 2]);
    assert_eq!(a.resolved, [2]);
    assert!(a.ejected.is_empty() && a.deferred.is_empty() && a.unkept.is_empty());
    assert_eq!(
        std::fs::read_to_string(fx.int_wt.join("L.json")).unwrap(),
        "{\n  \"a\": \"1\",\n  \"b\": \"2\",\n  \"c\": \"3\"\n}\n"
    );
    assert_eq!(sh(&fx.int_wt, &["status", "--porcelain"]), "");
}

#[test]
fn json_union_leaves_a_key_changed_differently_on_both_sides() {
    let fx = Fx::new();
    let ts = catalogue_tasks(&fx, "{\n  \"a\": \"X\"\n}\n", "{\n  \"a\": \"Y\"\n}\n");
    let globs = ["*.json".to_string()];
    let b = Batch {
        json_union: &globs,
        ..fx.batch(None, true)
    };
    let a = b.assemble(&ts, &nop).unwrap();
    assert_eq!(a.merged, [1]);
    assert_eq!(a.deferred.len(), 1);
}

#[test]
fn a_glob_that_does_not_match_keeps_todays_behaviour() {
    let fx = Fx::new();
    let ts = catalogue_tasks(
        &fx,
        "{\n  \"a\": \"1\",\n  \"b\": \"2\"\n}\n",
        "{\n  \"a\": \"1\",\n  \"c\": \"3\"\n}\n",
    );
    let globs = ["other/*.json".to_string()];
    let b = Batch {
        json_union: &globs,
        ..fx.batch(None, true)
    };
    let a = b.assemble(&ts, &nop).unwrap();
    assert_eq!(a.merged, [1]);
    assert_eq!(a.deferred.len(), 1);
}

/// A file of twenty lines the batch edits at the top and other landings edit at the bottom, so
/// the two never conflict yet touch the same path.
fn big_body(top: &str, bottom: &str) -> String {
    let mut s = format!("{top}\n");
    for i in 2..20 {
        s.push_str(&format!("line {i}\n"));
    }
    s.push_str(&format!("{bottom}\n"));
    s
}

fn land_big(fx: &Fx, top: &str, bottom: &str) {
    let other = fx.root.join("other");
    if !other.exists() {
        sh(
            &fx.root,
            &[
                "clone",
                "-q",
                fx.origin.to_str().unwrap(),
                other.to_str().unwrap(),
            ],
        );
    }
    sh(&other, &["pull", "-q", "origin", "main"]);
    write_commit(&other, "big.txt", &big_body(top, bottom));
    sh(&other, &["push", "-q", "origin", "HEAD:main"]);
}

#[test]
fn moves_that_touch_none_of_the_batchs_files_do_not_use_up_the_fold_limit() {
    let fx = Fx::new();
    let ts = [fx.branch("t1", "a.txt", "a\n")];
    let b = fx.batch(None, true);
    let a = b.assemble(&ts, &nop).unwrap();
    land_elsewhere(&fx, "z0.txt");
    let mut n = 0;
    // Seven sibling landings during re-verification: more than max_fold (3), none touching a.txt.
    let f = b
        .finish(
            &a,
            &mut |_| {
                n += 1;
                if n < 8 {
                    land_elsewhere(&fx, &format!("m{n}.txt"));
                }
                true
            },
            &nop,
        )
        .unwrap()
        .unwrap();
    let Finish::Promoted { commit, folds } = f else {
        panic!("{f:?}")
    };
    assert!(folds > 3, "{folds}");
    assert_eq!(fx.origin_main(), commit);
}

#[test]
fn moves_that_touch_the_batchs_files_still_give_up_after_max_fold() {
    let fx = Fx::new();
    land_big(&fx, "line 1", "end");
    sh(&fx.repo, &["fetch", "-q", "origin"]);
    let ts = [fx.branch("t1", "big.txt", &big_body("top changed", "end"))];
    let b = fx.batch(None, true);
    let a = b.assemble(&ts, &nop).unwrap();
    land_big(&fx, "line 1", "end 0");
    let mut n = 0;
    let f = b
        .finish(
            &a,
            &mut |_| {
                n += 1;
                land_big(&fx, "line 1", &format!("end {n}"));
                true
            },
            &nop,
        )
        .unwrap()
        .unwrap();
    assert!(matches!(f, Finish::BaseKeptMoving), "{f:?}");
    assert_eq!(
        n, 3,
        "the fourth touching move gives up before re-verifying"
    );
    assert!(
        git::run(&fx.origin, &["show", "main:big.txt"])
            .unwrap()
            .starts_with("line 1\n"),
        "an unverified tree reached the base"
    );
}

/// Two tasks that conflict in `shared.txt`, and one more file the first task may not conflict in.
fn scoped(fx: &Fx, cmd: &str) -> mason_landing::batch::Assembled {
    let t1 = fx.branch("t1", "shared.txt", "from one\n");
    let t2 = fx.branch("t2", "shared.txt", "from two\n");
    let b = fx.batch(Some(cmd), true);
    b.assemble(&[t1, t2], &nop).unwrap()
}

fn assert_set_aside(fx: &Fx, a: &mason_landing::batch::Assembled) {
    assert_eq!(a.merged, [1]);
    assert!(a.resolved.is_empty());
    assert_eq!(a.deferred.len() + a.ejected.len(), 1);
    assert_eq!(a.outside.len(), 1);
    assert_eq!(sh(&fx.int_wt, &["status", "--porcelain"]), "");
    assert_eq!(
        std::fs::read_to_string(fx.int_wt.join("shared.txt")).unwrap(),
        "from one\n"
    );
    assert!(!fx.int_wt.join("stray.txt").exists());
}

#[test]
fn a_resolver_that_edits_an_unconflicted_file_is_refused() {
    let fx = Fx::new();
    let a = scoped(
        &fx,
        "printf 'both\\n' > shared.txt; printf 'x\\n' > stray.txt; git add stray.txt",
    );
    assert_set_aside(&fx, &a);
    assert!(a.outside[0].what.contains("stray.txt"), "{:?}", a.outside);
}

#[test]
fn a_resolver_that_adds_a_new_file_is_refused() {
    let fx = Fx::new();
    let a = scoped(
        &fx,
        "printf 'both\\n' > shared.txt; printf 'x\\n' > stray.txt",
    );
    assert_set_aside(&fx, &a);
}

#[test]
fn a_resolver_that_commits_twice_is_refused() {
    let fx = Fx::new();
    let a = scoped(
        &fx,
        "printf 'both\\n' > shared.txt && git add shared.txt \
         && git -c user.name=t -c user.email=t@t commit -q --no-edit \
         && printf 'again\\n' > shared.txt \
         && git -c user.name=t -c user.email=t@t commit -q -a -m again",
    );
    assert_eq!(a.merged, [1]);
    assert!(a.resolved.is_empty());
    assert_eq!(a.outside.len(), 1);
    assert_eq!(sh(&fx.int_wt, &["status", "--porcelain"]), "");
    assert_eq!(
        std::fs::read_to_string(fx.int_wt.join("shared.txt")).unwrap(),
        "from one\n"
    );
}

#[test]
fn a_resolver_that_touches_only_the_conflicted_file_is_merged() {
    let fx = Fx::new();
    let a = scoped(&fx, "printf 'both\\n' > shared.txt");
    assert_eq!(a.merged, [1, 2]);
    assert_eq!(a.resolved, [2]);
    assert!(a.outside.is_empty() && a.held.is_empty());
}

#[test]
fn the_check_hook_can_hold_a_resolution() {
    let fx = Fx::new();
    let t1 = fx.branch("t1", "shared.txt", "from one\n");
    let t2 = fx.branch("t2", "shared.txt", "from two\n");
    let seen = std::sync::Mutex::new(vec![]);
    let hook = |task: u64, files: &[String], diff: &str| -> Result<(), String> {
        seen.lock()
            .unwrap()
            .push((task, files.to_vec(), diff.to_string()));
        Err("no".to_string())
    };
    let b = Batch {
        check: Some(&hook),
        ..fx.batch(Some("printf 'both\\n' > shared.txt"), true)
    };
    let a = b.assemble(&[t1, t2], &nop).unwrap();
    assert_eq!(a.merged, [1]);
    assert_eq!(a.held.len(), 1);
    assert_eq!(a.held[0].id, 2);
    let seen = seen.lock().unwrap();
    assert_eq!(seen[0].0, 2);
    assert_eq!(seen[0].1, ["shared.txt"]);
    assert!(seen[0].2.contains("+both"), "{}", seen[0].2);
    assert_eq!(sh(&fx.int_wt, &["status", "--porcelain"]), "");
}

#[test]
fn the_resolver_command_sees_only_the_allowed_environment() {
    let fx = Fx::new();
    std::env::set_var("MASON_TEST_SECRET_2393", "token");
    let out = fx.root.join("env.txt");
    let cmd = format!("env > '{}'; printf 'both\\n' > shared.txt", out.display());
    let a = scoped(&fx, &cmd);
    assert_eq!(a.merged, [1, 2]);
    let env = std::fs::read_to_string(&out).unwrap();
    assert!(!env.contains("MASON_TEST_SECRET_2393"), "{env}");
    assert!(env.contains("MASON_TASK=2") && env.contains("MASON_CONFLICT_FILES=shared.txt"));
    assert!(env.contains("GIT_TERMINAL_PROMPT=0"));
}

#[test]
fn a_commit_made_during_reverify_is_not_promoted() {
    let fx = Fx::new();
    let ts = [fx.branch("t1", "a.txt", "a\n")];
    let b = fx.batch(None, true);
    let a = b.assemble(&ts, &nop).unwrap();
    land_elsewhere(&fx, "z.txt");
    let before = fx.origin_main();
    let wt = fx.int_wt.clone();
    let f = b
        .finish(
            &a,
            &mut |_| {
                write_commit(&wt, "sneaky.txt", "x\n");
                true
            },
            &nop,
        )
        .unwrap()
        .unwrap();
    let Finish::Tampered {
        expected,
        found,
        dirty,
    } = f
    else {
        panic!("{f:?}")
    };
    assert_ne!(expected, found);
    assert!(dirty.is_empty());
    assert_eq!(fx.origin_main(), before);
}

#[test]
fn a_tracked_file_changed_during_reverify_is_not_promoted() {
    let fx = Fx::new();
    let ts = [fx.branch("t1", "a.txt", "a\n")];
    let b = fx.batch(None, true);
    let a = b.assemble(&ts, &nop).unwrap();
    land_elsewhere(&fx, "z.txt");
    let before = fx.origin_main();
    let wt = fx.int_wt.clone();
    let f = b
        .finish(
            &a,
            &mut |_| {
                std::fs::write(wt.join("a.txt"), "changed\n").unwrap();
                true
            },
            &nop,
        )
        .unwrap()
        .unwrap();
    let Finish::Tampered {
        expected,
        found,
        dirty,
    } = f
    else {
        panic!("{f:?}")
    };
    assert_eq!(expected, found);
    assert!(dirty.iter().any(|l| l.contains("a.txt")), "{dirty:?}");
    assert_eq!(fx.origin_main(), before);
}

#[test]
fn a_clean_fold_and_reverify_promotes_the_post_fold_merge_commit() {
    let fx = Fx::new();
    let ts = [fx.branch("t1", "a.txt", "a\n")];
    let b = fx.batch(None, true);
    let a = b.assemble(&ts, &nop).unwrap();
    land_elsewhere(&fx, "z.txt");
    let f = b.finish(&a, &mut |_| true, &nop).unwrap().unwrap();
    let Finish::Promoted { commit, folds } = f else {
        panic!("{f:?}")
    };
    assert_eq!(folds, 1);
    assert_ne!(commit, a.head);
    assert_eq!(fx.origin_main(), commit);
}

fn lock_path(wt: &Path) -> PathBuf {
    wt.join(sh(wt, &["rev-parse", "--git-path", "index.lock"]))
}

#[test]
fn a_stale_index_lock_is_cleared_by_recreating_the_worktree() {
    let fx = Fx::new();
    let t1 = fx.branch("t1", "a.txt", "a\n");
    let t2 = fx.branch("t2", "b.txt", "b\n");
    let b = fx.batch(None, true);
    b.assemble(std::slice::from_ref(&t1), &nop).unwrap();
    let lock = lock_path(&fx.int_wt);
    std::fs::write(&lock, "").unwrap();
    let a = b.assemble(&[t1, t2], &nop).unwrap();
    assert_eq!(a.merged, [1, 2]);
    assert!(!lock_path(&fx.int_wt).exists());
    assert_eq!(a.notes.len(), 1);
}

#[test]
fn a_lock_left_by_a_killed_resolver_does_not_fail_the_next_merge() {
    let fx = Fx::new();
    let t1 = fx.branch("t1", "shared.txt", "from one\n");
    let t2 = fx.branch("t2", "shared.txt", "from two\n");
    let t3 = fx.branch("t3", "c.txt", "c\n");
    std::env::set_var("MASON_RESOLVER_TIMEOUT_SECS", "1");
    let b = fx.batch(
        Some("touch \"$(git rev-parse --git-path index.lock)\"; sleep 600"),
        true,
    );
    let r = b.assemble(&[t1, t2, t3], &nop);
    std::env::remove_var("MASON_RESOLVER_TIMEOUT_SECS");
    let a = r.unwrap();
    assert!(a.merged.contains(&3), "{a:?}");
}
