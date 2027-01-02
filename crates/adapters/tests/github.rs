// SPDX-License-Identifier: GPL-3.0-or-later

//! The GitHub adapters against recorded responses (shaped as GitHub's REST API
//! documents them; no network, no real token), and the fake host and command CI
//! against the same conformance kits.

use mason_adapter_api::http::Recorded;
use mason_adapter_api::kit::*;
use mason_adapter_api::service::*;
use mason_adapters::fakehost::{CommandCi, FakeHost};
use mason_adapters::github::{workflow_problems, GitHub, Kept, TokenRef};
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn fixture(name: &str) -> String {
    std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/github")
            .join(name),
    )
    .unwrap()
}

struct Gh {
    gh: GitHub,
    http: Arc<Recorded>,
    _d: tempfile::TempDir,
}

fn gh(script: &str) -> Gh {
    let d = tempfile::tempdir().unwrap();
    let tok = d.path().join("token");
    std::fs::write(&tok, "ghp_recorded_test_token\n").unwrap();
    let http = Arc::new(Recorded::from_json(&fixture(script)).unwrap());
    let gh = GitHub::new(
        http.clone(),
        "https://api.github.com",
        "o/r",
        TokenRef::File(tok),
    );
    Gh { gh, http, _d: d }
}

#[test]
fn the_host_passes_its_conformance_kit_on_recorded_responses() {
    let g = gh("host_kit.json");
    let problems = host_kit(
        &g.gh,
        &HostScenario {
            base: "develop".into(),
            good_head: "mason/pr/x-b1".into(),
            missing_head: "nope".into(),
            reviewer: None,
        },
    );
    assert!(problems.is_empty(), "{problems:?}");
    assert!(
        g.http.unused().is_empty(),
        "the script expected more: {:?}",
        g.http.unused()
    );
}

#[test]
fn the_tracker_passes_its_conformance_kit_and_sees_prs_as_prs() {
    let g = gh("tracker_kit.json");
    let problems = tracker_kit(&g.gh);
    assert!(problems.is_empty(), "{problems:?}");
    let g = gh("tracker_kit.json");
    let Listing::Items { items, etag } = g.gh.list(None).unwrap() else {
        panic!()
    };
    assert!(etag.as_deref().unwrap().contains("v1"));
    assert_eq!(items.len(), 4);
    assert_eq!(items[0].priority, "high");
    assert_eq!(items[3].priority, "urgent");
    assert!(items[2].is_pr && !items[1].is_pr);
    assert!(!items[3].open);
    // The conditional request carried the ETag.
    g.gh.list(Some("\"v1\"")).unwrap();
    let reqs = g.http.requests();
    assert!(reqs[2]
        .headers
        .iter()
        .any(|(k, v)| k == "If-None-Match" && v == "\"v1\""));
    // Native "blocked by": the other repository's issue is outside this tracker.
    let blockers = g.gh.blocked_by(3).unwrap();
    assert_eq!(
        blockers,
        vec![
            Blocker {
                number: 2,
                open: false
            },
            Blocker {
                number: 9,
                open: true
            }
        ]
    );
}

#[test]
fn the_build_system_passes_its_conformance_kit() {
    let mut g = gh("build_kit.json");
    g.gh.workflow = Some("ci.yml".into());
    assert!(build_kit(&g.gh, "mason/ci/x-b1", "ccc333").is_empty());
    assert!(g.http.unused().is_empty());
    // The token went in a header, never in a URL.
    for r in g.http.requests() {
        assert!(!r.url.contains("ghp_"), "{}", r.url);
        assert!(r
            .headers
            .iter()
            .any(|(k, v)| k == "Authorization" && v == "Bearer ghp_recorded_test_token"));
    }
}

#[test]
fn ci_red_names_the_failed_jobs_and_pending_is_pending() {
    let g = gh("ci_red.json");
    let CiState::Red {
        failed, summary, ..
    } = g.gh.status("ddd444").unwrap()
    else {
        panic!()
    };
    assert_eq!(failed, ["integration"]);
    assert!(summary.contains("ci"));
    let g = gh("ci_pending.json");
    assert_eq!(
        g.gh.status("eee555").unwrap(),
        CiState::Pending,
        "no run yet is pending, not green"
    );
    assert_eq!(
        g.gh.status("eee555").unwrap(),
        CiState::Pending,
        "a run in progress is pending"
    );
}

#[test]
fn a_failed_checks_details_url_is_carried_into_its_job_failure() {
    let g = gh("pr_red_urls.json");
    let st = g.gh.pr_status(9).unwrap();
    assert_eq!(
        st.jobs.len(),
        1,
        "only the completed failure is a job: {:?}",
        st.jobs
    );
    assert_eq!(st.jobs[0].job, "build");
    assert_eq!(
        st.jobs[0].url.as_deref(),
        Some("https://github.com/o/r/actions/runs/9/job/not-a-number")
    );
    // A check run with no `details_url` has no URL.
    let g = gh("pr_red.json");
    assert_eq!(g.gh.pr_status(9).unwrap().jobs[0].url, None);
}

#[test]
fn a_pr_waits_for_a_required_review_and_a_requested_change_is_not_a_review() {
    let g = gh("pr_review_required.json");
    let st = g.gh.pr_status(9).unwrap();
    assert_eq!(
        (st.checks, st.review, st.state),
        (Checks::Green, Review::Required, PrState::Open)
    );
    let g = gh("pr_changes_requested.json");
    assert_eq!(g.gh.pr_status(9).unwrap().review, Review::ChangesRequested);
    let g = gh("pr_red.json");
    let st = g.gh.pr_status(9).unwrap();
    assert_eq!(
        (st.checks, st.failed),
        (Checks::Red, vec!["build".to_string()])
    );
}

#[test]
fn the_merge_queue_is_a_graphql_mutation_and_its_refusal_is_read_from_the_body() {
    let g = gh("enqueue.json");
    g.gh.enqueue(7).unwrap();
    let e = g.gh.enqueue(8).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Invalid);
    assert!(e.detail.contains("merge queue"));
}

fn poll_once(script: &str, p: &mut Poller, now: u64) -> (PollEvent, usize) {
    let g = gh(script);
    let o = match g.gh.list(p.etag.as_deref()) {
        Ok(Listing::NotModified) => Observed::Unchanged,
        Ok(Listing::Items { etag, .. }) => Observed::Changed { etag },
        Err(e) => Observed::Failed(e),
    };
    (p.observe(now, o), g.http.requests().len())
}

#[test]
fn a_404_stops_polling_at_once_and_asks_again_after_max_backoff() {
    let mut p = Poller::new(30);
    let (e, n) = poll_once("err_404.json", &mut p, 0);
    assert!(
        matches!(e, PollEvent::Stopped { ref why } if why.contains("404")),
        "{e:?}"
    );
    assert_eq!(n, 1);
    for t in [1, 60, 3599] {
        assert!(!p.due(t), "a stopped poll waits max_backoff (t={t})");
    }
    assert!(p.due(3600), "then asks again");
}

#[test]
fn a_bad_credential_is_permanent_too() {
    let mut p = Poller::new(30);
    let (e, _) = poll_once("err_401.json", &mut p, 0);
    assert!(matches!(e, PollEvent::Stopped { .. }));
}

#[test]
fn a_rate_limit_waits_as_told_and_an_outage_backs_off() {
    let mut p = Poller::new(30);
    let (e, _) = poll_once("err_ratelimit.json", &mut p, 1000);
    assert_eq!(
        e,
        PollEvent::Backoff {
            until: 1120,
            why: "RateLimited { retry_after_s: Some(120) }: HTTP 403: API rate limit exceeded"
                .into()
        }
    );
    let mut p = Poller::new(30);
    let (e, _) = poll_once("err_503.json", &mut p, 0);
    assert!(matches!(e, PollEvent::Backoff { until: 60, .. }), "{e:?}");
    let mut p = Poller::new(30);
    let (e, _) = poll_once("err_outage.json", &mut p, 0);
    assert!(matches!(e, PollEvent::Backoff { .. }), "{e:?}");
    assert!(p.due(10_000), "an outage is retried");
}

#[test]
fn a_token_is_a_reference_never_a_value() {
    assert!(TokenRef::parse("ghp_abcdef").is_err());
    assert!(TokenRef::parse("env:").is_err());
    assert_eq!(
        TokenRef::parse("env:GH_TOKEN").unwrap(),
        TokenRef::Env("GH_TOKEN".into())
    );
    assert_eq!(
        TokenRef::parse("file:/p/t").unwrap(),
        TokenRef::File("/p/t".into())
    );
    // A missing token is a permanent (Auth) error, found before any request.
    let http = Arc::new(Recorded::from_json("[]").unwrap());
    let g = GitHub::new(
        http.clone(),
        "https://api.github.com",
        "o/r",
        TokenRef::File("/nonexistent/token".into()),
    );
    let e = g.list(None).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Auth);
    assert!(http.requests().is_empty());
}

#[test]
fn doctor_finds_a_workflow_that_can_run_on_a_candidate_ref() {
    let d = tempfile::tempdir().unwrap();
    assert!(workflow_problems(d.path())[0].0.contains("no workflow"));
    let wf = d.path().join(".github/workflows");
    std::fs::create_dir_all(&wf).unwrap();
    std::fs::write(
        wf.join("ci.yml"),
        "on:\n  push:\n    branches: [main]\njobs: {}\n",
    )
    .unwrap();
    assert!(workflow_problems(d.path())[0].0.contains("mason/ci/**"));
    std::fs::write(
        wf.join("ci.yml"),
        "on:\n  # push: mason/ci/**\n  push:\n    branches: [main]\n",
    )
    .unwrap();
    assert!(
        !workflow_problems(d.path()).is_empty(),
        "a comment does not count"
    );
    std::fs::write(
        wf.join("ci.yml"),
        "on:\n  push:\n    branches: [\"mason/ci/**\"]\n",
    )
    .unwrap();
    assert!(workflow_problems(d.path()).is_empty());
    std::fs::write(wf.join("ci.yml"), "on:\n  workflow_dispatch:\n").unwrap();
    assert!(workflow_problems(d.path()).is_empty());
}

// ---- the fake host and the command CI satisfy the same kits ----------------------------------

fn sh(cwd: &Path, args: &[&str]) -> String {
    mason_landing_git(cwd, args)
}

fn mason_landing_git(cwd: &Path, args: &[&str]) -> String {
    let o = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(cwd)
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

/// `canonicalize` returns a verbatim `\\?\C:\...` path on Windows. Git reads that as scp-style
/// `host:path` and fails with "hostname contains invalid characters"; plain `C:\...` is local.
/// Strip the prefix when a drive letter follows it. Unchanged elsewhere.
fn plain_canonical(p: &Path) -> PathBuf {
    let c = std::fs::canonicalize(p).unwrap();
    let s = c.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        let b = rest.as_bytes();
        if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
            return PathBuf::from(rest);
        }
    }
    c
}

fn fake_world() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let d = tempfile::tempdir().unwrap();
    let root = plain_canonical(d.path());
    let bare = root.join("host.git");
    std::fs::create_dir_all(&bare).unwrap();
    sh(&bare, &["init", "-q", "--bare", "-b", "develop"]);
    let w = root.join("w");
    sh(&root, &["clone", "-q", bare.to_str().unwrap(), "w"]);
    sh(&w, &["checkout", "-q", "-b", "develop"]);
    std::fs::write(w.join("a"), "1").unwrap();
    sh(&w, &["add", "-A"]);
    sh(&w, &["commit", "-q", "-m", "init"]);
    sh(&w, &["push", "-q", "origin", "develop"]);
    sh(&w, &["checkout", "-q", "-b", "feature"]);
    std::fs::write(w.join("b"), "2").unwrap();
    sh(&w, &["add", "-A"]);
    sh(&w, &["commit", "-q", "-m", "feature"]);
    sh(&w, &["push", "-q", "origin", "feature"]);
    (d, bare, root)
}

#[test]
fn the_fake_host_passes_the_host_kit() {
    for require_approval in [false, true] {
        let (_d, bare, root) = fake_world();
        let host = FakeHost {
            dir: root.join("state"),
            remote: bare,
            checks_cmd: Some("test -f b".into()),
            require_approval,
            merge_queue: false,
        };
        let dir = root.join("state");
        let problems = host_kit(
            &host,
            &HostScenario {
                base: "develop".into(),
                good_head: "feature".into(),
                missing_head: "nope".into(),
                // The kit expects a reviewed PR: the reviewer approves it once it exists.
                reviewer: require_approval.then(|| {
                    Box::new(move |n| FakeHost::approve(&dir, n)) as Box<dyn Fn(u64) + Send + Sync>
                }),
            },
        );
        assert!(
            problems.is_empty(),
            "approval={require_approval}: {problems:?}"
        );
    }
}

