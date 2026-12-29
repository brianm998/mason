// SPDX-License-Identifier: GPL-3.0-or-later

//! A task's conflict with the base resolved while it waits (#3052), against real git with a
//! scripted agent: the merge commit is kept under the task's ahead ref, its pinned head is
//! untouched, and its batch assembles without a resolver session. A refused resolution keeps
//! nothing and reports the conflict.

use mason_landing::agent::{ConflictAgent, End, Outcome, Request};
use mason_landing::ahead::{self, Ahead, BuildCheck, Checked};
use mason_landing::batch::{ahead_ref, Batch, BatchTask};
use mason_landing::git;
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

/// Writes `body` into every conflicted file when asked; counts the sessions.
#[derive(Debug)]
struct Fake {
    body: Option<&'static str>,
    asked: Mutex<u32>,
}

impl ConflictAgent for Fake {
    fn resolve(&self, req: &Request<'_>) -> End {
        *self.asked.lock().unwrap() += 1;
        match self.body {
            Some(b) => {
                for f in &req.files {
                    std::fs::write(req.wt.join(f), b).unwrap();
                }
                End::Done
            }
            None => End::Failed("no script".into()),
        }
    }
    fn record(&self, _task: u64, _files: &[String], _outcome: Outcome) {}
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
        BatchTask {
            id: name.trim_start_matches('t').parse().unwrap(),
            branch: format!("mason/{name}"),
            head: sh(&wt, &["rev-parse", "HEAD"]),
            removes: vec![],
        }
    }

    fn land(&self, file: &str, body: &str) {
        write_commit(&self.repo, file, body);
        sh(&self.repo, &["push", "-q", "origin", "main"]);
    }

    fn ahead(&self, t: &BatchTask, agent: &dyn ConflictAgent) -> Ahead {
        ahead::resolve(
            &self.repo,
            &self.root.join("ahead-wt"),
            t.id,
            &t.head,
            "origin/main",
            &[],
            &NO_KNOWN,
            agent,
            None,
        )
        .unwrap()
    }

    /// [`Fx::ahead`] with a shell command, run in the merged worktree, as the build check.
    fn ahead_checked(&self, t: &BatchTask, agent: &dyn ConflictAgent, cmd: &str) -> Ahead {
        let check = shell(cmd);
        let check: &BuildCheck<'_> = &check;
        ahead::resolve(
            &self.repo,
            &self.root.join("ahead-wt"),
            t.id,
            &t.head,
            "origin/main",
            &[],
            &NO_KNOWN,
            agent,
            Some(check),
        )
        .unwrap()
    }

    /// A task and a landed change that conflict in `shared.rs`.
    fn rust_conflict(&self) -> BatchTask {
        self.land("shared.rs", "one\n");
        let t = self.branch("t1", "shared.rs", "from the task\n");
        self.land("shared.rs", "landed on the base\n");
        t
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
fn a_conflict_resolved_ahead_assembles_without_a_resolver_session() {
    let fx = Fx::new();
    let t1 = fx.branch("t1", "shared.txt", "from the task\n");
    fx.land("shared.txt", "landed on the base\n");
    let resolver = Fake {
        body: Some("landed on the base\nfrom the task\n"),
        asked: Mutex::new(0),
    };
    let Ahead::Resolved(m) = fx.ahead(&t1, &resolver) else {
        panic!("not resolved");
    };
    assert_eq!(*resolver.asked.lock().unwrap(), 1);
    // The ref holds the merge commit, whose first parent is the task's pinned head.
    assert_eq!(sh(&fx.repo, &["rev-parse", &ahead_ref(1, &t1.head)]), m);
    assert_eq!(sh(&fx.repo, &["rev-parse", &format!("{m}^1")]), t1.head);
    // The task branch itself did not move, and no worktree is left behind.
    assert_eq!(sh(&fx.repo, &["rev-parse", "mason/t1"]), t1.head);
    assert!(!fx.root.join("ahead-wt").exists());
    // Assembling merges it cleanly: a session that would fail is never asked.
    let never = Fake {
        body: None,
        asked: Mutex::new(0),
    };
    let a = fx.batch(&never).assemble(&[t1], &nop).unwrap();
    assert_eq!(a.merged, [1]);
    assert!(a.resolved.is_empty() && a.ejected.is_empty() && a.runs.is_empty());
    assert_eq!(*never.asked.lock().unwrap(), 0);
    assert!(
        a.notes.iter().any(|n| n.contains("resolved ahead")),
        "{:?}",
        a.notes
    );
    assert_eq!(
        std::fs::read_to_string(fx.int_wt.join("shared.txt")).unwrap(),
        "landed on the base\nfrom the task\n"
    );
}

#[test]
fn a_refused_resolution_keeps_nothing_and_reports_the_conflict() {
    let fx = Fx::new();
    let t1 = fx.branch("t1", "shared.txt", "from the task\n");
    fx.land("shared.txt", "landed on the base\n");
    // Keeping only the task's side drops the line the base landed: the audit refuses it.
    let resolver = Fake {
        body: Some("from the task\n"),
        asked: Mutex::new(0),
    };
    match fx.ahead(&t1, &resolver) {
        Ahead::Refused(files) => assert!(files.contains("shared.txt"), "{files}"),
        other => panic!("{other:?}"),
    }
    assert!(!ahead::exists(&fx.repo, 1, &t1.head));
    assert!(!fx.root.join("ahead-wt").exists());
}

#[test]
fn a_clean_merge_is_kept_without_a_session_and_stale_refs_are_found() {
    let fx = Fx::new();
    let t1 = fx.branch("t1", "other.txt", "mine\n");
    fx.land("shared.txt", "landed on the base\n");
    let resolver = Fake {
        body: None,
        asked: Mutex::new(0),
    };
    // The base merges cleanly into the head: a merge commit is kept all the same, no session ran.
    assert!(matches!(fx.ahead(&t1, &resolver), Ahead::Resolved(_)));
    assert_eq!(*resolver.asked.lock().unwrap(), 0);
    assert!(ahead::stale_refs(&fx.repo, &[(1, t1.head.clone())]).is_empty());
    assert_eq!(
        ahead::stale_refs(&fx.repo, &[(2, "abc".into())]),
        vec![ahead_ref(1, &t1.head)]
    );
}

fn shell(cmd: &str) -> impl Fn(&Path) -> Checked + '_ {
    move |wt| {
        let out = std::process::Command::new("/bin/sh")
            .args(["-c", cmd])
            .current_dir(wt)
            .output()
            .unwrap();
        Checked::of(out.status.success(), &String::from_utf8_lossy(&out.stdout))
    }
}

