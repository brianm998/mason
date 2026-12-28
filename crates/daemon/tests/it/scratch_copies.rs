// SPDX-License-Identifier: GPL-3.0-or-later
//! A scratch world's starting repositories are copies of ones made by git once: each copy
//! names only its own directories, shares nothing with another, and works with git.

#![cfg(unix)]

use crate::support::template::{fetched_already, read_ref};
use crate::support::*;
use mason_landing::git;
use serde_json::json;

fn world() -> Scratch {
    Scratch::new("true", json!({"steps": {}}))
}

fn url(repo: &std::path::Path) -> String {
    sh(repo, &["config", "remote.origin.url"])
}

#[test]
fn a_copied_world_names_its_own_directories_and_is_whole() {
    let (a, b) = (world(), world());
    for s in [&a, &b] {
        assert_eq!(url(&s.repo), s.origin.display().to_string());
        assert_eq!(
            sh(&s.repo, &["rev-parse", "--abbrev-ref", "HEAD"]),
            "owner-work"
        );
        assert_eq!(sh(&s.repo, &["status", "--porcelain"]), "");
        sh(&s.repo, &["fsck", "--strict"]);
        sh(&s.origin, &["fsck", "--strict"]);
        assert!(fetched_already(&s.repo, &s.origin));
        assert_eq!(s.origin_log(), ["init"]);
        // Tests write their own hooks here; git's inert examples are not copied.
        for hooks in [s.origin.join("hooks"), s.repo.join(".git/hooks")] {
            let names: Vec<_> = std::fs::read_dir(&hooks).unwrap().collect();
            assert!(names.is_empty(), "{}: {names:?}", hooks.display());
        }
    }
    a.push_files(&[("only.txt", "a\n")], "in a");
    assert_eq!(a.origin_log(), ["in a", "init"]);
    assert_eq!(b.origin_log(), ["init"]);
    // Behind now, so a fetch would move a ref and is not skipped.
    assert!(!fetched_already(&a.repo, &a.origin));
}

#[test]
fn test_worlds_stores_do_not_sync_to_disk() {
    let s = world();
    assert!(s.config().relaxed_store_sync, "in-process daemons");
    let d = s.start();
    assert_eq!(d.store.synchronous().unwrap(), 0, "OFF");
}

#[test]
fn a_copied_first_push_leaves_what_git_would() {
    // A content of its own, so the first of these makes the push and the second copies it.
    let files = [("dir/copied.txt", "copied\n"), ("top.txt", "top\n")];
    let (a, b) = (world(), world());
    for s in [&a, &b] {
        s.push_files(&files, "setup");
        assert_eq!(s.origin_log(), ["setup", "init"]);
        assert_eq!(sh(&s.origin, &["show", "main:dir/copied.txt"]), "copied");
        let pusher = s.repo.parent().unwrap().join("pusher");
        assert_eq!(url(&pusher), s.origin.display().to_string());
        assert_eq!(sh(&pusher, &["status", "--porcelain"]), "");
        sh(&pusher, &["fsck", "--strict"]);
        sh(&s.origin, &["fsck", "--strict"]);
        // The next push goes through git, from the copied clone.
        s.push_files(&[("top.txt", "again\n")], "again");
        assert_eq!(s.origin_log(), ["again", "setup", "init"]);
    }
}

#[test]
fn a_ref_is_read_from_its_files_as_git_reads_it() {
    let s = world();
    let head = sh(&s.repo, &["rev-parse", "origin/main"]);
    assert_eq!(tip_of(&s.repo, "origin/main"), head);
    sh(&s.repo, &["pack-refs", "--all"]);
    assert_eq!(
        read_ref(&s.repo.join(".git"), "refs/remotes/origin/main"),
        Some(head)
    );
    assert_eq!(read_ref(&s.repo.join(".git"), "refs/heads/none"), None);
    // A branch on the remote that the clone lacks, or a tag, means a fetch has work.
    git::run(&s.origin, &["tag", "v1", "main"]).unwrap();
    assert!(!fetched_already(&s.repo, &s.origin));
}