#[test]
fn the_command_ci_passes_the_build_kit() {
    let d = tempfile::tempdir().unwrap();
    let ci = CommandCi {
        cancel: None,
        rerun: None,
        trigger: "echo run-$MASON_SHA".into(),
        status: "echo green".into(),
        cwd: d.path().into(),
    };
    assert!(build_kit(&ci, "mason/ci/x", "abc").is_empty());
    assert_eq!(ci.trigger("r", "abc").unwrap(), "run-abc");
    let red = CommandCi {
        cancel: None,
        rerun: None,
        trigger: "true".into(),
        status: "printf 'red\\nunit, e2e\\n'".into(),
        cwd: d.path().into(),
    };
    assert_eq!(red.trigger("r", "abc").unwrap(), "abc");
    assert_eq!(
        red.status("abc").unwrap(),
        CiState::Red {
            failed: vec!["unit".into(), "e2e".into()],
            summary: "unit, e2e failed".into(),
            jobs: vec![],
        }
    );
    let pend = CommandCi {
        cancel: None,
        rerun: None,
        trigger: "true".into(),
        status: "echo".into(),
        cwd: d.path().into(),
    };
    assert_eq!(pend.status("x").unwrap(), CiState::Pending);
}

#[test]
fn the_fake_host_merges_what_is_queued_when_it_is_green_and_drops_what_is_red() {
    let (_d, bare, root) = fake_world();
    let host = FakeHost {
        dir: root.join("state"),
        remote: bare.clone(),
        checks_cmd: Some("test -f b".into()),
        require_approval: false,
        merge_queue: true,
    };
    let pr = host.open_pr("develop", "feature", "t", "b").unwrap();
    host.enqueue(pr.number).unwrap();
    assert_eq!(host.pr_status(pr.number).unwrap().state, PrState::Merged);
    assert_eq!(sh(&bare, &["show", "develop:b"]), "2");
    // A red PR is dropped from the queue rather than merged.
    let w = root.join("w");
    sh(&w, &["checkout", "-q", "-b", "broken", "develop"]);
    sh(&w, &["fetch", "-q", "origin"]);
    sh(&w, &["reset", "-q", "--hard", "origin/develop"]);
    std::fs::remove_file(w.join("b")).unwrap();
    std::fs::write(w.join("c"), "3").unwrap();
    sh(&w, &["add", "-A"]);
    sh(&w, &["commit", "-q", "-m", "broken"]);
    sh(&w, &["push", "-q", "origin", "broken"]);
    let pr2 = host.open_pr("develop", "broken", "t", "b").unwrap();
    host.enqueue(pr2.number).unwrap();
    let st = host.pr_status(pr2.number).unwrap();
    assert_eq!((st.state, st.checks), (PrState::Closed, Checks::Red));
}

#[test]
fn base_branch_runs_jobs_and_the_log_tail_come_from_recorded_responses() {
    let g = gh("base_runs_green.json");
    let runs = g.gh.base_runs("develop").unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(
        (runs[0].workflow.as_str(), runs[0].conclusion.as_deref()),
        ("CI", Some("success"))
    );
    // 2026-11-11T10:00:00Z
    assert_eq!(runs[0].created_ms, 1_794_391_200_000);
    let jobs = g.gh.run_jobs(11).unwrap();
    assert_eq!(jobs[1].conclusion.as_deref(), Some("skipped"));
    assert!(g.http.unused().is_empty());

    let g = gh("base_runs_red.json");
    let runs = g.gh.base_runs("develop").unwrap();
    assert_eq!(runs[0].conclusion.as_deref(), Some("cancelled"));
    assert_eq!(runs[1].id, 13);
    assert_eq!(g.gh.run_jobs(13).unwrap()[0].name, "pr-gate");
    // The redirect is followed, and the signed address gets no token.
    assert_eq!(
        g.gh.job_log_tail(131, 2).as_deref(),
        Some("three\nFAILED test_x")
    );
    let reqs = g.http.requests();
    assert!(!reqs[3].headers.iter().any(|(k, _)| k == "Authorization"));
    assert!(g.http.unused().is_empty());
}

#[test]
fn iso_times_read_as_milliseconds() {
    use mason_adapters::github::iso_ms;
    assert_eq!(iso_ms("1970-01-01T00:00:01Z"), 1000);
    assert_eq!(iso_ms("2000-03-01T00:00:00Z"), 951_868_800_000);
    assert_eq!(iso_ms("garbage"), 0);
}

// ---- the infrastructure judge (stage 153) ------------------------------------------------------

fn judged_gh(entries: serde_json::Value, judge: bool) -> Gh {
    let d = tempfile::tempdir().unwrap();
    let tok = d.path().join("token");
    std::fs::write(&tok, "ghp_recorded_test_token\n").unwrap();
    let http = Arc::new(Recorded::from_json(&entries.to_string()).unwrap());
    let mut gh = GitHub::new(
        http.clone(),
        "https://api.github.com",
        "o/r",
        TokenRef::File(tok),
    );
    if judge {
        gh.infra = Some(vec![]);
    }
    Gh { gh, http, _d: d }
}

fn ok(body: serde_json::Value) -> serde_json::Value {
    serde_json::json!({"status": 200, "headers": {}, "body": body})
}

/// A completed failed run `pr-gate` with the given jobs `(id, name, conclusion)`, and logs
/// `(job id, answer)`.
fn red_script(
    jobs: &[(u64, &str, &str)],
    logs: Vec<(u64, serde_json::Value)>,
) -> serde_json::Value {
    use serde_json::json;
    let mut v = vec![
        json!({"method": "GET", "url": "/actions/runs?head_sha=sha1", "response": ok(json!({
            "workflow_runs": [{"id": 5, "name": "pr-gate", "status": "completed", "conclusion": "failure"}]}))}),
        json!({"method": "GET", "url": "/actions/runs/5/jobs", "response": ok(json!({
            "jobs": jobs.iter().map(|(id, n, c)| json!({
                "id": id, "name": n, "conclusion": c,
                "steps": [{"name": "build", "conclusion": if *c == "cancelled" { json!(null) } else { json!("failure") }}]
            })).collect::<Vec<_>>()}))}),
    ];
    for (id, resp) in logs {
        v.push(
            json!({"method": "GET", "url": format!("/actions/jobs/{id}/logs"), "response": resp}),
        );
    }
    serde_json::Value::Array(v)
}

fn redirect(to: &str) -> serde_json::Value {
    serde_json::json!({"status": 302, "headers": {"Location": to}, "body": ""})
}

fn jobs_of(s: CiState) -> Vec<JobFailure> {
    let CiState::Red { jobs, .. } = s else {
        panic!("{s:?}")
    };
    jobs
}

const LOG_URL: &str = "https://blob.example/logs/1";

fn log_entry(text: &str) -> serde_json::Value {
    serde_json::json!({"method": "GET", "url": LOG_URL,
        "response": {"status": 200, "headers": {}, "body": text}})
}

#[test]
fn a_timed_out_job_is_infrastructure_without_fetching_its_log() {
    let g = judged_gh(red_script(&[(11, "macOS", "timed_out")], vec![]), true);
    let jobs = jobs_of(g.gh.status("sha1").unwrap());
    assert_eq!(jobs.len(), 1);
    assert_eq!(
        (jobs[0].workflow.as_str(), jobs[0].job.as_str()),
        ("pr-gate", "macOS")
    );
    assert!(jobs[0].infra.is_some());
    assert!(g.http.requests().iter().all(|r| !r.url.contains("/logs")));
}

#[test]
fn a_failure_whose_log_says_the_runner_was_shut_down_is_infrastructure() {
    for text in [
        "##[error]The runner has received a shutdown signal.",
        "ping: Temporary failure resolving 'github.com'",
    ] {
        let mut script = red_script(&[(11, "macOS", "failure")], vec![(11, redirect(LOG_URL))]);
        script.as_array_mut().unwrap().push(log_entry(text));
        let g = judged_gh(script, true);
        let jobs = jobs_of(g.gh.status("sha1").unwrap());
        assert!(jobs[0].infra.is_some(), "{text}");
        assert!(g.http.unused().is_empty(), "{:?}", g.http.unused());
        // The redirect target is not GitHub's: it never sees the token.
        let last = g.http.requests().pop().unwrap();
        assert_eq!(last.url, LOG_URL);
        assert!(last
            .headers
            .iter()
            .all(|(k, _)| !k.eq_ignore_ascii_case("authorization")));
    }
}

#[test]
fn a_compile_error_and_a_failed_xctest_assertion_are_real() {
    for text in [
        "error[E0308]: mismatched types",
        "XCTAssertEqual failed: (\"1\") is not equal to (\"2\")\nTest Case '-[T testX]' failed",
    ] {
        let mut script = red_script(&[(11, "Linux", "failure")], vec![(11, redirect(LOG_URL))]);
        script.as_array_mut().unwrap().push(log_entry(text));
        let g = judged_gh(script, true);
        let jobs = jobs_of(g.gh.status("sha1").unwrap());
        assert_eq!(jobs[0].infra, None, "{text}");
    }
}

#[test]
fn a_mix_names_each_job_and_only_the_failure_job_has_its_log_fetched() {
    // A direct 200 answer is a log too.
    let script = red_script(
        &[(11, "macOS", "timed_out"), (12, "Linux", "failure")],
        vec![(12, ok(serde_json::json!("error: cannot find 'x' in scope")))],
    );
    let g = judged_gh(script, true);
    let jobs = jobs_of(g.gh.status("sha1").unwrap());
    assert!(jobs[0].infra.is_some());
    assert_eq!(jobs[1].infra, None);
    let logs: Vec<_> = g
        .http
        .requests()
        .into_iter()
        .filter(|r| r.url.contains("/logs"))
        .collect();
    assert_eq!(logs.len(), 1);
    assert!(logs[0].url.ends_with("/actions/jobs/12/logs"));
}

fn failed_lines(log: &str) -> Vec<String> {
    log.lines()
        .filter_map(|l| l.strip_suffix(" FAILED"))
        .map(String::from)
        .collect()
}

#[test]
fn a_failed_jobs_names_are_read_from_its_whole_log_not_the_kept_end() {
    // Line 373 of 500 is in the 400 lines kept; line 50 is not.
    let text: String = (1..=500)
        .map(|n| match n {
            50 => "ExportTest > first() FAILED\n".to_string(),
            373 => "ExportTest > defaultNames() FAILED\n".to_string(),
            _ => format!("line {n}\n"),
        })
        .collect();
    let mut script = red_script(&[(11, "Linux", "failure")], vec![(11, redirect(LOG_URL))]);
    script.as_array_mut().unwrap().push(log_entry(&text));
    let mut g = judged_gh(script, true);
    g.gh.names_of = Some(failed_lines);
    let jobs = jobs_of(g.gh.status("sha1").unwrap());
    assert_eq!(
        jobs[0].names,
        ["ExportTest > first()", "ExportTest > defaultNames()"]
    );
    assert_eq!(jobs[0].log.as_deref().unwrap().lines().count(), 400);
}

#[test]
fn a_run_mason_cancelled_is_not_judged_as_infrastructure() {
    use serde_json::json;
    let url = "https://github.com/o/r/actions/runs/5/job/11";
    let jobs = json!({"method": "GET", "url": "/actions/runs/5/jobs", "response": ok(json!({
        "jobs": [{"id": 11, "name": "Linux", "conclusion": "cancelled", "html_url": url,
                  "steps": [{"name": "build", "conclusion": "success"}]}]}))});
    let listed = json!({"method": "GET", "url": "/actions/runs?head_sha=sha1", "response": ok(json!({
        "workflow_runs": [{"id": 5, "name": "pr-gate", "status": "completed", "conclusion": "cancelled"}]}))});
    let cancel = json!({"method": "POST", "url": "/actions/runs/5/cancel",
        "response": {"status": 202, "headers": {}, "body": ""}});
    for by_mason in [false, true] {
        let mut script = vec![listed.clone(), jobs.clone()];
        if by_mason {
            script.insert(0, cancel.clone());
        }
        let g = judged_gh(serde_json::Value::Array(script), true);
        if by_mason {
            g.gh.cancel_run(5).unwrap();
        }
        let job = jobs_of(g.gh.status("sha1").unwrap()).remove(0);
        assert_eq!(job.by_mason, by_mason);
        assert_eq!(job.infra.as_deref(), (!by_mason).then_some("cancelled"));
    }
}

#[test]
fn a_job_cancelled_with_no_step_run_never_got_a_runner() {
    let g = judged_gh(red_script(&[(11, "macOS", "cancelled")], vec![]), true);
    let jobs = jobs_of(g.gh.status("sha1").unwrap());
    assert_eq!(jobs[0].infra.as_deref(), Some("never got a runner"));
}

