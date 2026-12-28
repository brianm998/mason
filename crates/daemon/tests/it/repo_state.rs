// SPDX-License-Identifier: GPL-3.0-or-later

//! The repository service (s3318, decision 3071). Spawns are counted by the service itself
//! (`RepoState::spawns`), never timed, so the count is exact whatever else runs in this process.

use mason_daemon::repo_state::{Budget, RepoState};
use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) -> String {
    let o = Command::new("git")
        .current_dir(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@localhost"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .output()
        .expect("git runs");
    assert!(
        o.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

fn commit(dir: &Path, file: &str) -> String {
    std::fs::write(dir.join(file), file).unwrap();
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", file]);
    git(dir, &["rev-parse", "HEAD"])
}

fn repo() -> (tempfile::TempDir, String, String) {
    let t = tempfile::tempdir().unwrap();
    let d = t.path();
    git(d, &["init", "-q", "-b", "main"]);
    let a = commit(d, "a");
    let b = commit(d, "b");
    (t, a, b)
}

#[test]
fn answers_after_the_first_build_start_no_git() {
    let (t, a, b) = repo();
    let d = t.path();
    git(d, &["branch", "topic", &a]);
    let st = RepoState::open(d).unwrap();
    assert!(st.is_ancestor(&a, &b));
    let built = st.spawns();
    assert!(built >= 1);
    for _ in 0..1000 {
        assert!(st.is_ancestor(&a, &b));
        assert!(!st.is_ancestor(&b, &a));
        assert_eq!(st.rev_parse("main").as_deref(), Some(b.as_str()));
        assert_eq!(st.rev_parse("topic").as_deref(), Some(a.as_str()));
        assert!(st.branch_exists("topic"));
        assert!(!st.branch_exists("nope"));
        assert!(st.commit_exists(&a));
    }
    assert_eq!(st.merge_base(&a, &b).as_deref(), Some(a.as_str()));
    assert_eq!(st.first_parent_walk(&b, 10), vec![b.clone(), a.clone()]);
    assert_eq!(
        st.spawns(),
        built,
        "no git process after the graph was built"
    );
}

#[test]
fn a_ref_moved_by_mason_is_seen_at_once() {
    let (t, _a, b) = repo();
    let d = t.path();
    git(d, &["checkout", "-q", "-b", "side"]);
    let s = commit(d, "side");
    git(d, &["checkout", "-q", "main"]);
    let m = commit(d, "main2");
    let st = RepoState::open(d).unwrap();
    assert_eq!(st.rev_parse("main").as_deref(), Some(m.as_str()));
    st.git(&["merge", "--no-edit", "-q", "side"]).unwrap();
    let after_merge = st.spawns();
    let tip = git(d, &["rev-parse", "main"]);
    assert_ne!(tip, m);
    assert_eq!(st.rev_parse("main").as_deref(), Some(tip.as_str()));
    assert_eq!(st.spawns(), after_merge, "rev-parse started no git");
    // The graph catches up with one rev-list, then answers alone.
    assert!(st.is_ancestor(&s, &tip));
    assert!(st.is_ancestor(&b, &tip));
}

#[test]
fn a_ref_moved_outside_mason_is_seen_on_the_next_question() {
    let (t, _a, b) = repo();
    let d = t.path();
    let st = RepoState::open(d).unwrap();
    assert_eq!(st.rev_parse("main").as_deref(), Some(b.as_str()));
    assert!(!st.branch_exists("later"));
    let g0 = st.generation();
    let c = commit(d, "c");
    assert_eq!(st.rev_parse("main").as_deref(), Some(c.as_str()));
    assert!(st.generation() > g0);
    git(d, &["branch", "later"]);
    assert!(st.branch_exists("later"));
    git(d, &["pack-refs", "--all"]);
    assert_eq!(st.rev_parse("later").as_deref(), Some(c.as_str()));
    assert!(st.is_ancestor(&b, &c));
}

#[test]
fn a_missing_commit_is_answered_without_git_until_the_refs_change() {
    let (t, a, _b) = repo();
    let d = t.path();
    let st = RepoState::open(d).unwrap();
    let ghost = "1".repeat(40);
    assert!(!st.commit_exists(&ghost));
    let asked = st.spawns();
    for _ in 0..1000 {
        assert!(!st.commit_exists(&ghost));
        assert!(!st.is_ancestor(&ghost, &a));
        assert!(!st.is_ancestor(&a, &ghost));
    }
    assert_eq!(st.spawns(), asked);
    commit(d, "c");
    assert!(!st.commit_exists(&ghost));
    assert!(
        st.spawns() > asked,
        "a ref moved: the answer is checked again"
    );
}

#[test]
fn a_spawn_rate_over_the_budget_raises_one_alert_naming_the_call_site() {
    let mut b = Budget::default();
    let rates = vec![
        ("crates/daemon/src/hot.rs:10".to_string(), 180),
        ("crates/daemon/src/cool.rs:5".to_string(), 60),
    ];
    let mut raised = Vec::new();
    for _ in 0..10 {
        if let Some(t) = b.look(&rates, 200) {
            raised.push(t);
        }
    }
    assert_eq!(raised.len(), 1, "{raised:?}");
    assert!(
        raised[0].contains("crates/daemon/src/hot.rs:10"),
        "{}",
        raised[0]
    );
    assert!(!raised[0].contains("cool.rs"));
}
