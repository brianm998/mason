// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]
// Unix-only: git on a bare remote and the daemon's step hosts.

//! A run bound for GitHub is never pushed holding no runner units (#3116). A caller with no
//! lease (a `github_only` check, a ledger re-run) takes one from the broker first; a push with
//! neither units nor a lease is refused, and the refusal names the caller. GitHub is a stub that
//! answers nothing, and nothing asserts a duration.

use crate::support::*;
use mason_adapter_api::http::{Http, Request, Response, Transport};
use mason_adapters::github::{GitHub, TokenRef};
use mason_daemon::nodes::Os;
use mason_daemon::remote::{execute, units_for, Clock, Fail, Grant, RunSpec, Site};
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

struct NoHttp;
impl Http for NoHttp {
    fn send(&self, _r: &Request) -> Result<Response, Transport> {
        Err(Transport("no network in this test".into()))
    }
}

struct Fake(AtomicU64);
impl Clock for Fake {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
    fn sleep(&self, ms: u64) {
        self.0.fetch_add(ms, Ordering::SeqCst);
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let o = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .output()
        .unwrap();
    assert!(o.status.success(), "git {args:?}: {o:?}");
    String::from_utf8_lossy(&o.stdout).to_string()
}

/// A worktree whose `origin` is a local bare repository that has the run workflow on `main`.
fn repo(root: &Path) -> (std::path::PathBuf, std::path::PathBuf) {
    let (wt, bare) = (root.join("wt"), root.join("origin.git"));
    std::fs::create_dir_all(&wt).unwrap();
    git(
        root,
        &["init", "-q", "--bare", "-b", "main", bare.to_str().unwrap()],
    );
    git(&wt, &["init", "-q", "-b", "main"]);
    std::fs::create_dir_all(wt.join(".github/workflows")).unwrap();
    std::fs::write(
        wt.join(".github/workflows/mason-run.yml"),
        "name: run\non:\n  workflow_dispatch:\njobs: {}\n",
    )
    .unwrap();
    std::fs::write(wt.join("a.txt"), "one\n").unwrap();
    git(&wt, &["add", "-A"]);
    git(&wt, &["commit", "-qm", "base"]);
    git(&wt, &["remote", "add", "origin", bare.to_str().unwrap()]);
    git(&wt, &["push", "-q", "origin", "main"]);
    git(&wt, &["fetch", "-q", "origin"]);
    (wt, bare)
}

fn site(wt: &Path) -> Site {
    Site {
        cwd: wt.to_path_buf(),
        remote: "origin".into(),
        base_ref: "origin/main".into(),
        workflow: "mason-run.yml".into(),
        branch_workflows: Default::default(),
        pickup_timeout: Duration::from_secs(1200),
        fallback_local: false,
        spill_after: None,
        local_room: None,
        node_move: None,
        local_barred: None,
        no_place_wait: None,
        resplit: None,
        test_env: vec![],
        host_os: Os::Linux,
        default_label_free: false,
        gh: GitHub::new(
            Arc::new(NoHttp),
            "https://api.github.com",
            "o/r",
            TokenRef::Env("MASON_NO_UNHELD_PUSH_TOKEN".into()),
        ),
        clock: Arc::new(Fake(AtomicU64::new(1_000))),
        poll_s: 10,
        env_retry: Duration::from_secs(30),
        on_phase: None,
        on_wait: None,
        grant_wait: Some(Duration::from_secs(60)),
        on_poll: None,
        owner_tag: String::new(),
    }
}

fn spec(id: &str) -> RunSpec {
    RunSpec {
        id: id.into(),
        project: "p".into(),
        suite: "cargo-workspace".into(),
        build: None,
        command: "true".into(),
        rerun: None,
        results_file: None,
        limit: Duration::from_secs(600),
        env: vec![],
        runs_on: "ubuntu-latest".into(),
        tree_key: "tree".into(),
        shards: 0,
        only: vec![],
        shard_lists: vec![],
        shard_command: None,
        partial_lists: false,
        keep_delivered: false,
        shards_wanted: 0,
        width: 0,
        first: vec![],
        skip: vec![],
        leave: vec![],
    }
}

fn run_refs(bare: &Path) -> String {
    git(bare, &["for-each-ref", "refs/heads/mason"])
}

/// What a caller with no lease does before it pushes `id`: ask the broker, then push under the
/// grant. Returns the units the grant held when the push was tried, and the push's answer.
fn lease_then_push(id: &str) -> (std::collections::BTreeMap<String, u32>, bool, String) {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    d.broker.declare("gha", 4);
    let root = tempfile::tempdir().unwrap();
    let (wt, bare) = repo(root.path());
    let units = units_for("ubuntu-latest", 1);
    let grant = mason_daemon::remote::grant_for_push(
        &d,
        "p",
        None,
        &units,
        "a run with no lease behind it",
        Grant::unplumbed("test-caller"),
        &|| false,
    )
    .unwrap();
    assert!(grant.holds_for(&units), "the grant holds its units");
    assert!(grant.giver().is_some(), "and a lease stands behind it");
    assert_eq!(d.broker.used("gha"), 1, "the broker counts them");
    let logs = root.path().join("logs");
    let r = execute(&site(&wt), &spec(id), &logs, &|| None, &grant);
    // GitHub answers nothing, so the dispatch fails, but only after the push: the units were held.
    assert!(
        !matches!(&r, Err(Fail::Error(m)) if m.contains("no lease")),
        "{r:?}"
    );
    // The failed dispatch takes the pushed ref down again, so the push shows in the answer.
    let _ = &bare;
    let pushed = matches!(&r, Err(Fail::Environmental(m)) if m.contains("could not start"));
    (grant.units(), pushed, format!("{r:?}"))
}

#[test]
fn a_github_only_check_takes_a_lease_before_it_is_pushed() {
    let (held, pushed, _) = lease_then_push("t7r1-check-ios-unit0");
    assert_eq!(held, units_for("ubuntu-latest", 1));
    assert!(pushed, "the run was pushed once its units were held");
}

#[test]
fn a_ledger_rerun_takes_a_lease_before_it_is_pushed() {
    let (held, pushed, _) = lease_then_push("ledger7-u1-cargo-workspace~ledger");
    assert_eq!(held, units_for("ubuntu-latest", 1));
    assert!(pushed, "the run was pushed once its units were held");
}

#[test]
fn a_push_without_units_is_refused_and_logged() {
    let root = tempfile::tempdir().unwrap();
    let (wt, bare) = repo(root.path());
    let logs = root.path().join("logs");
    let grant = Grant::unplumbed("the-test-caller");
    let r = execute(
        &site(&wt),
        &spec("t7r1-check-ios-unit0"),
        &logs,
        &|| None,
        &grant,
    );
    match r {
        // The refusal is a wait charged to no task (51c1264f42), not a hard error.
        Err(Fail::Environmental(m)) => {
            assert!(m.contains("no runner units are held"), "{m}");
            assert!(m.contains("the-test-caller"), "the caller is named: {m}");
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
    assert!(run_refs(&bare).trim().is_empty(), "nothing was pushed");
    let records = std::fs::read_dir(&logs).map_or(0, |d| {
        d.flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".remote"))
            .count()
    });
    assert_eq!(records, 0, "no record of a run that was never made");
}