#[test]
fn a_log_that_cannot_be_fetched_counts_as_a_real_failure() {
    let g = judged_gh(
        red_script(
            &[(11, "macOS", "failure")],
            vec![(
                11,
                serde_json::json!({"status": 404, "headers": {}, "body": {"message": "gone"}}),
            )],
        ),
        true,
    );
    assert_eq!(jobs_of(g.gh.status("sha1").unwrap())[0].infra, None);
}

#[test]
fn with_the_judge_off_nothing_is_judged_but_the_log_is_kept_for_the_task() {
    let g = judged_gh(
        red_script(
            &[(11, "macOS", "failure")],
            vec![(
                11,
                serde_json::json!({"status": 200, "headers": {}, "body": "step\nFAILED t.py::test_x - assert 0"}),
            )],
        ),
        false,
    );
    let jobs = jobs_of(g.gh.status("sha1").unwrap());
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].infra, None, "nothing is judged with the judge off");
    assert!(jobs[0]
        .log
        .as_deref()
        .unwrap()
        .contains("FAILED t.py::test_x"));
}

// ---- scheduled CI runs (stage 175) -------------------------------------------------------------

#[test]
fn a_workflow_is_dispatched_with_inputs_and_its_runs_and_rerun_come_from_recorded_responses() {
    use serde_json::json;
    let entries = json!([
        {"method": "POST", "url": "/actions/workflows/gherkin.yml/dispatches",
         "response": {"status": 204, "headers": {}, "body": ""}},
        {"method": "POST", "url": "/actions/workflows/gherkin.yml/dispatches",
         "response": {"status": 204, "headers": {}, "body": ""}},
        {"method": "GET", "url": "/actions/workflows/gherkin.yml/runs?branch=develop&exclude_pull_requests=true&per_page=100",
         "response": ok(json!({"workflow_runs": [
            {"id": 8, "name": "Gherkin", "head_sha": "aaa", "html_url": "https://github.com/o/r/actions/runs/8",
             "created_at": "2026-11-11T10:00:00Z", "status": "completed", "conclusion": "failure",
             "event": "workflow_dispatch", "display_title": "Gherkin: full", "run_attempt": 2},
            {"id": 9, "name": "Gherkin", "head_sha": "bbb", "created_at": "2026-11-11T11:00:00Z",
             "status": "in_progress", "conclusion": null, "event": "push", "display_title": "x"}
         ]}))},
        {"method": "POST", "url": "/actions/runs/8/rerun-failed-jobs",
         "response": {"status": 201, "headers": {}, "body": "{}"}},
        {"method": "POST", "url": "/actions/runs/9/rerun-failed-jobs",
         "response": {"status": 403, "headers": {}, "body": "{\"message\": \"Resource not accessible\"}"}},
    ]);
    let g = judged_gh(entries, false);
    g.gh.dispatch_workflow(
        "gherkin.yml",
        "develop",
        &[("features".to_string(), String::new())],
    )
    .unwrap();
    g.gh.dispatch_workflow("gherkin.yml", "develop", &[])
        .unwrap();
    let runs = g.gh.workflow_file_runs("gherkin.yml", "develop").unwrap();
    // Newest first, finished or not, with the event, run-name and attempt.
    assert_eq!(runs.iter().map(|r| r.id).collect::<Vec<_>>(), [9, 8]);
    assert_eq!(
        (
            runs[0].status.as_str(),
            runs[0].conclusion.as_deref(),
            runs[0].attempt
        ),
        ("in_progress", None, 1)
    );
    assert_eq!(
        (
            runs[1].event.as_str(),
            runs[1].title.as_str(),
            runs[1].attempt
        ),
        ("workflow_dispatch", "Gherkin: full", 2)
    );
    assert_eq!(runs[1].created_ms, 1_794_391_200_000);
    g.gh.rerun_failed(8).unwrap();
    assert!(g.gh.rerun_failed(9).is_err());
    let reqs = g.http.requests();
    let body = |i: usize| -> serde_json::Value {
        serde_json::from_str(reqs[i].body.as_deref().unwrap()).unwrap()
    };
    assert_eq!(
        body(0),
        json!({"ref": "develop", "inputs": {"features": ""}})
    );
    assert_eq!(
        body(1),
        json!({"ref": "develop"}),
        "no inputs, no inputs key"
    );
    assert!(g.http.unused().is_empty());
}

// ---- CI progress: jobs told apart by state (stage 205) ------------------------------------------

#[test]
fn a_pending_ci_counts_its_jobs_by_state_one_entry_per_workflow() {
    use serde_json::json;
    let g = judged_gh(
        json!([
            {"method": "GET", "url": "/actions/runs?head_sha=sha1", "response": ok(json!({"workflow_runs": [
                {"id": 5, "name": "pr-gate", "status": "in_progress", "conclusion": null},
                {"id": 6, "name": "macOS", "status": "queued", "conclusion": null}]}))},
            {"method": "GET", "url": "/actions/runs/5/jobs?filter=latest&per_page=100", "response": ok(json!({"jobs": [
                {"id": 51, "name": "lint", "status": "completed", "conclusion": "success"},
                {"id": 52, "name": "docs", "status": "completed", "conclusion": "skipped"},
                {"id": 53, "name": "unit", "status": "completed", "conclusion": "cancelled"},
                {"id": 54, "name": "build", "status": "in_progress", "conclusion": null},
                {"id": 55, "name": "e2e", "status": "queued", "conclusion": null}]}))},
            {"method": "GET", "url": "/actions/runs/6/jobs?filter=latest&per_page=100", "response": ok(json!({"jobs": []}))},
        ]),
        true, // judged: a cancelled job with no step run is infrastructure, so the run stays pending
    );
    let (state, detail) = g.gh.status_detail("sha1").unwrap();
    assert_eq!(state, CiState::Pending);
    assert_eq!(detail.len(), 2);
    assert_eq!(detail[0].workflow, "pr-gate");
    assert_eq!(
        detail[0].jobs,
        CiJobCounts {
            total: 5,
            queued: 1,
            running: 1,
            succeeded: 2,
            failed: 1,
            running_names: vec!["build".into()],
        }
    );
    assert_eq!(detail[1].workflow, "macOS");
    assert_eq!(
        detail[1].jobs,
        CiJobCounts::default(),
        "no jobs yet is zeros"
    );
    assert!(g.http.unused().is_empty());
}

#[test]
fn progress_right_after_a_pending_status_reads_nothing_again() {
    use serde_json::json;
    // One list of runs and one read of each unfinished run's jobs; the finished run's jobs are
    // read once, by `progress`. A second `progress` has nothing to reuse and reads all again.
    let g = judged_gh(
        json!([
            {"method": "GET", "url": "/actions/runs?head_sha=sha1", "response": ok(json!({"workflow_runs": [
                {"id": 5, "name": "pr-gate", "status": "in_progress", "conclusion": null},
                {"id": 7, "name": "docs", "status": "completed", "conclusion": "success"}]}))},
            {"method": "GET", "url": "/actions/runs/5/jobs?filter=latest&per_page=100", "response": ok(json!({"jobs": [
                {"id": 54, "name": "build", "status": "in_progress", "conclusion": null}]}))},
            {"method": "GET", "url": "/actions/runs/7/jobs?filter=latest&per_page=100", "response": ok(json!({"jobs": [
                {"id": 71, "name": "lint", "status": "completed", "conclusion": "success"}]}))},
        ]),
        true,
    );
    let (state, _) = g.gh.status_detail("sha1").unwrap();
    assert_eq!(state, CiState::Pending);
    let p = g.gh.progress("sha1").unwrap();
    assert_eq!(p.workflows.len(), 2);
    assert_eq!(p.workflows[0].running, 1);
    assert_eq!(p.workflows[1].passed, 1);
    assert!(g.http.unused().is_empty());
    assert_eq!(g.http.requests().len(), 3, "each request made once");
    // Nothing is left over to reuse: a progress of another commit, or a second one, asks again.
    assert!(
        g.gh.progress("sha1").is_err(),
        "the script has no more answers"
    );
}

#[test]
fn check_runs_give_the_same_breakdown() {
    use serde_json::json;
    let list = json!([
        {"name": "a", "status": "completed", "conclusion": "success"},
        {"name": "b", "status": "completed", "conclusion": "cancelled"},
        {"name": "c", "status": "in_progress", "conclusion": null},
        {"name": "d", "status": "waiting", "conclusion": null}]);
    let mut j = CiJobCounts::default();
    for r in list.as_array().unwrap() {
        j.add(
            r["name"].as_str().unwrap(),
            r["status"].as_str().unwrap(),
            r["conclusion"].as_str(),
        );
    }
    assert_eq!(
        (j.total, j.queued, j.running, j.succeeded, j.failed),
        (4, 1, 1, 1, 1)
    );
    assert_eq!(j.running_names, ["c"]);
}

// ---- red as soon as a required job fails (cancel the rest) ------------------------------------

fn live_script(branch: &str, jobs: serde_json::Value) -> serde_json::Value {
    use serde_json::json;
    json!([
        {"method": "GET", "url": "/actions/runs?head_sha=sha1", "response": ok(json!({
            "workflow_runs": [{"id": 5, "name": "pr-gate", "status": "in_progress", "conclusion": null,
                               "head_branch": branch, "event": "workflow_dispatch"}]}))},
        {"method": "GET", "url": "/actions/runs/5/jobs", "response": ok(json!({"jobs": jobs}))},
        {"method": "POST", "url": "/actions/runs/5/cancel", "response": {"status": 202, "headers": {}, "body": "{}"}},
    ])
}

fn cancels(g: &Gh) -> usize {
    g.http
        .requests()
        .iter()
        .filter(|r| r.method == "POST" && r.url.ends_with("/actions/runs/5/cancel"))
        .count()
}

#[test]
fn a_failed_job_makes_a_running_run_red_at_once_and_the_run_is_cancelled() {
    use serde_json::json;
    let g = judged_gh(
        live_script(
            "mason/ci/star-b1-1",
            json!([
                {"id": 1, "name": "static checks", "conclusion": "failure",
                 "steps": [{"name": "ruff", "conclusion": "failure"}]},
                {"id": 2, "name": "macOS", "conclusion": null, "steps": []},
            ]),
        ),
        false,
    );
    let CiState::Red {
        failed, summary, ..
    } = g.gh.status("sha1").unwrap()
    else {
        panic!("expected red")
    };
    assert_eq!(failed, vec!["static checks".to_string()]);
    assert!(summary.contains("cancelled by MASON after static checks failed"));
    assert_eq!(cancels(&g), 1);
}

#[test]
fn a_cancelled_job_with_no_step_run_is_not_red_while_the_run_is_going() {
    use serde_json::json;
    let g = judged_gh(
        live_script(
            "mason/ci/star-b1-1",
            json!([{"id": 2, "name": "macOS", "conclusion": "cancelled", "steps": []}]),
        ),
        true,
    );
    assert_eq!(g.gh.status("sha1").unwrap(), CiState::Pending);
    assert_eq!(cancels(&g), 0);
}

#[test]
fn a_run_off_a_mason_ref_is_called_red_but_never_cancelled() {
    use serde_json::json;
    let g = judged_gh(
        live_script(
            "develop",
            json!([{"id": 1, "name": "build", "conclusion": "failure",
                    "steps": [{"name": "b", "conclusion": "failure"}]}]),
        ),
        false,
    );
    assert!(matches!(g.gh.status("sha1").unwrap(), CiState::Red { .. }));
    assert_eq!(cancels(&g), 0);
}

#[test]
fn running_and_passed_jobs_leave_a_run_pending() {
    use serde_json::json;
    let g = judged_gh(
        live_script(
            "mason/ci/star-b1-1",
            json!([
                {"id": 1, "name": "a", "conclusion": "success", "steps": []},
                {"id": 2, "name": "b", "conclusion": null, "steps": []},
            ]),
        ),
        false,
    );
    assert_eq!(g.gh.status("sha1").unwrap(), CiState::Pending);
    assert_eq!(cancels(&g), 0);
}

// ---- a run of our own is judged by its ref, not by its commit ----------------------------------

