// SPDX-License-Identifier: GPL-3.0-or-later

//! The built-in conflict resolver (task 2099) against real git, with a scripted agent: a
//! resolvable conflict lands with no develop round, a resolution that drops a landed line is
//! refused and the task ejected, and a session that times out ejects.

use mason_landing::agent::{ConflictAgent, End, Outcome, Request};
use mason_landing::batch::{Batch, BatchTask};
use mason_landing::git::{self, CatchUp};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

static NO_KNOWN: mason_landing::resolve::Resolvers = mason_landing::resolve::Resolvers {
    migrations: Vec::new(),
    sorted_lines: Vec::new(),
    generated_lists: Vec::new(),
    append_lines: Vec::new(),
    sorted_rows: Vec::new(),
    token_lines: Vec::new(),
    generated: Vec::new(),
};

fn sh(cwd: &Path, args: &[&str]) -> String {
    mason_landing::git::quiet_test_repos();
    git::run(cwd, args).unwrap_or_else(|e| panic!("{e}"))
}

fn write_commit(cwd: &Path, name: &str, body: &str) {
    std::fs::write(cwd.join(name), body).unwrap();
    sh(cwd, &["add", "-A"]);
    sh(cwd, &["commit", "-q", "-m", &format!("edit {name}")]);
}

/// What the scripted session does to the conflicted file.
enum Script {
    Write(&'static str),
    TimeOut,
    /// Resolves the conflict and also writes a new file.
    WriteAndAdd(&'static str),
}

#[derive(Debug)]
struct Fake {
    script: Mutex<Option<Script>>,
    seen: Mutex<Vec<Outcome>>,
    asked: Mutex<Vec<String>>,
}

impl std::fmt::Debug for Script {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Script")
    }
}

impl Fake {
    fn new(s: Script) -> Fake {
        Fake {
            script: Mutex::new(Some(s)),
            seen: Mutex::new(vec![]),
            asked: Mutex::new(vec![]),
        }
    }
    fn outcomes(&self) -> Vec<Outcome> {
        self.seen.lock().unwrap().clone()
    }
}

impl ConflictAgent for Fake {
    fn resolve(&self, req: &Request<'_>) -> End {
        self.asked.lock().unwrap().push(req.context.clone());
        match self.script.lock().unwrap().take() {
            Some(Script::Write(body)) => {
                for f in &req.files {
                    std::fs::write(req.wt.join(f), body).unwrap();
                }
                End::Done
            }
            Some(Script::WriteAndAdd(body)) => {
                for f in &req.files {
                    std::fs::write(req.wt.join(f), body).unwrap();
                }
                std::fs::write(req.wt.join("stray.txt"), "x\n").unwrap();
                End::Done
            }
            Some(Script::TimeOut) => End::TimedOut,
            None => End::Failed("no script".into()),
        }
    }
    fn record(&self, _task: u64, _files: &[String], outcome: Outcome) {
        self.seen.lock().unwrap().push(outcome);
    }
}

struct Fx {
    _d: tempfile::TempDir,
    root: PathBuf,
    repo: PathBuf,
    int_wt: PathBuf,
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
            repo,
            root,
            _d: d,
        }
    }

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

    /// The base moves: a line lands in `file`.
    fn land(&self, file: &str, body: &str) {
        write_commit(&self.repo, file, body);
        sh(&self.repo, &["push", "-q", "origin", "main"]);
    }

    fn batch<'a>(&'a self, agent: &'a dyn ConflictAgent) -> Batch<'a> {
        Batch {
            repo: &self.repo,
            int_wt: &self.int_wt,
            int_branch: "mason/int/p/b1",
            base: "main",
            remote: Some("origin"),
            resolver: None,
            json_union: &[],
            known: &NO_KNOWN,
            agent: Some(agent),
            check: None,
            max_fold: 3,
            push_backoff: &[],
        }
    }
}

fn nop(_: &str) {}

#[test]
fn a_resolvable_conflict_lands_with_no_develop_round() {
    let fx = Fx::new();
    let t1 = fx.branch("t1", "shared.txt", "from one\n");
    let t2 = fx.branch("t2", "shared.txt", "from two\n");
    let agent = Fake::new(Script::Write("from one\nfrom two\n"));
    let a = fx.batch(&agent).assemble(&[t1, t2], &nop).unwrap();
    assert_eq!(a.merged, [1, 2]);
    assert_eq!(a.resolved, [2]);
    assert!(a.ejected.is_empty() && a.deferred.is_empty() && a.unkept.is_empty());
    assert_eq!(agent.outcomes(), [Outcome::Resolved]);
    // The session was shown both sides and the markers.
    let ctx = agent.asked.lock().unwrap()[0].clone();
    assert!(ctx.contains("from one") && ctx.contains("<<<<<<<"), "{ctx}");
    assert_eq!(sh(&fx.int_wt, &["status", "--porcelain"]), "");
}