/// Writes the next of `bodies` into every conflicted file and keeps what it was told.
#[derive(Debug)]
struct Script {
    bodies: Vec<&'static str>,
    asked: Mutex<Vec<String>>,
}

impl ConflictAgent for Script {
    fn resolve(&self, req: &Request<'_>) -> End {
        let mut asked = self.asked.lock().unwrap();
        let body = self.bodies[asked.len()];
        asked.push(req.context.clone());
        for f in &req.files {
            std::fs::write(req.wt.join(f), body).unwrap();
        }
        End::Done
    }
}

const BROKEN: &str = "landed on the base\nfrom the task\n";
const FIXED: &str = "landed on the base\nfrom the task\nfixed\n";
/// Builds only a `shared.rs` that says it is fixed.
const BUILD: &str = "grep -q fixed shared.rs || { echo 'error[E0061]: seven arguments'; \
                     echo ' --> shared.rs:2'; exit 101; }";

#[test]
fn a_resolution_that_does_not_build_is_not_kept() {
    let fx = Fx::new();
    let t1 = fx.rust_conflict();
    let agent = Script {
        bodies: vec![BROKEN, BROKEN],
        asked: Mutex::default(),
    };
    match fx.ahead_checked(&t1, &agent, BUILD) {
        Ahead::Broken { files, errors } => {
            assert_eq!(files, "shared.rs");
            assert!(errors.contains("seven arguments"), "{errors}");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(agent.asked.lock().unwrap().len(), 2);
    assert!(!ahead::exists(&fx.repo, 1, &t1.head));
    assert!(!fx.root.join("ahead-wt").exists());
}

#[test]
fn a_second_session_gets_the_build_errors_and_its_fix_is_kept() {
    let fx = Fx::new();
    let t1 = fx.rust_conflict();
    let agent = Script {
        bodies: vec![BROKEN, FIXED],
        asked: Mutex::default(),
    };
    let Ahead::Resolved(m) = fx.ahead_checked(&t1, &agent, BUILD) else {
        panic!("not resolved");
    };
    let asked = agent.asked.lock().unwrap();
    assert_eq!(asked.len(), 2);
    assert!(!asked[0].contains("seven arguments"));
    assert!(asked[1].contains("seven arguments"), "{}", asked[1]);
    assert_eq!(sh(&fx.repo, &["rev-parse", &ahead_ref(1, &t1.head)]), m);
    // Still one merge commit on the task's pinned head.
    assert_eq!(sh(&fx.repo, &["rev-parse", &format!("{m}^1")]), t1.head);
    assert_eq!(
        sh(&fx.repo, &["rev-parse", &format!("{m}^2")]),
        sh(&fx.repo, &["rev-parse", "origin/main"])
    );
    assert_eq!(
        sh(&fx.repo, &["show", &format!("{m}:shared.rs")]),
        FIXED.trim_end()
    );
}

#[test]
fn a_check_that_could_not_run_keeps_the_resolution_and_says_so() {
    let fx = Fx::new();
    let t1 = fx.rust_conflict();
    let agent = Script {
        bodies: vec![BROKEN],
        asked: Mutex::default(),
    };
    // Killed before any compiler error.
    let Ahead::Unchecked { commit, why } = fx.ahead_checked(&t1, &agent, "kill -KILL $$") else {
        panic!("not kept as unchecked");
    };
    assert!(why.contains("without a compiler error"), "{why}");
    assert_eq!(
        sh(&fx.repo, &["rev-parse", &ahead_ref(1, &t1.head)]),
        commit
    );
    assert_eq!(agent.asked.lock().unwrap().len(), 1);
}