/// Two runs of `sha1`: run 4 on `other` (as `old_status`, with `old_job`) and run 5, still
/// going, on `mason/ci/star-b1-2`.
fn two_refs(other: &str, old_status: &str, old_job: &str, new_job: Option<&str>) -> Gh {
    use serde_json::json;
    let old_over = (old_status == "completed").then_some("success");
    let list = ok(json!({"workflow_runs": [
        {"id": 5, "name": "ci", "status": "in_progress", "conclusion": null,
         "head_branch": "mason/ci/star-b1-2", "event": "workflow_dispatch"},
        {"id": 4, "name": "ci", "status": old_status, "conclusion": old_over,
         "head_branch": other, "event": "push"}]}));
    let jobs = |c: Option<&str>| {
        ok(json!({"jobs": [
            {"id": 51, "name": "linux", "status": if c.is_some() { "completed" } else { "in_progress" },
             "conclusion": c, "steps": [{"name": "t", "conclusion": c}]}]}))
    };
    let mut script = vec![json!({"method": "GET", "url": "/commits/sha1/status",
        "response": ok(json!({"state": "success", "statuses": []}))})];
    // Each answer is used once: enough for the reads a call can make.
    for _ in 0..3 {
        script
            .push(json!({"method": "GET", "url": "/actions/runs?head_sha=sha1", "response": list}));
        script.push(json!({"method": "GET", "url": "/actions/runs/4/jobs", "response": jobs(Some(old_job))}));
        script.push(
            json!({"method": "GET", "url": "/actions/runs/5/jobs", "response": jobs(new_job)}),
        );
    }
    for id in [4, 5] {
        script.push(
            json!({"method": "POST", "url": format!("/actions/runs/{id}/cancel"),
            "response": {"status": 202, "headers": {}, "body": "{}"}}),
        );
    }
    judged_gh(json!(script), false)
}

fn cancelled(g: &Gh) -> Vec<String> {
    g.http
        .requests()
        .iter()
        .filter(|r| r.method == "POST" && r.url.ends_with("/cancel"))
        .filter_map(|r| r.url.split("/actions/runs/").nth(1))
        .map(|u| u.trim_end_matches("/cancel").to_string())
        .collect()
}

#[test]
fn an_older_red_run_of_the_commit_on_another_ref_neither_reds_nor_cancels_a_rerun() {
    // An earlier batch attempt's ref, and the base branch's own push run.
    for other in ["mason/ci/star-b1-1", "develop"] {
        let g = two_refs(other, "in_progress", "failure", None);
        let (state, detail) =
            g.gh.status_detail_on("sha1", "mason/ci/star-b1-2", 0)
                .unwrap();
        assert_eq!(state, CiState::Pending, "{other}");
        assert_eq!(detail.len(), 1, "only the rerun's jobs: {other}");
        assert_eq!(detail[0].jobs.running_names, ["linux"]);
        // What was just read stands in, and a fresh read is narrowed the same way.
        for _ in 0..2 {
            let p = g.gh.progress_on("sha1", "mason/ci/star-b1-2", 0).unwrap();
            assert_eq!(p.workflows.len(), 1, "{other}");
            assert_eq!((p.workflows[0].running, p.workflows[0].failed), (1, 0));
        }
        assert!(cancelled(&g).is_empty(), "{other}: {:?}", cancelled(&g));
    }
}

#[test]
fn a_failed_job_on_the_runs_own_ref_is_red_and_cancels_only_that_ref() {
    let g = two_refs(
        "mason/ci/star-b1-1",
        "in_progress",
        "failure",
        Some("failure"),
    );
    let (state, _) =
        g.gh.status_detail_on("sha1", "refs/heads/mason/ci/star-b1-2", 0)
            .unwrap();
    assert!(matches!(state, CiState::Red { .. }), "{state:?}");
    assert_eq!(cancelled(&g), ["5"]);
}

#[test]
fn an_older_green_run_on_another_ref_does_not_make_a_rerun_green() {
    let g = two_refs("mason/ci/star-b1-1", "completed", "success", None);
    let rule = mason_adapter_api::service::CiRule::default();
    let v =
        g.gh.verdict("sha1", "mason/ci/star-b1-2", 0, &rule)
            .unwrap();
    assert_eq!(
        v,
        mason_adapter_api::service::CiVerdict::State(CiState::Pending)
    );
    let (state, _) =
        g.gh.status_detail_on("sha1", "mason/ci/star-b1-2", 0)
            .unwrap();
    assert_eq!(state, CiState::Pending);
}

#[test]
fn jobs_are_counted_by_where_they_are() {
    use serde_json::json;
    let jobs = vec![
        json!({"name": "a", "status": "queued", "conclusion": null}),
        json!({"name": "b", "status": "in_progress", "conclusion": null}),
        json!({"name": "c", "status": "completed", "conclusion": "success"}),
        json!({"name": "d", "status": "completed", "conclusion": "skipped"}),
        json!({"name": "e", "status": "completed", "conclusion": "failure"}),
    ];
    let c = mason_adapters::github::count_jobs("pr-gate", "https://x/1", &jobs);
    assert_eq!(
        (c.queued, c.running, c.passed, c.failed),
        (1, 1, 2, 1),
        "{c:?}"
    );
    assert_eq!(c.running_names, vec!["b".to_string()]);
}

// ---- remote runs (#697) ----------------------------------------------------------------------

fn inline_gh(script: &str) -> Gh {
    let d = tempfile::tempdir().unwrap();
    let tok = d.path().join("token");
    std::fs::write(&tok, "ghp_recorded_test_token\n").unwrap();
    let http = Arc::new(Recorded::from_json(script).unwrap());
    let gh = GitHub::new(
        http.clone(),
        "https://api.github.com",
        "o/r",
        TokenRef::File(tok),
    );
    Gh { gh, http, _d: d }
}

#[test]
fn a_remote_run_is_found_by_sha_polled_with_its_etag_and_cancelled_only_on_masons_refs() {
    let g = inline_gh(
        r#"[
        {"method": "GET", "url": "/actions/runs?head_sha=abc", "response": {"status": 200,
          "body": {"workflow_runs": [{"id": 7, "status": "queued", "head_branch": "mason/run/p/x",
                   "html_url": "https://github.com/o/r/actions/runs/7", "created_at": "2026-11-20T10:00:00Z"}]}}},
        {"method": "GET", "url": "/actions/runs/7", "response": {"status": 304}},
        {"method": "POST", "url": "/actions/runs/7/cancel", "response": {"status": 202, "body": {}}}
    ]"#,
    );
    let runs = g.gh.runs_for_sha("abc").unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].id, 7);
    assert_eq!(runs[0].branch, "mason/run/p/x");
    // 304: nothing changed.
    assert!(g.gh.run_changed(7, Some("\"e\"")).unwrap().is_none());
    let sent = g.http.requests();
    assert!(sent[1]
        .headers
        .iter()
        .any(|(k, v)| k == "If-None-Match" && v == "\"e\""));
    // A run on the base branch (or a PR) is never cancelled; MASON's own refs are.
    let other = mason_adapters::github::ActionRun {
        id: 9,
        branch: "main".into(),
        ..Default::default()
    };
    assert_eq!(
        g.gh.cancel_own_run(&other).unwrap_err().kind,
        ErrorKind::Invalid
    );
    g.gh.cancel_own_run(&runs[0]).unwrap();
    assert_eq!(
        g.http.requests().len(),
        3,
        "the refused cancel sent nothing"
    );
}

#[test]
fn an_artifact_is_downloaded_through_the_signed_redirect_without_the_token() {
    let g = inline_gh(
        r#"[
        {"method": "GET", "url": "/actions/runs/7/artifacts?name=mason-run", "response": {"status": 200,
          "body": {"artifacts": [{"name": "mason-run", "expired": false,
                   "archive_download_url": "https://api.github.com/repos/o/r/actions/artifacts/3/zip"}]}}},
        {"method": "GET", "url": "/actions/artifacts/3/zip", "response": {"status": 302,
          "headers": {"Location": "https://signed.example/blob"}}},
        {"method": "GET", "url": "https://signed.example/blob", "response": {"status": 200, "body": "zipbytes"}}
    ]"#,
    );
    let dest = g._d.path().join("a.zip");
    assert!(g.gh.download_artifact(7, "mason-run", &dest).unwrap());
    assert_eq!(std::fs::read_to_string(&dest).unwrap(), "zipbytes");
    let sent = g.http.requests();
    let has_auth = |i: usize| sent[i].headers.iter().any(|(k, _)| k == "Authorization");
    assert!(
        has_auth(0) && has_auth(1),
        "GitHub's own addresses get the token"
    );
    assert!(!has_auth(2), "the signed address does not");
    // No artifact of that name: false, not an error.
    let g = inline_gh(
        r#"[{"method": "GET", "url": "/artifacts?name=mason-run", "response": {"status": 200,
            "body": {"artifacts": []}}}]"#,
    );
    assert!(!g
        .gh
        .download_artifact(7, "mason-run", &g._d.path().join("b.zip"))
        .unwrap());
}

#[test]
fn a_base_run_is_named_by_its_workflow_not_its_display_title() {
    let g = gh("base_runs_titled.json");
    let runs = g.gh.base_runs("develop").unwrap();
    assert_eq!(runs.len(), 2);
    assert!(runs.iter().all(|r| r.workflow == "CI"));
    // One read of the workflow list serves both runs.
    assert!(g.http.unused().is_empty());
}

#[test]
fn a_refs_caches_are_listed_and_deleted_one_by_one() {
    // GitHub's bulk DELETE /actions/caches needs a cache key as well as the ref (HTTP 422
    // without one), so the caches of a run ref are listed and deleted by id; one already
    // gone (404) counts as deleted.
    let g = gh("caches_for_ref.json");
    assert_eq!(
        g.gh.delete_caches_for_ref("refs/heads/mason/run/x")
            .unwrap(),
        2
    );
    assert!(
        g.http.unused().is_empty(),
        "the script expected more: {:?}",
        g.http.unused()
    );
}

// ---- cancelling the runs MASON stops waiting on (task 1108) -----------------------------------

#[test]
fn cancel_takes_only_the_unfinished_runs_of_that_commit_on_that_ref() {
    let g = inline_gh(
        r#"[
        {"method": "GET", "url": "/actions/runs?head_sha=abc&per_page=100", "response": {"status": 200,
          "body": {"workflow_runs": [
            {"id": 1, "status": "in_progress", "head_branch": "mason/ci/p-b1-0", "event": "push"},
            {"id": 2, "status": "completed", "head_branch": "mason/ci/p-b1-0", "event": "push"},
            {"id": 3, "status": "in_progress", "head_branch": "mason/ci/p-b2-0", "event": "push"},
            {"id": 4, "status": "queued", "head_branch": "main", "event": "push"},
            {"id": 5, "status": "queued", "head_branch": "mason/ci/p-b1-0", "event": "pull_request"},
            {"id": 6, "status": "queued", "head_branch": "mason/ci/p-b1-0", "event": "workflow_dispatch"}]}}},
        {"method": "POST", "url": "/actions/runs/1/cancel", "response": {"status": 202, "body": {}}},
        {"method": "POST", "url": "/actions/runs/6/cancel", "response": {"status": 202, "body": {}}}
    ]"#,
    );
    assert_eq!(g.gh.cancel("abc", "mason/ci/p-b1-0").unwrap(), 2);
    assert!(g.http.unused().is_empty(), "{:?}", g.http.unused());
    assert_eq!(g.http.requests().len(), 3);
    // A ref that is not MASON's is not even looked at.
    for r in ["main", "feature/x", "mason/run/p/x"] {
        assert_eq!(g.gh.cancel("abc", r).unwrap(), 0);
    }
    assert_eq!(g.http.requests().len(), 3);
}

#[test]
fn cancel_without_a_commit_finds_a_pull_requests_runs_by_its_branch() {
    let g = inline_gh(
        r#"[
        {"method": "GET", "url": "/actions/runs?branch=mason/pr/p-b1-0&per_page=100", "response": {"status": 200,
          "body": {"workflow_runs": [
            {"id": 8, "status": "in_progress", "head_branch": "mason/pr/p-b1-0", "event": "pull_request"},
            {"id": 9, "status": "completed", "head_branch": "mason/pr/p-b1-0", "event": "pull_request"}]}}},
        {"method": "POST", "url": "/actions/runs/8/cancel", "response": {"status": 202, "body": {}}}
    ]"#,
    );
    assert_eq!(g.gh.cancel("", "mason/pr/p-b1-0").unwrap(), 1);
    assert!(g.http.unused().is_empty(), "{:?}", g.http.unused());
}

#[test]
fn a_run_that_cannot_be_cancelled_is_reported_after_the_others_are() {
    let g = inline_gh(
        r#"[
        {"method": "GET", "url": "/actions/runs?head_sha=abc&per_page=100", "response": {"status": 200,
          "body": {"workflow_runs": [
            {"id": 1, "status": "queued", "head_branch": "mason/ci/p-b1-0"},
            {"id": 2, "status": "queued", "head_branch": "mason/ci/p-b1-0"}]}}},
        {"method": "POST", "url": "/actions/runs/1/cancel", "response": {"status": 409, "body": {"message": "Cannot cancel"}}},
        {"method": "POST", "url": "/actions/runs/2/cancel", "response": {"status": 202, "body": {}}}
    ]"#,
    );
    let e = g.gh.cancel("abc", "mason/ci/p-b1-0").unwrap_err();
    assert!(e.detail.starts_with("1 run(s) cancelled; run 1 "), "{e:?}");
    assert!(g.http.unused().is_empty(), "{:?}", g.http.unused());
}