#[test]
fn a_resolution_that_drops_a_landed_line_is_refused_and_ejected() {
    let fx = Fx::new();
    let t1 = fx.branch("t1", "shared.txt", "from the task\n");
    fx.land("shared.txt", "landed on the base\n");
    // Keeping only the task's side loses the line the base landed.
    let agent = Fake::new(Script::Write("from the task\n"));
    let b = fx.batch(&agent);
    let a = b.assemble(&[t1], &nop).unwrap();
    assert!(a.merged.is_empty() && a.resolved.is_empty());
    assert_eq!(a.ejected.len(), 1);
    assert_eq!(agent.outcomes(), [Outcome::AuditRefused]);
    // Nothing of the refused merge is left in the integration tree.
    assert_eq!(sh(&fx.int_wt, &["status", "--porcelain"]), "");
    assert_eq!(
        std::fs::read_to_string(fx.int_wt.join("shared.txt")).unwrap(),
        "landed on the base\n"
    );
}

#[test]
fn a_session_that_times_out_ejects() {
    let fx = Fx::new();
    let t1 = fx.branch("t1", "shared.txt", "from the task\n");
    fx.land("shared.txt", "landed on the base\n");
    let agent = Fake::new(Script::TimeOut);
    let a = fx.batch(&agent).assemble(&[t1], &nop).unwrap();
    assert_eq!(a.ejected.len(), 1);
    assert!(a.merged.is_empty());
    assert_eq!(agent.outcomes(), [Outcome::TimedOut]);
    assert_eq!(sh(&fx.int_wt, &["status", "--porcelain"]), "");
}

#[test]
fn a_session_that_leaves_markers_ejects() {
    let fx = Fx::new();
    let t1 = fx.branch("t1", "shared.txt", "from the task\n");
    fx.land("shared.txt", "landed on the base\n");
    let agent = Fake::new(Script::Write(
        "<<<<<<< ours\nx\n=======\ny\n>>>>>>> theirs\n",
    ));
    let a = fx.batch(&agent).assemble(&[t1], &nop).unwrap();
    assert_eq!(a.ejected.len(), 1);
    assert_eq!(agent.outcomes(), [Outcome::Unresolved]);
    assert_eq!(sh(&fx.int_wt, &["status", "--porcelain"]), "");
}

#[test]
fn the_test_step_fold_uses_the_same_session() {
    let fx = Fx::new();
    let t = fx.branch("t1", "shared.txt", "from the task\n");
    fx.land("shared.txt", "landed on the base\n");
    sh(&fx.repo, &["fetch", "-q", "origin"]);
    let wt = fx.root.join("wt-t1");
    // A session that drops the landed line leaves the branch as it was and reports the conflict.
    let bad = Fake::new(Script::Write("from the task\n"));
    match git::catch_up_agent(&wt, "origin/main", &[], &NO_KNOWN, &bad, 1).unwrap() {
        CatchUp::Conflict(f) => assert!(f.contains("shared.txt")),
        other => panic!("{other:?}"),
    }
    assert_eq!(sh(&wt, &["rev-parse", "HEAD"]), t.head);
    assert_eq!(sh(&wt, &["status", "--porcelain"]), "");
    assert_eq!(bad.outcomes(), [Outcome::AuditRefused]);
    // One that keeps both sides is folded in.
    let good = Fake::new(Script::Write("landed on the base\nfrom the task\n"));
    assert_eq!(
        git::catch_up_agent(&wt, "origin/main", &[], &NO_KNOWN, &good, 1).unwrap(),
        CatchUp::Merged
    );
    assert_eq!(good.outcomes(), [Outcome::Resolved]);
    assert!(git::is_ancestor(&wt, "origin/main", "HEAD"));
}

#[test]
fn a_session_that_adds_a_file_is_refused_and_the_tree_is_put_back() {
    let fx = Fx::new();
    let t1 = fx.branch("t1", "shared.txt", "from the task\n");
    fx.land("shared.txt", "landed on the base\n");
    let agent = Fake::new(Script::WriteAndAdd("landed on the base\nfrom the task\n"));
    let a = fx.batch(&agent).assemble(&[t1], &nop).unwrap();
    assert!(a.merged.is_empty());
    assert_eq!(a.ejected.len(), 1);
    assert_eq!(agent.outcomes(), [Outcome::ScopeRefused]);
    assert!(!fx.int_wt.join("stray.txt").exists());
    assert_eq!(sh(&fx.int_wt, &["status", "--porcelain"]), "");
    assert_eq!(
        std::fs::read_to_string(fx.int_wt.join("shared.txt")).unwrap(),
        "landed on the base\n"
    );
}
