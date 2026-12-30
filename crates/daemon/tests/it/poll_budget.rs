// SPDX-License-Identifier: GPL-3.0-or-later

//! An idle daemon's pollers stay under the git and HTTP budgets (task 3298). The passes are
//! driven by count, not by time, and the spawns are counted per call site
//! (`mason_landing::git::spawns_per_minute`, `mason_adapter_api::http::calls_per_minute`).
//! GitHub requests are all sent from one line of the adapter, so HTTP is counted for every caller
//! together, against a fake GitHub on loopback.
//! The counters are process-wide. Tests such as outside_push_post_land exercise the same
//! sites, so run the measurement alone in a fresh copy of this test binary.

use crate::support;
use serde_json::json;
use std::time::Duration;
use support::*;

/// The pollers: the outside-push watch, the CI watch's base read, the release config read.
const POLLERS: [&str; 3] = ["outside_push.rs", "ci_watch.rs", "tip_cache.rs"];

fn git_by_pollers() -> usize {
    mason_landing::git::spawns_per_minute()
        .into_iter()
        .filter(|(at, _)| POLLERS.iter().any(|p| at.contains(p)))
        .map(|(_, n)| n)
        .sum()
}

/// The caller name this test's own passes run under, apart from the daemon's other loops.
const CALLER: &str = "idle-passes";

/// The HTTP requests of the last minute by the passes here that cost something.
fn charged_by_passes() -> usize {
    mason_adapter_api::http::charged_per_minute()
        .into_iter()
        .filter(|(who, _)| who == CALLER)
        .map(|(_, n)| n)
        .sum()
}

/// What the fake GitHub was asked, one `METHOD target` each.
fn asked(dir: &std::path::Path) -> Vec<String> {
    let log = std::fs::read_to_string(dir.join("requests.log")).unwrap_or_default();
    log.lines().map(String::from).collect()
}

/// Ends the fake GitHub with the test.
struct Fake(std::process::Child);

impl Drop for Fake {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn fake_github(dir: &std::path::Path) -> (Fake, u16) {
    std::fs::write(dir.join("token"), "ghp_poll_budget_token\n").unwrap();
    std::fs::write(dir.join("issues.json"), "[]").unwrap();
    std::fs::write(dir.join("user.json"), r#"{"login":"owner"}"#).unwrap();
    std::fs::write(dir.join("account-issues.json"), "[]").unwrap();
    let port_file = dir.join("port");
    let child = std::process::Command::new(bin("mason-adapters", "fake-github"))
        .arg(dir)
        .arg(&port_file)
        .spawn()
        .unwrap();
    let fake = Fake(child);
    let port = || std::fs::read_to_string(&port_file).ok()?.parse().ok();
    wait_for("fake-github to listen", 60, || port().is_some());
    let port = port().unwrap();
    (fake, port)
}

#[test]
fn an_idle_daemon_stays_under_the_git_and_http_budgets() {
    const TEST: &str = "poll_budget::an_idle_daemon_stays_under_the_git_and_http_budgets";
    const DONE: &str = "idle poll budget assertions passed";
    // Match the entire argument list so extra test filters cannot admit siblings.
    // A direct invocation with these arguments is already isolated.
    let child_args = ["--exact", TEST, "--nocapture"];
    if !std::env::args_os().skip(1).eq(child_args) {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(child_args)
            .output()
            .expect("run isolated poll budget test");
        // Libtest also exits successfully when the filter matches no tests.
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success() && stderr.lines().any(|line| line == DONE),
            "isolated {TEST} did not complete ({})\nstdout:\n{}\nstderr:\n{stderr}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
        );
        return;
    }

    let s = Scratch::new("true", json!({"steps": {}}));
    let gh = tempfile::tempdir().unwrap();
    let (_fake, port) = fake_github(gh.path());
    const PROJECTS: usize = 3;
    // Its own poll thread looks once at the start and not again while this runs: the passes
    // below are the polls.
    const INTERVAL_S: u64 = 600;
    let tracker = |repo: &str| {
        format!(
            "[tracker]\nkind = \"github\"\napi = \"http://127.0.0.1:{port}\"\nrepo = \"{repo}\"\n\
             token = \"file:{}\"\ninterval_s = {INTERVAL_S}\n",
            gh.path().join("token").display()
        )
    };
    s.write_project("scratch", "true", &tracker("o/r1"));
    s.write_project("second", "true", &tracker("o/r2"));
    s.write_project("third", "true", &tracker("o/r3"));
    let d = s.start_with(|c| {
        c.reload_interval = Duration::from_secs(3600);
        c.fetch_interval = Duration::from_secs(3600);
    });
    const PASSES: usize = 20;
    // The first pass may read the tip and fetch once.
    mason_daemon::outside_push::pass_at(&d, 1);
    mason_daemon::attention::alert_pass(&d);
    let git0 = git_by_pollers();
    wait_for("each project's first poll", 60, || {
        d.projects()
            .keys()
            .all(|p| d.tracker_record(*p).is_some_and(|r| r.error.is_none()))
    });
    let _caller = mason_adapter_api::github_budget::as_caller(CALLER);
    let asked0 = asked(gh.path()).len();
    for i in 0..PASSES {
        // Every project's poll is due, and the shared look at the account's issues is too old.
        mason_daemon::tracker::poll_due(&d, 10_000 + i as u64 * INTERVAL_S / 2);
        mason_daemon::outside_push::pass_at(&d, 2 + i as u64);
        mason_daemon::attention::alert_pass(&d);
    }
    let git = git_by_pollers().saturating_sub(git0);
    let charged = charged_by_passes();
    let http = asked(gh.path()).split_off(asked0);
    // Budgets are per minute; a pass is at most a minute apart, so per pass the allowance is the
    // budget. An idle pass reads ref files only: far below it.
    assert!(
        git <= PASSES * mason_daemon::repo_state::DEFAULT_SPAWN_BUDGET,
        "git by pollers: {git} over {PASSES} passes"
    );
    assert!(
        charged <= PASSES * mason_daemon::repo_state::DEFAULT_HTTP_BUDGET,
        "http by pollers: {charged} charged over {PASSES} passes"
    );
    // The stricter fact behind it: with the base where it was, a pass starts no git of its own.
    assert_eq!(git, 0, "the pollers started git on idle passes");
    // Nothing changed on GitHub, so nothing is charged, and nobody asks again whose token it is.
    assert_eq!(charged, 0, "{http:?}");
    // One look at the account's issues a pass; each project's own listing only now and then.
    let shared = http
        .iter()
        .filter(|l| l.starts_with("GET /issues?"))
        .count();
    assert_eq!(shared, PASSES, "{http:?}");
    assert!(http.len() < PASSES * PROJECTS, "{http:?}");
    eprintln!("\n{DONE}");
}