/// A run dispatched again keeps its commit, so the cancelled run is listed beside the new one
/// (s1470): once its branch is disowned it is neither a red verdict nor part of the detail.
#[test]
fn the_runs_of_a_disowned_branch_are_no_part_of_the_commits_state() {
    let g = inline_gh(
        r#"[
        {"method": "GET", "url": "/actions/runs?head_sha=abc&per_page=20", "response": {"status": 200,
          "body": {"workflow_runs": [
            {"id": 1, "status": "completed", "conclusion": "cancelled", "head_branch": "mason/ci/p-b1-0"}]}}},
        {"method": "GET", "url": "/actions/runs?head_sha=abc&per_page=20", "response": {"status": 200,
          "body": {"workflow_runs": [
            {"id": 1, "status": "completed", "conclusion": "cancelled", "head_branch": "mason/ci/p-b1-0"},
            {"id": 2, "status": "completed", "conclusion": "success", "head_branch": "mason/ci/p-b1-1"}]}}}
    ]"#,
    );
    g.gh.disown("abc", "mason/ci/p-b1-0");
    // Only the old run is listed yet: the new one has not started.
    assert_eq!(
        g.gh.status_detail("abc").unwrap(),
        (CiState::Pending, vec![])
    );
    assert_eq!(g.gh.status("abc").unwrap(), CiState::Green);
    assert!(g.http.unused().is_empty(), "{:?}", g.http.unused());
}

// ---- the named jobs of a run (decision 1329) ----------------------------------------------------

#[test]
fn named_jobs_are_judged_alone_and_only_on_the_branch_they_ran_on() {
    use serde_json::json;
    let jobs = vec!["trd media".to_string()];
    let runs = |status: &str| {
        json!({"workflow_runs": [
            {"id": 5, "name": "ci", "status": status, "conclusion": null, "head_branch": "mason/ci/t-1"},
            {"id": 9, "name": "ci", "status": "completed", "conclusion": "failure", "head_branch": "develop"}]})
    };
    let read = |media: (&str, Option<&str>)| {
        json!({"jobs": [
            {"id": 1, "name": "lint", "status": "completed", "conclusion": "failure"},
            {"id": 2, "name": "trd media", "status": media.0, "conclusion": media.1}]})
    };
    let one = |status: &str, media: (&str, Option<&str>)| {
        let g = judged_gh(
            json!([
                {"method": "GET", "url": "/actions/runs?head_sha=sha1", "response": ok(runs(status))},
                {"method": "GET", "url": "/actions/runs/5/jobs?filter=latest&per_page=100", "response": ok(read(media))},
            ]),
            false,
        );
        let v = g.gh.job_verdict("sha1", "mason/ci/t-1", &jobs).unwrap();
        assert!(g.http.unused().is_empty());
        v
    };
    // Another job's red, and the other branch's run, are not this job's.
    assert_eq!(
        one("in_progress", ("in_progress", None)),
        JobVerdict::Pending
    );
    assert_eq!(
        one("in_progress", ("completed", Some("failure"))),
        JobVerdict::Red(vec!["trd media".into()])
    );
    assert_eq!(
        one("in_progress", ("completed", Some("success"))),
        JobVerdict::Green
    );
    assert_eq!(
        one("completed", ("completed", Some("skipped"))),
        JobVerdict::Green
    );
}

#[test]
fn a_run_not_started_has_no_verdict_for_its_jobs() {
    use serde_json::json;
    let g = judged_gh(
        json!([{"method": "GET", "url": "/actions/runs?head_sha=sha1", "response": ok(json!({"workflow_runs": []}))}]),
        false,
    );
    let v =
        g.gh.job_verdict("sha1", "mason/ci/t-1", &["a".to_string()])
            .unwrap();
    assert_eq!(v, JobVerdict::Pending);
}

// ---- a debt's CI run is judged by its own runs (s1619) ------------------------------------------

/// The base tip a debt runs CI on already has runs: a failed one on the base branch and a
/// cancelled one on an earlier debt's ref. Neither is this debt's: only the runs on its own
/// ref after the floor count.
#[test]
fn a_debts_own_green_run_is_not_spoiled_by_other_refs_or_an_earlier_attempt() {
    use serde_json::json;
    let g = judged_gh(
        json!([
            {"method": "GET", "url": "/actions/runs?head_sha=sha1&per_page=100", "response": ok(json!({"workflow_runs": [
                {"id": 30, "name": "ci", "status": "completed", "conclusion": "success", "head_branch": "mason/ci/p-debt7"},
                {"id": 20, "name": "ci", "status": "completed", "conclusion": "failure", "head_branch": "develop"},
                {"id": 15, "name": "ci", "status": "completed", "conclusion": "cancelled", "head_branch": "mason/ci/p-debt6"},
                {"id": 10, "name": "ci", "status": "completed", "conclusion": "cancelled", "head_branch": "mason/ci/p-debt7"}]}))}
        ]),
        false,
    );
    // Run 10 is an earlier attempt on the same ref (at or below the floor).
    assert_eq!(
        g.gh.status_own("sha1", "mason/ci/p-debt7", 10).unwrap(),
        CiState::Green
    );
    assert!(g.http.unused().is_empty(), "{:?}", g.http.unused());
}

#[test]
fn a_debts_own_red_run_is_red_and_a_run_not_started_yet_is_pending() {
    use serde_json::json;
    let g = judged_gh(
        json!([
            {"method": "GET", "url": "/actions/runs?head_sha=sha1&per_page=100", "response": ok(json!({"workflow_runs": [
                {"id": 31, "name": "ci", "status": "completed", "conclusion": "failure", "head_branch": "mason/ci/p-debt7"},
                {"id": 20, "name": "ci", "status": "completed", "conclusion": "success", "head_branch": "develop"}]}))},
            {"method": "GET", "url": "/actions/runs/31/jobs", "response": ok(json!({"jobs": [
                {"id": 1, "name": "build", "conclusion": "failure", "steps": [{"name": "b", "conclusion": "failure"}]}]}))},
            {"method": "GET", "url": "/actions/runs?head_sha=sha1&per_page=100", "response": ok(json!({"workflow_runs": [
                {"id": 20, "name": "ci", "status": "completed", "conclusion": "success", "head_branch": "develop"}]}))}
        ]),
        false,
    );
    let s = g.gh.status_own("sha1", "mason/ci/p-debt7", 0).unwrap();
    assert!(matches!(s, CiState::Red { .. }), "{s:?}");
    assert_eq!(
        g.gh.status_own("sha1", "mason/ci/p-debt7", 0).unwrap(),
        CiState::Pending
    );
    assert!(g.http.unused().is_empty(), "{:?}", g.http.unused());
}

#[test]
fn the_floor_is_the_newest_run_on_the_ref() {
    use serde_json::json;
    let g = judged_gh(
        json!([
            {"method": "GET", "url": "/actions/runs?branch=mason/ci/p-debt7&per_page=100", "response": ok(json!({"workflow_runs": [
                {"id": 12, "head_branch": "mason/ci/p-debt7"},
                {"id": 40, "head_branch": "mason/ci/p-debt7"},
                {"id": 99, "head_branch": "other"}]}))},
            {"method": "GET", "url": "/actions/runs?branch=mason/ci/p-debt8&per_page=100", "response": ok(json!({"workflow_runs": []}))}
        ]),
        false,
    );
    assert_eq!(g.gh.runs_floor("mason/ci/p-debt7").unwrap(), 40);
    assert_eq!(g.gh.runs_floor("mason/ci/p-debt8").unwrap(), 0);
}

fn issues_json(from: u32, n: u32) -> serde_json::Value {
    (from..from + n)
        .map(|i| serde_json::json!({"number": i, "node_id": format!("I_{i}"), "title": "t", "state": "open", "user": {"login": "u"}, "labels": []}))
        .collect()
}

fn entry(
    url: &str,
    status: u16,
    etag: &str,
    link: bool,
    body: serde_json::Value,
) -> serde_json::Value {
    let mut h = serde_json::json!({"ETag": etag});
    if link {
        h["Link"] = "<https://api.github.com/x>; rel=\"next\"".into();
    }
    serde_json::json!({"method": "GET", "url": url, "response": {"status": status, "headers": h, "body": body}})
}

fn recorded(entries: Vec<serde_json::Value>) -> Gh {
    let d = tempfile::tempdir().unwrap();
    let tok = d.path().join("token");
    std::fs::write(&tok, "t\n").unwrap();
    let http =
        Arc::new(Recorded::from_json(&serde_json::Value::Array(entries).to_string()).unwrap());
    let gh = GitHub::new(
        http.clone(),
        "https://api.github.com",
        "o/r",
        TokenRef::File(tok),
    );
    Gh { gh, http, _d: d }
}

#[test]
fn every_open_page_is_read_and_a_304_on_each_is_one_not_modified() {
    let g = recorded(vec![
        entry("page=1", 200, "\"a\"", true, issues_json(1, 100)),
        entry("page=2", 200, "\"b\"", true, issues_json(101, 100)),
        entry("page=3", 200, "\"c\"", false, issues_json(201, 50)),
        entry("state=closed", 200, "\"z\"", false, serde_json::json!([])),
        entry("page=1", 304, "\"a\"", false, "".into()),
        entry("page=2", 304, "\"b\"", false, "".into()),
        entry("page=3", 304, "\"c\"", false, "".into()),
    ]);
    let Listing::Items { items, etag } = g.gh.list(None).unwrap() else {
        panic!()
    };
    assert_eq!(items.len(), 250);
    assert!(items.iter().any(|i| i.number == 250));
    assert!(g.gh.page_cap_hit().is_none());
    assert!(matches!(
        g.gh.list(etag.as_deref()).unwrap(),
        Listing::NotModified
    ));
    assert!(g.http.unused().is_empty(), "{:?}", g.http.unused());
}

#[test]
fn one_changed_page_is_read_again_and_closures_come_with_since() {
    let closed = serde_json::json!([{"number": 500, "node_id": "I_500", "title": "t", "state": "closed", "user": {"login": "u"}, "labels": []}]);
    let g = recorded(vec![
        entry("page=1", 200, "\"a\"", true, issues_json(101, 100)),
        entry("page=2", 200, "\"b\"", false, issues_json(1, 10)),
        entry("state=closed", 200, "\"z\"", false, serde_json::json!([])),
        entry("page=1", 304, "\"a\"", false, "".into()),
        entry("page=2", 200, "\"b2\"", false, issues_json(1, 9)),
        entry(
            "state=closed&per_page=100&sort=updated&direction=desc&page=1&since=",
            200,
            "\"z\"",
            false,
            closed,
        ),
    ]);
    let Listing::Items { etag, .. } = g.gh.list(None).unwrap() else {
        panic!()
    };
    let Listing::Items { items, .. } = g.gh.list(etag.as_deref()).unwrap() else {
        panic!("a changed page is not NotModified")
    };
    assert_eq!(items.len(), 100 + 9 + 1);
    assert!(items.iter().any(|i| i.number == 500 && !i.open));
    assert!(g.http.unused().is_empty(), "{:?}", g.http.unused());
}

#[test]
fn the_page_cap_is_reported() {
    let mut e = vec![];
    for _ in 0..mason_adapters::github::MAX_PAGES {
        e.push(serde_json::json!({"method": "GET", "url": "state=open", "repeat": true,
            "response": {"status": 200, "headers": {"ETag": "\"p\"", "Link": "<x>; rel=\"next\""}, "body": []}}));
    }
    e.push(entry(
        "state=closed",
        200,
        "\"z\"",
        false,
        serde_json::json!([]),
    ));
    let g = recorded(e);
    g.gh.list(None).unwrap();
    assert_eq!(g.gh.page_cap_hit(), Some(mason_adapters::github::MAX_PAGES));
}

// ---- owner-action names (#1694) --------------------------------------------------------------

