// SPDX-License-Identifier: GPL-3.0-or-later

//! An idle daemon's pollers stay under the git and HTTP budgets (task 3298). The passes are
//! driven by count, not by time, and the spawns are counted per call site
//! (`mason_landing::git::spawns_per_minute`, `mason_adapter_api::http::calls_per_minute`).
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

fn http_by_pollers() -> usize {
    mason_adapter_api::http::calls_per_minute()
        .into_iter()
        .filter(|(at, _)| POLLERS.iter().any(|p| at.contains(p)))
        .map(|(_, n)| n)
        .sum()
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
    let d = s.start_with(|c| {
        c.reload_interval = Duration::from_secs(3600);
        c.fetch_interval = Duration::from_secs(3600);
    });
    const PASSES: usize = 20;
    // The first pass may read the tip and fetch once.
    mason_daemon::outside_push::pass_at(&d, 1);
    mason_daemon::attention::alert_pass(&d);
    let git0 = git_by_pollers();
    let http0 = http_by_pollers();
    for i in 0..PASSES {
        mason_daemon::outside_push::pass_at(&d, 2 + i as u64);
        mason_daemon::attention::alert_pass(&d);
    }
    let git = git_by_pollers().saturating_sub(git0);
    let http = http_by_pollers().saturating_sub(http0);
    // Budgets are per minute; a pass is at most a minute apart, so per pass the allowance is the
    // budget. An idle pass reads ref files only: far below it.
    assert!(
        git <= PASSES * mason_daemon::repo_state::DEFAULT_SPAWN_BUDGET,
        "git by pollers: {git} over {PASSES} passes"
    );
    assert!(
        http <= PASSES * mason_daemon::repo_state::DEFAULT_HTTP_BUDGET,
        "http by pollers: {http} over {PASSES} passes"
    );
    // The stricter fact behind it: with the base where it was, a pass starts no git of its own.
    assert_eq!(git, 0, "the pollers started git on idle passes");
    assert_eq!(http, 0);
    eprintln!("\n{DONE}");
}
