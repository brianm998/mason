// SPDX-License-Identifier: GPL-3.0-or-later

//! s3086: the reconcile cuts a leased split run to the jobs GitHub still runs, counts an own
//! run no record names, and cancels it once it has been unowned past the grace. The GitHub here
//! is a fake that answers from a table; nothing waits on a clock: the grace is passed as a
//! number.

use mason_adapter_api::http::{Http, Request, Response, Transport};
use mason_adapters::github::{GitHub, TokenRef};
use mason_daemon::cpu::FakeCpu;
use mason_daemon::remote::{
    cancel_unowned_run, AccountJobs, AccountRepo, Grant, HoldRef, HoldTarget, OwnJobs,
    ReconcileEnv, Reconciler,
};
use mason_daemon::sched::{Broker, OtherJobs};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

const REPO: &str = "o/mason";

/// Run id -> job statuses; the runs in `gone` were cancelled.
#[derive(Default)]
struct FakeGithub {
    runs: Mutex<BTreeMap<u64, Vec<&'static str>>>,
    cancelled: Mutex<Vec<u64>>,
}

impl Http for FakeGithub {
    fn send(&self, r: &Request) -> Result<Response, Transport> {
        let ok = |body: serde_json::Value| {
            Ok(Response {
                status: 200,
                headers: vec![],
                body: body.to_string(),
            })
        };
        let runs = self.runs.lock().unwrap();
        if let Some(q) = r.url.split("/actions/runs?status=").nth(1) {
            let want = q.split('&').next().unwrap();
            let list: Vec<_> = runs
                .iter()
                .filter(|(_, jobs)| jobs.contains(&want))
                .map(|(id, _)| {
                    serde_json::json!({
                        "id": id, "name": "mason-run",
                        "path": ".github/workflows/mason-run.yml",
                    })
                })
                .collect();
            return ok(serde_json::json!({ "workflow_runs": list }));
        }
        if let Some(rest) = r.url.split("/actions/runs/").nth(1) {
            let mut parts = rest.split('/');
            let id: u64 = parts.next().unwrap().parse().unwrap();
            match parts.next() {
                Some(s) if s.starts_with("jobs") => {
                    let jobs: Vec<_> = runs[&id]
                        .iter()
                        .map(|st| serde_json::json!({"name": "j", "status": st, "labels": ["mason-run"]}))
                        .collect();
                    return ok(serde_json::json!({ "jobs": jobs }));
                }
                Some("cancel") => {
                    self.cancelled.lock().unwrap().push(id);
                    return ok(serde_json::json!({}));
                }
                None => {
                    return ok(serde_json::json!({
                        "id": id, "status": "in_progress",
                        "head_branch": format!("mason/run/{id}"),
                    }));
                }
                _ => {}
            }
        }
        Err(Transport(format!("unexpected {}", r.url)))
    }
}

struct Env {
    holds: Vec<HoldRef>,
    gh: GitHub,
}

impl ReconcileEnv for Env {
    fn holds(&self) -> Vec<HoldRef> {
        self.holds.clone()
    }
    fn records(&self, _full: bool) -> BTreeSet<u64> {
        BTreeSet::new()
    }
    fn cancel(&self, _repo: &str, run: u64) -> Option<String> {
        cancel_unowned_run(&self.gh, run).map(|r| r.branch)
    }
}

fn broker() -> Arc<Broker> {
    let dir = std::env::temp_dir().join(format!("mason-gha-reconcile-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = mason_daemon::sched::parse_resource_cfg("[pools]\ngha = 20\n").unwrap();
    Broker::new(
        dir.join("locks"),
        dir.join("limits.kv"),
        &cfg,
        10,
        FakeCpu::new(0),
        &mason_daemon::providers::default_accounts(),
    )
    .unwrap()
}

#[test]
fn a_lease_run_and_an_unowned_run_reconcile_to_githubs_jobs() {
    std::env::set_var("MASON_TEST_GHA_RECONCILE_TOKEN", "t");
    let api = Arc::new(FakeGithub::default());
    // Run 100: an 8-shard leased run with 5 jobs finished. Run 200: two jobs nobody holds.
    let mut shards = vec!["completed"; 5];
    shards.extend(["in_progress"; 3]);
    api.runs.lock().unwrap().insert(100, shards);
    api.runs
        .lock()
        .unwrap()
        .insert(200, vec!["in_progress", "in_progress"]);
    let token = || TokenRef::Env("MASON_TEST_GHA_RECONCILE_TOKEN".into());
    let source = (
        AccountRepo {
            api: "https://api.github.com".into(),
            repo: REPO.into(),
            token: "env:MASON_TEST_GHA_RECONCILE_TOKEN".into(),
            own: vec!["mason-run.yml".into()],
        },
        GitHub::new(api.clone(), "https://api.github.com", REPO, token()),
    );
    let b = broker();
    let lease = b
        .acquire(
            mason_core::TaskId(1),
            "#1 test step",
            mason_scheduler::Rank::new(false, 3, 0, 1, 1, false),
            mason_scheduler::Needs::of(&[("gha", 8)]),
            &|| true,
            &mut |_| {},
        )
        .unwrap();
    let grant = Grant::of(lease);
    let env = Env {
        holds: vec![HoldRef {
            run_id: Some(100),
            label: "#1 test step".into(),
            units: grant.units(),
            target: HoldTarget::Lease(grant.clone()),
        }],
        gh: GitHub::new(api.clone(), "https://api.github.com", REPO, token()),
    };
    let mut seen = AccountJobs::default();
    let mut r = Reconciler::with_grace(1000);
    let mut pass = |now: u64| -> (OtherJobs, BTreeMap<u64, OwnJobs>) {
        let mut other = seen.poll(std::slice::from_ref(&source), now);
        let own = seen.own_jobs();
        r.pass(&b, &own, &mut other, true, &env, now);
        b.set_other_jobs(other.clone());
        (other, own)
    };
    let (other, own) = pass(10);
    assert_eq!((own[&100].running, own[&100].done), (3, 5));
    // The lease holds 3 of its 8 units and the unowned run's 2 jobs are counted beside them.
    assert_eq!(grant.units()["gha"], 3);
    assert_eq!(other.gha_running, 2);
    assert!(other.label.contains("unowned run 200"), "{}", other.label);
    assert_eq!(b.used("gha"), 3 + 2);
    assert!(api.cancelled.lock().unwrap().is_empty());
    // After the grace the run is cancelled and its count is dropped. (The fake still lists it:
    // the count is the reconcile's, not the next poll's.)
    let (other, _) = pass(10 + 1001);
    assert_eq!(*api.cancelled.lock().unwrap(), vec![200]);
    assert_eq!(other.gha_running, 0);
    assert_eq!(b.used("gha"), 3);
}