#[test]
fn names_are_read_from_the_four_list_endpoints_and_no_value_is_asked_for() {
    use mason_adapters::github::ActionNames;
    let g = inline_gh(
        r#"[
        {"method": "GET", "url": "/repos/o/r/actions/secrets?", "response": {"status": 200,
          "body": {"total_count": 2, "secrets": [{"name": "A", "created_at": "x"}, {"name": "B"}]}}},
        {"method": "GET", "url": "/repos/o/r/actions/variables?", "response": {"status": 200,
          "body": {"total_count": 1, "variables": [{"name": "V", "value": "hunter2"}]}}},
        {"method": "GET", "url": "/repos/o/r/environments/prod/secrets?", "response": {"status": 200,
          "body": {"total_count": 1, "secrets": [{"name": "E"}]}}},
        {"method": "GET", "url": "/repos/o/r/environments/prod/variables?", "response": {"status": 200,
          "body": {"total_count": 1, "variables": [{"name": "EV", "value": "s3cret"}]}}}
    ]"#,
    );
    assert_eq!(g.gh.action_names(ActionNames::Secrets).unwrap(), ["A", "B"]);
    let v = g.gh.action_names(ActionNames::Variables).unwrap();
    assert_eq!(v, ["V"]);
    assert!(
        !format!("{v:?}").contains("hunter2"),
        "a value reached the result"
    );
    assert_eq!(
        g.gh.action_names(ActionNames::EnvSecrets("prod")).unwrap(),
        ["E"]
    );
    let ev =
        g.gh.action_names(ActionNames::EnvVariables("prod"))
            .unwrap();
    assert_eq!(ev, ["EV"]);
    // Only list endpoints: never `/secrets/{name}` or `/variables/{name}`, never a write.
    for r in g.http.requests() {
        let path = r.url.split('?').next().unwrap();
        assert_eq!(r.method, "GET", "{}", r.url);
        assert!(
            path.ends_with("/actions/secrets")
                || path.ends_with("/actions/variables")
                || path.ends_with("/environments/prod/secrets")
                || path.ends_with("/environments/prod/variables"),
            "{path}"
        );
    }
    assert!(g.http.unused().is_empty());
}

#[test]
fn a_403_on_the_names_is_an_auth_error_and_a_404_is_not_found() {
    use mason_adapters::github::ActionNames;
    let g = inline_gh(
        r#"[
        {"method": "GET", "url": "/actions/secrets", "response": {"status": 403,
          "body": {"message": "Resource not accessible by personal access token"}}},
        {"method": "GET", "url": "/environments/gone/secrets", "response": {"status": 404,
          "body": {"message": "Not Found"}}}
    ]"#,
    );
    let e = g.gh.action_names(ActionNames::Secrets).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Auth);
    let e =
        g.gh.action_names(ActionNames::EnvSecrets("gone"))
            .unwrap_err();
    assert_eq!(e.kind, ErrorKind::NotFound);
}

#[test]
fn releases_if_sends_the_etag_and_a_304_is_none() {
    let g = inline_gh(
        r#"[
        {"method": "GET", "url": "/releases?per_page=100&page=1", "response": {"status": 200,
          "headers": {"etag": "\"r1\""},
          "body": [{"id": 1, "tag_name": "v1", "draft": false, "assets": []}]}},
        {"method": "GET", "url": "/releases?per_page=100&page=1", "response": {"status": 304}}
    ]"#,
    );
    let (rel, etag) = g.gh.releases_if(None).unwrap().unwrap();
    assert_eq!(rel.len(), 1);
    assert_eq!(etag.as_deref(), Some("\"r1\""));
    assert!(g.gh.releases_if(etag.as_deref()).unwrap().is_none());
    let sent = g.http.requests();
    assert!(sent[1]
        .headers
        .iter()
        .any(|(k, v)| k == "If-None-Match" && v == "\"r1\""));
}

#[test]
fn taking_an_issue_posts_the_label_and_a_refusal_is_an_error() {
    let g = gh("add_label.json");
    g.gh.add_label(102, "mason").unwrap();
    let reqs = g.http.requests();
    assert_eq!(reqs[0].method, "POST");
    assert!(
        reqs[0].url.ends_with("/issues/102/labels"),
        "{}",
        reqs[0].url
    );
    assert!(reqs[0]
        .body
        .as_deref()
        .unwrap_or_default()
        .contains("\"mason\""));
    let e = g.gh.add_label(103, "mason").unwrap_err();
    assert_eq!(e.kind, ErrorKind::Auth);
}

// ---- trigger adopts the run already on the branch and commit ----------------------------------

fn ci_run(id: u64, sha: &str, status: &str, conclusion: serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "id": id, "name": "pr-gate", "head_branch": "mason/ci/p-b7-1", "head_sha": sha,
        "status": status, "conclusion": conclusion, "event": "workflow_dispatch",
        "path": ".github/workflows/ci.yml", "workflow_id": 77
    })
}

/// A GitHub with workflow `ci.yml` whose run listing for the branch is `runs`, then `more`.
fn trigger_gh(runs: Vec<serde_json::Value>, more: Vec<serde_json::Value>) -> Gh {
    use serde_json::json;
    let mut script = vec![
        json!({"method": "GET", "url": "/actions/runs?branch=mason/ci/p-b7-1",
        "response": ok(json!({"workflow_runs": runs}))}),
    ];
    script.extend(more);
    let mut g = judged_gh(serde_json::Value::Array(script), false);
    g.gh.workflow = Some("ci.yml".into());
    g
}

fn posts(g: &Gh) -> Vec<String> {
    g.http
        .requests()
        .into_iter()
        .filter(|r| r.method == "POST")
        .map(|r| r.url)
        .collect()
}

#[test]
fn trigger_adopts_an_unfinished_run_on_the_same_branch_and_commit() {
    let g = trigger_gh(
        vec![ci_run(9, "c0ffee", "in_progress", serde_json::Value::Null)],
        vec![],
    );
    assert_eq!(g.gh.trigger("mason/ci/p-b7-1", "c0ffee").unwrap(), "c0ffee");
    assert_eq!(posts(&g), Vec::<String>::new(), "no dispatch, no cancel");
    assert!(g.http.unused().is_empty());
}

#[test]
fn trigger_adopts_a_finished_run_on_the_same_branch_and_commit() {
    let g = trigger_gh(
        vec![ci_run(
            9,
            "c0ffee",
            "completed",
            serde_json::json!("failure"),
        )],
        vec![],
    );
    g.gh.trigger("mason/ci/p-b7-1", "c0ffee").unwrap();
    assert_eq!(posts(&g), Vec::<String>::new());
}

#[test]
fn trigger_cancels_a_stale_run_of_another_commit_and_dispatches() {
    use serde_json::json;
    let g = trigger_gh(
        vec![
            ci_run(8, "old111", "in_progress", serde_json::Value::Null),
            ci_run(7, "old000", "completed", json!("success")),
        ],
        vec![
            json!({"method": "POST", "url": "/actions/runs/8/cancel",
                "response": {"status": 202, "headers": {}, "body": "{}"}}),
            json!({"method": "POST", "url": "/actions/workflows/ci.yml/dispatches",
                "response": {"status": 204, "headers": {}, "body": ""}}),
        ],
    );
    assert_eq!(g.gh.trigger("mason/ci/p-b7-1", "c0ffee").unwrap(), "c0ffee");
    assert_eq!(
        posts(&g),
        vec![
            "https://api.github.com/repos/o/r/actions/runs/8/cancel".to_string(),
            "https://api.github.com/repos/o/r/actions/workflows/ci.yml/dispatches".to_string(),
        ]
    );
    assert!(g.http.unused().is_empty());
}

#[test]
fn trigger_dispatches_when_no_run_exists_or_the_one_there_was_cancelled() {
    use serde_json::json;
    let dispatch = || {
        vec![
            json!({"method": "POST", "url": "/actions/workflows/ci.yml/dispatches",
            "response": {"status": 204, "headers": {}, "body": ""}}),
        ]
    };
    let g = trigger_gh(vec![], dispatch());
    g.gh.trigger("mason/ci/p-b7-1", "c0ffee").unwrap();
    assert_eq!(posts(&g).len(), 1);
    assert!(g.http.unused().is_empty());
    // A run of another workflow does not count, nor does one cancelled before.
    let mut other = ci_run(5, "c0ffee", "in_progress", serde_json::Value::Null);
    other["path"] = json!(".github/workflows/lint.yml");
    other["workflow_id"] = json!(78);
    let g = trigger_gh(
        vec![other, ci_run(6, "c0ffee", "completed", json!("cancelled"))],
        dispatch(),
    );
    g.gh.trigger("mason/ci/p-b7-1", "c0ffee").unwrap();
    assert_eq!(posts(&g).len(), 1);
    assert!(g.http.unused().is_empty());
}

// ---- an adopted run counts although the floor is at it (#2610) ---------------------------------

fn sha_runs(runs: Vec<serde_json::Value>) -> serde_json::Value {
    serde_json::json!({"method": "GET", "url": "/actions/runs?head_sha=c0ffee&per_page=100",
        "response": ok(serde_json::json!({"workflow_runs": runs}))})
}

#[test]
fn a_run_adopted_after_a_restart_counts_although_the_floor_is_at_its_id() {
    use serde_json::json;
    // The resumed batch reads the floor (9: the very run) and pushes nothing new.
    let g = trigger_gh(
        vec![ci_run(9, "c0ffee", "completed", json!("success"))],
        vec![sha_runs(vec![ci_run(
            9,
            "c0ffee",
            "completed",
            json!("success"),
        )])],
    );
    g.gh.trigger("mason/ci/p-b7-1", "c0ffee").unwrap();
    assert_eq!(
        g.gh.status_own("c0ffee", "mason/ci/p-b7-1", 9).unwrap(),
        CiState::Green
    );
    assert!(posts(&g).is_empty());
}

#[test]
fn an_earlier_run_on_a_reused_ref_stays_below_the_floor_beside_an_adopted_one() {
    use serde_json::json;
    // Run 8 (red, another attempt on the ref) is not adopted; run 9 is.
    let g = trigger_gh(
        vec![ci_run(9, "c0ffee", "completed", json!("success"))],
        vec![sha_runs(vec![
            ci_run(9, "c0ffee", "completed", json!("success")),
            ci_run(8, "c0ffee", "completed", json!("failure")),
        ])],
    );
    g.gh.trigger("mason/ci/p-b7-1", "c0ffee").unwrap();
    assert_eq!(
        g.gh.status_own("c0ffee", "mason/ci/p-b7-1", 9).unwrap(),
        CiState::Green
    );
    // Nothing adopted for another sha: its runs at or below the floor are ignored.
    let g = trigger_gh(vec![], vec![]);
    let g2 = judged_gh(
        json!([sha_runs(vec![ci_run(
            8,
            "c0ffee",
            "completed",
            json!("failure")
        )])]),
        false,
    );
    drop(g);
    assert_eq!(
        g2.gh.status_own("c0ffee", "mason/ci/p-b7-1", 9).unwrap(),
        CiState::Pending
    );
}

#[test]
fn a_cancelled_run_of_the_same_commit_is_not_adopted_and_a_new_dispatch_counts() {
    use serde_json::json;
    let g = trigger_gh(
        vec![ci_run(6, "c0ffee", "completed", json!("cancelled"))],
        vec![
            json!({"method": "POST", "url": "/actions/workflows/ci.yml/dispatches",
                "response": {"status": 204, "headers": {}, "body": ""}}),
            sha_runs(vec![ci_run(6, "c0ffee", "completed", json!("cancelled"))]),
            sha_runs(vec![
                ci_run(7, "c0ffee", "completed", json!("success")),
                ci_run(6, "c0ffee", "completed", json!("cancelled")),
            ]),
        ],
    );
    g.gh.trigger("mason/ci/p-b7-1", "c0ffee").unwrap();
    assert_eq!(posts(&g).len(), 1);
    // The floor (6) hides the cancelled run: nothing is there yet.
    assert_eq!(
        g.gh.status_own("c0ffee", "mason/ci/p-b7-1", 6).unwrap(),
        CiState::Pending
    );
    // The new dispatch's run (7) is above it.
    assert_eq!(
        g.gh.status_own("c0ffee", "mason/ci/p-b7-1", 6).unwrap(),
        CiState::Green
    );
}

// ---- a half of a split red batch is judged by the red jobs alone --------------------------------

fn focus_script(
    run_status: &str,
    jobs: serde_json::Value,
    extra: Vec<serde_json::Value>,
) -> serde_json::Value {
    use serde_json::json;
    let mut v = vec![
        json!({"method": "GET", "url": "/actions/runs?head_sha=sha1", "response": ok(json!({
            "workflow_runs": [{"id": 5, "name": "pr-gate", "status": run_status,
                "conclusion": null, "head_branch": "mason/ci/t-1"}]}))}),
        json!({"method": "GET", "url": "/actions/runs/5/jobs?filter=latest&per_page=100",
            "response": ok(json!({ "jobs": jobs }))}),
    ];
    v.extend(extra);
    serde_json::Value::Array(v)
}

fn focus(g: &Gh) -> FocusVerdict {
    g.gh.focus_verdict("sha1", "mason/ci/t-1", &["star tests".to_string()])
        .unwrap()
}

