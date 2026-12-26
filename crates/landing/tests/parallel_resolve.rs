// SPDX-License-Identifier: GPL-3.0-or-later

//! Resolving independent conflicts in parallel and reporting how assembly goes (task 2818),
//! against real git with a scripted agent.

use mason_landing::agent::{ConflictAgent, End, Outcome, Request};
use mason_landing::batch::{AsmProgress, AssembleOpts, Batch, BatchTask};
use mason_landing::git;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

static NO_KNOWN: mason_landing::resolve::Resolvers = mason_landing::resolve::Resolvers {
    migrations: Vec::new(),
    sorted_lines: Vec::new(),
    append_lines: Vec::new(),
    sorted_rows: Vec::new(),
    token_lines: Vec::new(),
    generated: Vec::new(),
    generated_lists: Vec::new(),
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

/// Resolves a conflict by keeping both sides' line for the file. `gather` makes each session
/// wait (bounded) until that many are running at once, so parallelism shows without a clock.
#[derive(Debug)]
struct Agent {
    gather: usize,
    running: AtomicUsize,
    most: AtomicUsize,
    asked: Mutex<Vec<u64>>,
    seen: Mutex<Vec<(u64, Outcome)>>,
    /// Tasks whose resolution drops the landed line.
    drops: Vec<u64>,
    /// File -> the whole body to write, when it is not the two lines.
    bodies: Vec<(&'static str, &'static str)>,
}

impl Agent {
    fn new(gather: usize) -> Agent {
        Agent {
            gather,
            running: AtomicUsize::new(0),
            most: AtomicUsize::new(0),
            asked: Mutex::new(vec![]),
            seen: Mutex::new(vec![]),
            drops: vec![],
            bodies: vec![],
        }
    }
}

impl ConflictAgent for Agent {
    fn resolve(&self, req: &Request<'_>) -> End {
        self.asked.lock().unwrap().push(req.task);
        let now = self.running.fetch_add(1, Ordering::SeqCst) + 1;
        self.most.fetch_max(now, Ordering::SeqCst);
        // Bounded wait for the others to arrive; a serial run just goes on after the bound.
        for _ in 0..3000 {
            if self.running.load(Ordering::SeqCst) >= self.gather {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        for f in &req.files {
            let body = self
                .bodies
                .iter()
                .find(|(n, _)| n == f)
                .map(|(_, b)| b.to_string())
                .unwrap_or_else(|| {
                    if self.drops.contains(&req.task) {
                        format!("from {f}\n")
                    } else {
                        format!("landed {f}\nfrom {f}\n")
                    }
                });
            std::fs::write(req.wt.join(f), body).unwrap();
        }
        self.running.fetch_sub(1, Ordering::SeqCst);
        End::Done
    }
    fn record(&self, task: u64, _files: &[String], outcome: Outcome) {
        self.seen.lock().unwrap().push((task, outcome));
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
        write_commit(&repo, "README", "x\n");
        write_commit(&repo, "b.txt", "l1\nl2\nl3\nl4\nl5\n");
        sh(&repo, &["push", "-q", "origin", "main"]);
        Fx {
            int_wt: root.join("int"),
            repo,
            root,
            _d: d,
        }
    }

    fn branch(&self, id: u64, file: &str, body: &str) -> BatchTask {
        let name = format!("t{id}");
        let wt = self.root.join(format!("wt-{name}"));
        git::ensure_worktree(&self.repo, &wt, &format!("mason/{name}"), "origin/main").unwrap();
        write_commit(&wt, file, body);
        let head = sh(&wt, &["rev-parse", "HEAD"]);
        BatchTask {
            id,
            branch: format!("mason/{name}"),
            head,
            removes: vec![],
        }
    }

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

    /// `n` tasks that each add their own file, which the base then adds differently.
    fn conflicting(&self, ids: &[u64]) -> Vec<BatchTask> {
        let tasks: Vec<BatchTask> = ids
            .iter()
            .map(|i| self.branch(*i, &format!("f{i}.txt"), &format!("from f{i}.txt\n")))
            .collect();
        for i in ids {
            self.land(&format!("f{i}.txt"), &format!("landed f{i}.txt\n"));
        }
        tasks
    }
}

fn nop(_: &str) {}

#[test]
fn independent_conflicts_resolve_at_once_and_merge_in_queue_order() {
    let fx = Fx::new();
    let tasks = fx.conflicting(&[1, 2, 3]);
    let agent = Agent::new(3);
    let opts = AssembleOpts {
        progress: None,
        parallel: 3,
    };
    let a = fx
        .batch(&agent)
        .assemble_with(None, &tasks, &nop, opts)
        .unwrap();
    assert_eq!(a.merged, [1, 2, 3]);
    assert_eq!(a.resolved, [1, 2, 3]);
    assert!(a.ejected.is_empty() && a.deferred.is_empty() && a.unkept.is_empty());
    assert_eq!(agent.most.load(Ordering::SeqCst), 3, "sessions overlapped");
    // The batch record lists each run with its outcome.
    let mut runs: Vec<_> = a
        .runs
        .iter()
        .map(|r| (r.task, r.outcome.as_str(), r.parallel))
        .collect();
    runs.sort();
    assert_eq!(
        runs,
        [
            (1, "resolved", true),
            (2, "resolved", true),
            (3, "resolved", true)
        ]
    );
    assert_eq!(sh(&fx.int_wt, &["status", "--porcelain"]), "");
    for i in [1, 2, 3] {
        let got = std::fs::read_to_string(fx.int_wt.join(format!("f{i}.txt"))).unwrap();
        assert_eq!(got, format!("landed f{i}.txt\nfrom f{i}.txt\n"));
    }
    // The merge commits follow the queue's order.
    let log = sh(&fx.int_wt, &["log", "--first-parent", "--format=%s", "-3"]);
    assert_eq!(
        log.lines().collect::<Vec<_>>(),
        [
            "Merge branch 'mason/t3'",
            "Merge branch 'mason/t2'",
            "Merge branch 'mason/t1'"
        ]
    );
    // The side worktrees and refs are gone.
    assert!(!fx.root.join("int.res1").exists());
    assert_eq!(sh(&fx.repo, &["for-each-ref", "refs/mason/resolved"]), "");
}

#[test]
fn a_resolution_that_no_longer_applies_is_redone_in_series() {
    let fx = Fx::new();
    // t1 conflicts on its own file and also changes line 3 of b.txt, which merges with the base
    // alone. t2 conflicts with the base on line 1 of b.txt and changes line 3 too.
    let t1 = {
        let wt = fx.root.join("wt-t1");
        git::ensure_worktree(&fx.repo, &wt, "mason/t1", "origin/main").unwrap();
        std::fs::write(wt.join("f1.txt"), "from f1.txt\n").unwrap();
        std::fs::write(wt.join("b.txt"), "l1\nl2\nt1-3\nl4\nl5\n").unwrap();
        sh(&wt, &["add", "-A"]);
        sh(&wt, &["commit", "-q", "-m", "t1"]);
        BatchTask {
            id: 1,
            branch: "mason/t1".into(),
            head: sh(&wt, &["rev-parse", "HEAD"]),
            removes: vec![],
        }
    };
    let t2 = fx.branch(2, "b.txt", "t2-1\nl2\nt2-3\nl4\nl5\n");
    fx.land("f1.txt", "landed f1.txt\n");
    fx.land("b.txt", "landed-1\nl2\nl3\nl4\nl5\n");
    let mut agent = Agent::new(2);
    agent.bodies = vec![("b.txt", "landed-1\nt2-1\nl2\nt1-3\nt2-3\nl4\nl5\n")];
    let opts = AssembleOpts {
        progress: None,
        parallel: 2,
    };
    let a = fx
        .batch(&agent)
        .assemble_with(None, &[t1, t2], &nop, opts)
        .unwrap();
    assert_eq!(a.merged, [1, 2]);
    assert!(a.ejected.is_empty() && a.deferred.is_empty());
    // t2 was asked twice: once off to the side, once in series on what t1 left.
    let asked = agent.asked.lock().unwrap().clone();
    assert_eq!(asked.iter().filter(|t| **t == 2).count(), 2, "{asked:?}");
    let t2_runs: Vec<_> = a.runs.iter().filter(|r| r.task == 2).collect();
    assert_eq!(t2_runs.len(), 2);
    assert_eq!(t2_runs[0].outcome, "not-applied");
    assert_eq!(t2_runs[1].outcome, "resolved");
    assert!(!t2_runs[1].parallel);
    assert_eq!(
        std::fs::read_to_string(fx.int_wt.join("b.txt")).unwrap(),
        "landed-1\nt2-1\nl2\nt1-3\nt2-3\nl4\nl5\n"
    );
}

#[test]
fn an_audit_refusal_sets_aside_only_that_task() {
    let fx = Fx::new();
    let tasks = fx.conflicting(&[1, 2, 3]);
    let mut agent = Agent::new(3);
    agent.drops = vec![2];
    let opts = AssembleOpts {
        progress: None,
        parallel: 3,
    };
    let a = fx
        .batch(&agent)
        .assemble_with(None, &tasks, &nop, opts)
        .unwrap();
    assert_eq!(a.merged, [1, 3]);
    assert_eq!(a.ejected.len(), 1);
    assert_eq!(a.ejected[0].id, 2);
    let outcome = |t: u64| a.runs.iter().find(|r| r.task == t).unwrap().outcome.clone();
    assert_eq!(outcome(1), "resolved");
    assert_eq!(outcome(2), "audit-refused");
    assert_eq!(outcome(3), "resolved");
    assert_eq!(sh(&fx.int_wt, &["status", "--porcelain"]), "");
}

#[test]
fn progress_counts_each_resolution_of_the_conflicts_found() {
    let fx = Fx::new();
    // Four tasks, three of which conflict with the base.
    let mut tasks = fx.conflicting(&[1, 2, 3]);
    let wt = fx.root.join("wt-t4");
    git::ensure_worktree(&fx.repo, &wt, "mason/t4", "origin/main").unwrap();
    write_commit(&wt, "clean.txt", "fine\n");
    tasks.push(BatchTask {
        id: 4,
        branch: "mason/t4".into(),
        head: sh(&wt, &["rev-parse", "HEAD"]),
        removes: vec![],
    });
    let agent = Agent::new(1);
    let seen: Mutex<Vec<AsmProgress>> = Mutex::new(vec![]);
    let cb = |p: &AsmProgress| seen.lock().unwrap().push(p.clone());
    let opts = AssembleOpts {
        progress: Some(&cb),
        parallel: 1,
    };
    let a = fx
        .batch(&agent)
        .assemble_with(None, &tasks, &nop, opts)
        .unwrap();
    assert_eq!(a.merged, [1, 2, 3, 4]);
    let words: Vec<String> = seen
        .lock()
        .unwrap()
        .iter()
        .map(AsmProgress::words)
        .collect();
    for n in 0..=3 {
        let want = format!("resolving conflicts: {n} of 3");
        assert!(
            words.iter().any(|w| w.starts_with(&want)),
            "{want} in {words:#?}"
        );
    }
    assert!(
        words.iter().any(|w| w.contains("now #2 (f2.txt)")),
        "{words:#?}"
    );
    // The last report has everything merged.
    assert!(
        words.last().unwrap().ends_with("merged 4 of 4"),
        "{words:#?}"
    );
}

#[test]
fn a_batch_without_conflicts_reports_merging() {
    let p = AsmProgress {
        total: 5,
        done: 2,
        ..Default::default()
    };
    assert_eq!(p.words(), "merging: 2 of 5");
}