/// What `unproven_jobs` says of one run with these jobs, `lint` being required.
fn unproven(conclusion: &str, jobs: serde_json::Value) -> Vec<String> {
    use serde_json::json;
    let g = judged_gh(
        json!([
            {"method": "GET", "url": "/actions/runs?head_sha=sha1", "response": ok(json!({
                "workflow_runs": [{"id": 5, "name": "pr-gate", "status": "completed",
                    "conclusion": conclusion, "head_branch": "mason/ci/t-1"}]}))},
            {"method": "GET", "url": "/actions/runs/5/jobs?filter=latest&per_page=100",
                "response": ok(json!({ "jobs": jobs }))},
            {"method": "GET", "url": "/commits/sha1/status",
                "response": ok(json!({"state": "pending", "statuses": []}))}]),
        false,
    );
    g.gh.unproven_jobs("sha1", "mason/ci/t-1", 0, &rule(None, &["lint"]))
        .unwrap()
}

#[test]
fn only_a_job_that_passed_or_skipped_itself_in_a_clean_run_is_proven() {
    use serde_json::json;
    let job = |name: &str, c: &str| json!({"name": name, "status": "completed", "conclusion": c});
    assert!(unproven(
        "success",
        json!([job("lint", "success"), job("docs", "skipped")])
    )
    .is_empty());
    // Beside a failed job a skip may be the failure's doing.
    assert_eq!(
        unproven(
            "failure",
            json!([
                job("lint", "success"),
                job("unit", "failure"),
                job("e2e", "skipped"),
                job("linux", "cancelled")
            ])
        ),
        ["e2e", "linux", "unit"]
    );
    // A cancelled run may hold jobs never listed; a required job must have succeeded.
    assert_eq!(
        unproven("cancelled", json!([job("lint", "skipped")])),
        ["lint", "pr-gate (the run did not finish)"]
    );
}

#[test]
fn a_focused_run_is_green_once_the_red_job_passed_whatever_else_is_running_or_red() {
    use serde_json::json;
    let g = judged_gh(
        focus_script(
            "in_progress",
            json!([
                {"id": 1, "name": "lint", "status": "completed", "conclusion": "failure"},
                {"id": 2, "name": "star tests", "status": "completed", "conclusion": "success"},
                {"id": 3, "name": "gui", "status": "in_progress", "conclusion": null}]),
            vec![],
        ),
        false,
    );
    assert_eq!(focus(&g), FocusVerdict::Green);
    // Nothing is cancelled and no log is read: the caller cancels the run it has an answer for.
    assert!(g.http.requests().iter().all(|r| !r.url.contains("/cancel")));
    assert!(g.http.requests().iter().all(|r| !r.url.contains("/logs")));
    assert!(g.http.unused().is_empty(), "{:?}", g.http.unused());
}

#[test]
fn a_focused_run_waits_while_the_red_job_runs() {
    use serde_json::json;
    let g = judged_gh(
        focus_script(
            "in_progress",
            json!([
                {"id": 1, "name": "lint", "status": "completed", "conclusion": "success"},
                {"id": 2, "name": "star tests", "status": "in_progress", "conclusion": null}]),
            vec![],
        ),
        false,
    );
    let FocusVerdict::Pending(detail) = focus(&g) else {
        panic!("not pending");
    };
    assert_eq!(detail[0].jobs.total, 2);
}

#[test]
fn a_focused_run_is_red_when_the_red_job_fails_for_the_changes_reason() {
    use serde_json::json;
    let g = judged_gh(
        focus_script(
            "in_progress",
            json!([
                {"id": 2, "name": "star tests", "status": "completed", "conclusion": "failure",
                 "steps": [{"name": "t", "conclusion": "failure"}]}]),
            vec![json!({"method": "GET", "url": "/actions/jobs/2/logs",
                "response": ok(json!("FAILED test_paint: but was: <[painter.testpaint]>"))})],
        ),
        false,
    );
    let FocusVerdict::Red(jobs) = focus(&g) else {
        panic!("not red");
    };
    assert_eq!(jobs[0].job, "star tests");
    assert_eq!(jobs[0].infra, None);
}

#[test]
fn a_cancelled_skipped_or_missing_red_job_is_not_verified_and_never_a_red() {
    use serde_json::json;
    // Judging logs is off: a cancelled job is infrastructure all the same.
    for (conclusion, why) in [
        ("cancelled", "never got a runner"),
        ("timed_out", "timed out"),
        ("startup_failure", "failed to start"),
        ("skipped", "skipped"),
    ] {
        let g = judged_gh(
            focus_script(
                "in_progress",
                json!([{"id": 2, "name": "star tests", "status": "completed", "conclusion": conclusion}]),
                vec![],
            ),
            false,
        );
        let FocusVerdict::NotVerified(jobs) = focus(&g) else {
            panic!("{conclusion}: not 'not verified'");
        };
        assert_eq!(jobs[0].infra.as_deref(), Some(why), "{conclusion}");
    }
    // The run is over and the job was never listed: it never ran.
    let g = judged_gh(
        focus_script(
            "completed",
            json!([{"id": 1, "name": "lint", "status": "completed", "conclusion": "success"}]),
            vec![],
        ),
        false,
    );
    let FocusVerdict::NotVerified(jobs) = focus(&g) else {
        panic!("not 'not verified'");
    };
    assert_eq!(jobs[0].infra.as_deref(), Some("never ran"));
}

#[test]
fn a_run_that_failed_to_start_is_infrastructure_though_it_lists_no_job() {
    use serde_json::json;
    let g = judged_gh(
        json!([
            {"method": "GET", "url": "/actions/runs?head_sha=sha1", "response": ok(json!({
                "workflow_runs": [{"id": 5, "name": "pr-gate", "status": "completed",
                    "conclusion": "startup_failure"}]}))},
            {"method": "GET", "url": "/actions/runs/5/jobs", "response": ok(json!({"jobs": []}))}]),
        false,
    );
    let jobs = jobs_of(g.gh.status("sha1").unwrap());
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].infra.as_deref(), Some("failed to start"));
}

#[test]
fn a_cancelled_job_is_infrastructure_even_when_logs_are_not_judged() {
    let g = judged_gh(red_script(&[(11, "macOS", "cancelled")], vec![]), false);
    let jobs = jobs_of(g.gh.status("sha1").unwrap());
    assert!(jobs[0].infra.is_some());
    // A failure is still the change's unless its log is judged.
    let g = judged_gh(
        red_script(
            &[(11, "Linux", "failure")],
            vec![(11, ok(serde_json::json!("Runner lost communication")))],
        ),
        false,
    );
    let jobs = jobs_of(g.gh.status("sha1").unwrap());
    assert_eq!(jobs[0].infra, None);
}

// ---- creating a repository ---------------------------------------------------------------

const TOKEN: &str = "ghp_recorded_test_token";

fn account(script: &str) -> (GitHub, Arc<Recorded>, tempfile::TempDir) {
    let d = tempfile::tempdir().unwrap();
    let tok = d.path().join("token");
    std::fs::write(&tok, format!("{TOKEN}\n")).unwrap();
    let http = Arc::new(Recorded::from_json(script).unwrap());
    let gh = GitHub::for_account(http.clone(), "https://api.github.com", TokenRef::File(tok));
    (gh, http, d)
}

fn user(login: &str) -> String {
    format!(
        r#"{{"method":"GET","url":"/user","response":{{"status":200,"headers":{{"X-OAuth-Scopes":"repo, read:org"}},"body":{{"login":"{login}"}}}}}}"#
    )
}

fn new_repo(owner: Option<&str>) -> NewRepo {
    NewRepo {
        owner: owner.map(String::from),
        name: "widget".into(),
        private: true,
        description: "d".into(),
    }
}

const CREATED: &str = r#"{"clone_url":"https://github.com/me/widget.git","ssh_url":"git@github.com:me/widget.git","html_url":"https://github.com/me/widget","default_branch":"main"}"#;

#[test]
fn create_repo_returns_the_urls_under_the_tokens_own_account() {
    let (g, http, _d) = account(&format!(
        "[{},{{\"method\":\"POST\",\"url\":\"/user/repos\",\"response\":{{\"status\":201,\"body\":{CREATED}}}}}]",
        user("me")
    ));
    let c = g.create_repo(&new_repo(None)).unwrap();
    assert_eq!(c.clone_url, "https://github.com/me/widget.git");
    assert_eq!(c.ssh_url, "git@github.com:me/widget.git");
    assert_eq!(c.web_url, "https://github.com/me/widget");
    assert_eq!(c.default_branch, "main");
    let sent = http.requests();
    let body = sent[1].body.clone().unwrap();
    assert!(body.contains("\"auto_init\":false"), "{body}");
    assert!(http.unused().is_empty());
}

#[test]
fn create_repo_uses_the_org_path_when_the_owner_differs() {
    let (g, http, _d) = account(&format!(
        "[{},{{\"method\":\"POST\",\"url\":\"/orgs/acme/repos\",\"response\":{{\"status\":201,\"body\":{CREATED}}}}}]",
        user("me")
    ));
    g.create_repo(&new_repo(Some("acme"))).unwrap();
    assert!(http.unused().is_empty());
    // The owner naming oneself is the user path.
    let (g, http, _d) = account(&format!(
        "[{},{{\"method\":\"POST\",\"url\":\"/user/repos\",\"response\":{{\"status\":201,\"body\":{CREATED}}}}}]",
        user("me")
    ));
    g.create_repo(&new_repo(Some("me"))).unwrap();
    assert!(http.unused().is_empty());
}

#[test]
fn create_repo_says_what_to_do_when_the_name_exists() {
    let (g, _h, _d) = account(&format!(
        "[{},{{\"method\":\"POST\",\"url\":\"/user/repos\",\"response\":{{\"status\":422,\"body\":{{\"message\":\"Repository creation failed.\",\"errors\":[{{\"message\":\"name already exists on this account\"}}]}}}}}}]",
        user("me")
    ));
    let e = g.create_repo(&new_repo(None)).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Invalid);
    assert!(
        e.detail.contains("me/widget already exists on GitHub"),
        "{e}"
    );
    assert!(e.detail.contains("Add Project"), "{e}");
}

#[test]
fn create_repo_classifies_auth_and_rate_limits_and_never_leaks_the_token() {
    let (g, _h, _d) = account(
        r#"[{"method":"GET","url":"/user","response":{"status":401,"body":{"message":"Bad credentials"}}}]"#,
    );
    let e = g.create_repo(&new_repo(None)).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Auth);
    assert!(!e.detail.contains(TOKEN));
    let (g, _h, _d) = account(&format!(
        "[{},{{\"method\":\"POST\",\"url\":\"/user/repos\",\"response\":{{\"status\":403,\"headers\":{{\"Retry-After\":\"30\"}},\"body\":{{\"message\":\"secondary rate limit\"}}}}}}]",
        user("me")
    ));
    let e = g.create_repo(&new_repo(None)).unwrap_err();
    assert_eq!(
        e.kind,
        ErrorKind::RateLimited {
            retry_after_s: Some(30)
        }
    );
    assert!(!e.detail.contains(TOKEN));
}

#[test]
fn create_repo_whoami_reads_scopes_when_the_header_is_there() {
    let (g, _h, _d) = account(&format!("[{}]", user("me")));
    let a = g.whoami().unwrap();
    assert_eq!(a.login, "me");
    assert_eq!(
        a.scopes,
        Some(vec!["repo".to_string(), "read:org".to_string()])
    );
    let (g, _h, _d) = account(
        r#"[{"method":"GET","url":"/user","response":{"status":200,"body":{"login":"me"}}}]"#,
    );
    assert_eq!(g.whoami().unwrap().scopes, None);
}

#[test]
fn create_repo_on_the_fake_host_makes_a_bare_repository() {
    let d = tempfile::tempdir().unwrap();
    let h = FakeHost {
        dir: d.path().join("state"),
        remote: d.path().join("remote.git"),
        checks_cmd: None,
        require_approval: false,
        merge_queue: false,
    };
    let c = h.create_repo(&new_repo(None)).unwrap();
    assert!(Path::new(&c.clone_url).join("HEAD").exists());
    assert_eq!(
        h.create_repo(&new_repo(None)).unwrap_err().kind,
        ErrorKind::Invalid
    );
}

#[test]
fn merge_pr_sends_the_sha_to_merge() {
    let g = gh("merge_sha.json");
    g.gh.merge_pr(7, "abc123").unwrap();
    let reqs = g.http.requests();
    let body = reqs
        .iter()
        .find(|r| r.url.ends_with("/pulls/7/merge"))
        .and_then(|r| r.body.clone())
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["sha"], "abc123");
    assert_eq!(v["merge_method"], "merge");
}

#[test]
fn the_fake_host_refuses_to_merge_a_stale_sha() {
    let (_d, bare, root) = fake_world();
    let host = FakeHost {
        dir: root.join("state"),
        remote: bare,
        checks_cmd: None,
        require_approval: false,
        merge_queue: false,
    };
    let pr = host.open_pr("develop", "feature", "t", "b").unwrap();
    let head = host.pr_status(pr.number).unwrap().head;
    let e = host.merge_pr(pr.number, "0000").unwrap_err();
    assert_eq!(e.kind, ErrorKind::Invalid);
    assert_eq!(host.pr_status(pr.number).unwrap().state, PrState::Open);
    host.merge_pr(pr.number, &head).unwrap();
    assert_eq!(host.pr_status(pr.number).unwrap().state, PrState::Merged);
}

// ---- the verdict a landing waits on (#2392) -------------------------------------------------

const CI_REF: &str = "mason/ci/x-b1";

fn rule(workflow: Option<&str>, required: &[&str]) -> CiRule {
    CiRule {
        workflow: workflow.map(String::from),
        required: required.iter().map(|s| s.to_string()).collect(),
    }
}

fn verdict(script: &str, floor: u64, r: &CiRule) -> CiVerdict {
    let g = gh(script);
    g.gh.verdict("aaa111", CI_REF, floor, r).unwrap()
}

#[test]
fn a_fast_unrelated_workflow_is_not_the_configured_one_and_the_verdict_waits() {
    assert_eq!(
        verdict("verdict_unrelated_only.json", 0, &rule(Some("ci.yml"), &[])),
        CiVerdict::State(CiState::Pending)
    );
}

#[test]
fn a_configured_workflow_whose_jobs_all_skipped_verified_nothing() {
    let v = verdict("verdict_all_skipped.json", 0, &rule(Some("ci.yml"), &[]));
    assert!(matches!(v, CiVerdict::NotVerified(w) if w.contains("none of its jobs passed")));
}

#[test]
fn runs_on_another_branch_or_below_the_floor_are_ignored() {
    // The run on `main` would be green, the one below the floor red: neither is read.
    assert_eq!(
        verdict("verdict_ignored_runs.json", 10, &rule(Some("ci.yml"), &[])),
        CiVerdict::State(CiState::Pending)
    );
}

#[test]
fn the_configured_workflow_with_a_passed_job_and_its_required_job_is_green() {
    assert_eq!(
        verdict(
            "verdict_green.json",
            0,
            &rule(Some("ci.yml"), &["CI/build", "ci.yml/build"])
        ),
        CiVerdict::State(CiState::Green)
    );
}

#[test]
fn a_required_job_that_is_not_listed_yet_is_pending() {
    assert_eq!(
        verdict(
            "verdict_required_missing.json",
            0,
            &rule(Some("ci.yml"), &["CI/build", "CI/test"])
        ),
        CiVerdict::State(CiState::Pending)
    );
}

#[test]
fn a_failed_run_on_the_second_page_of_runs_is_red() {
    let v = verdict("verdict_two_pages.json", 0, &rule(Some("ci.yml"), &[]));
    assert!(matches!(v, CiVerdict::State(CiState::Red { .. })), "{v:?}");
}

#[test]
fn the_31st_check_run_of_a_pull_request_is_read_and_red() {
    let g = gh("pr_31_checks.json");
    let st = g.gh.pr_status(9).unwrap();
    assert_eq!(st.checks, Checks::Red);
    assert_eq!(st.failed, vec!["c30".to_string()]);
    assert!(g.http.unused().is_empty(), "{:?}", g.http.unused());
}

#[test]
fn a_failed_commit_status_makes_green_checks_red() {
    let g = gh("pr_status_failure.json");
    let st = g.gh.pr_status(9).unwrap();
    assert_eq!(st.checks, Checks::Red);
    assert_eq!(st.failed, vec!["ci/outside".to_string()]);
}

#[test]
fn a_required_status_context_that_has_not_reported_is_pending_and_a_success_is_green() {
    let mut g = gh("pr_required_missing.json");
    g.gh.required_checks = vec!["ci/outside".into()];
    assert_eq!(g.gh.pr_status(9).unwrap().checks, Checks::Pending);
    let mut g = gh("pr_required_present.json");
    g.gh.required_checks = vec!["ci/outside".into()];
    assert_eq!(g.gh.pr_status(9).unwrap().checks, Checks::Green);
}

#[test]
fn a_pull_request_whose_checks_all_skipped_is_not_green() {
    let g = gh("pr_all_skipped.json");
    assert_eq!(g.gh.pr_status(9).unwrap().checks, Checks::Pending);
}

#[test]
fn doctor_warns_when_the_ci_names_no_workflow_and_no_required_job() {
    let d = tempfile::tempdir().unwrap();
    let mut g = gh("ci_pending.json");
    assert!(g
        .gh
        .doctor(d.path())
        .iter()
        .any(|p| p.0.contains("required")));
    g.gh.required = vec!["CI/build".into()];
    assert!(!g
        .gh
        .doctor(d.path())
        .iter()
        .any(|p| p.0.contains("required")));
}

#[test]
fn commit_runs_lists_every_run_of_a_sha() {
    let g = gh("commit_runs.json");
    let runs = g.gh.commit_runs("abc").unwrap();
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[0].workflow, "CI");
    assert_eq!(runs[0].conclusion.as_deref(), Some("success"));
    assert_eq!(runs[1].event, "workflow_dispatch");
    assert_eq!(runs[1].conclusion, None);
    assert_eq!(runs[1].status, "in_progress");
}

// ---- a verdict that waits although every run is over (#2611) ------------------------------------

fn held(script: &str, floor: u64, r: &CiRule) -> (CiVerdict, Option<CiHeld>) {
    let g = gh(script);
    g.gh.verdict_held("aaa111", CI_REF, floor, r).unwrap()
}

#[test]
fn a_verdict_held_by_a_missing_workflow_says_why() {
    let (v, h) = held("verdict_unrelated_only.json", 0, &rule(Some("ci.yml"), &[]));
    assert_eq!(v, CiVerdict::State(CiState::Pending));
    let h = h.expect("every run is over, so the wait is reported");
    assert!(h.why.contains("ci.yml"), "{}", h.why);
    assert!(!h.run.is_empty() && !h.conclusion.is_empty());
}

#[test]
fn a_verdict_held_by_a_missing_required_job_names_the_job() {
    let (v, h) = held(
        "verdict_required_missing.json",
        0,
        &rule(Some("ci.yml"), &["CI/build", "CI/test"]),
    );
    assert_eq!(v, CiVerdict::State(CiState::Pending));
    let h = h.unwrap();
    assert_eq!(h.run, "8");
    assert_eq!(h.conclusion, "success");
    assert!(h.why.contains("CI/test"), "{}", h.why);
}

#[test]
fn runs_that_are_all_below_the_floor_are_a_held_verdict() {
    let (v, h) = held("verdict_ignored_runs.json", 10, &rule(Some("ci.yml"), &[]));
    assert_eq!(v, CiVerdict::State(CiState::Pending));
    // Whatever the ref's runs are, a held answer never changes the verdict.
    if let Some(h) = h {
        assert!(h.why.contains("floor"), "{}", h.why);
    }
}

#[test]
fn a_green_verdict_is_not_held() {
    let (v, h) = held(
        "verdict_green.json",
        0,
        &rule(Some("ci.yml"), &["CI/build", "ci.yml/build"]),
    );
    assert_eq!(v, CiVerdict::State(CiState::Green));
    assert_eq!(h, None);
}

#[test]
fn the_jobs_of_runs_that_are_all_over_are_listed_as_finished() {
    use serde_json::json;
    let g = judged_gh(
        json!([
            {"method": "GET", "url": "/actions/runs?head_sha=sha1&per_page=20", "response": ok(json!({"workflow_runs": [
                {"id": 5, "name": "CI", "status": "completed", "conclusion": "success"}]}))},
            {"method": "GET", "url": "/actions/runs/5/jobs?filter=latest&per_page=100", "response": ok(json!({"jobs": [
                {"id": 51, "name": "lint", "status": "completed", "conclusion": "success"},
                {"id": 54, "name": "build", "status": "completed", "conclusion": "success"}]}))},
        ]),
        true,
    );
    let (state, detail) = g.gh.status_detail("sha1").unwrap();
    assert_eq!(state, CiState::Green);
    assert_eq!(detail.len(), 1);
    assert_eq!(detail[0].jobs.succeeded, 2);
    assert_eq!(detail[0].jobs.running + detail[0].jobs.queued, 0);
}

#[test]
fn post_commit_status_posts_the_context_and_state_on_the_sha() {
    let g = gh("post_status.json");
    g.gh.post_commit_status(
        "abc123",
        "mason/lint",
        "success",
        "the batch's lint tier ran clean",
    )
    .unwrap();
    let reqs = g.http.requests();
    let posts: Vec<_> = reqs
        .iter()
        .filter(|r| r.url.ends_with("/statuses/abc123"))
        .collect();
    assert_eq!(posts.len(), 1);
    let v: serde_json::Value = serde_json::from_str(posts[0].body.as_deref().unwrap()).unwrap();
    assert_eq!(v["context"], "mason/lint");
    assert_eq!(v["state"], "success");
    assert_eq!(v["description"], "the batch's lint tier ran clean");
    // A token without the scope is told what to grant.
    let e =
        g.gh.post_commit_status("def456", "mason/lint", "success", "x")
            .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Auth);
    assert!(e.detail.contains("repo:status"), "{}", e.detail);
}

/// A `GitHub` of `o/r` with a token of its own text, over recorded answers.
fn made(http: &Arc<Recorded>, dir: &std::path::Path, token: &str, kept: &Kept) -> GitHub {
    let tok = dir.join(token);
    std::fs::write(&tok, token).unwrap();
    let api = "https://api.github.com";
    GitHub::new(http.clone(), api, "o/r", TokenRef::File(tok)).with_kept(kept)
}

#[test]
fn the_tokens_account_is_asked_once_for_all_the_githubs_that_share_what_was_kept() {
    let d = tempfile::tempdir().unwrap();
    let answer = |login: &str| serde_json::json!({"url": "/user", "response": {"status": 200, "body": {"login": login}}});
    let script = serde_json::json!([answer("me"), answer("other")]).to_string();
    let http = Arc::new(Recorded::from_json(&script).unwrap());
    let kept = Kept::default();
    for _ in 0..3 {
        let g = made(&http, d.path(), "tok-a", &kept);
        assert_eq!(g.own_login().as_deref(), Some("me"));
    }
    assert_eq!(http.requests().len(), 1);
    // Another token is another account.
    let g = made(&http, d.path(), "tok-b", &kept);
    assert_eq!(g.own_login().as_deref(), Some("other"));
    assert_eq!(http.requests().len(), 2);
}

#[test]
fn releases_are_asked_again_with_their_etag_and_a_304_gives_the_last_answer() {
    let d = tempfile::tempdir().unwrap();
    let page = |tag: &str, etag: &str| {
        serde_json::json!({"url": "/releases?", "response": {
            "status": 200, "headers": {"ETag": etag}, "body": [{"tag_name": tag}]}})
    };
    let same = serde_json::json!({"url": "/releases?", "response": {"status": 304}});
    let script = serde_json::json!([page("v1", "e1"), same, page("v2", "e2")]).to_string();
    let http = Arc::new(Recorded::from_json(&script).unwrap());
    let kept = Kept::default();
    let tags: Vec<String> = (0..3)
        .map(|_| {
            let r = made(&http, d.path(), "tok", &kept).releases().unwrap();
            r[0]["tag_name"].as_str().unwrap().to_string()
        })
        .collect();
    assert_eq!(tags, ["v1", "v1", "v2"]);
    let sent: Vec<Option<String>> = http
        .requests()
        .into_iter()
        .map(|r| {
            let h = r.headers.into_iter();
            h.into_iter()
                .find(|(k, _)| k == "If-None-Match")
                .map(|(_, v)| v)
        })
        .collect();
    assert_eq!(sent, [None, Some("e1".into()), Some("e1".into())]);
}

#[test]
fn the_accounts_issues_name_their_repository_and_an_unreadable_one_is_an_error() {
    let d = tempfile::tempdir().unwrap();
    let issue = serde_json::json!({"number": 7, "updated_at": "2026-12-29T06:29:27Z",
        "repository": {"full_name": "o/r"}});
    let script = serde_json::json!([
        {"url": "/issues?filter=all&state=all&sort=updated", "response": {
            "status": 200, "headers": {"ETag": "e"}, "body": [issue]}},
        {"url": "/issues?", "response": {"status": 304}},
        {"url": "/issues?", "response": {"status": 200, "body": [{"number": 7}]}},
    ])
    .to_string();
    let http = Arc::new(Recorded::from_json(&script).unwrap());
    let g = made(&http, d.path(), "tok", &Kept::default());
    let (marks, etag) = g.account_issues(None).unwrap().unwrap();
    assert_eq!((marks[0].repo.as_str(), marks[0].number), ("o/r", 7));
    assert_eq!(etag.as_deref(), Some("e"));
    assert_eq!(g.account_issues(Some("e")).unwrap(), None);
    assert!(g.account_issues(None).is_err());
}
