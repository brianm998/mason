// SPDX-License-Identifier: GPL-3.0-or-later

//! The suites of one landing round that run off this Mac go out side by side, not one after
//! another. The fake GitHub accepts connections and never answers, so the first suite stays out
//! for good: were the round serial, the second suite would never be started. No duration is
//! asserted; the test waits until both runs have written their hold records.

use crate::support;
use support::lw::*;
use support::wait_for;

const WORKFLOW: &str = "name: mason-run\non:\n  workflow_dispatch:\n";

/// Two suites, both placed off this machine, each impacted by its own path.
const DEFINITION: &str = r#"schema = 1
start = "develop"

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
suites = ["first", "second"]
next = "land"
on_red = "develop"
max_rounds = 3

[step.land]
type = "landing"
category = "landing"
on_red = "develop"
max_rounds = 3

[resource.gha]
count = 4

[impact]
"a/**" = ["first"]
"x/**" = ["second"]

[suite.first]
command = "sh checks.sh first"
parser = "tap"
min_tests = 1
level = "unit"

[suite.second]
command = "sh checks.sh second"
parser = "tap"
min_tests = 1
level = "unit"
"#;

#[test]
fn two_suites_placed_off_this_mac_are_both_out_while_the_first_has_no_answer() {
    let (url, _n, _server) = crate::landing::silent_github();
    std::env::set_var("MASON_BCT_TOKEN", "x");
    let extra = move |_: &support::Scratch| {
        format!(
            "[remote_runs]\nkind = \"github-actions\"\napi = \"{url}\"\nrepo = \"o/r\"\ntoken = \"env:MASON_BCT_TOKEN\"\nruns_on = \"ubuntu-latest\"\n"
        )
    };
    let tier = "window = \"1s\"\n[[tier]]\nname = \"batch\"\nsuites = [\"first\", \"second\"]\n";
    let w = world_with(
        tier,
        &extra,
        &[
            (".mason/mason.toml", DEFINITION),
            (".github/workflows/mason-run.yml", WORKFLOW),
        ],
    );
    mason_daemon::place::set_global(&w.d, mason_daemon::place::Mode::Remote, "test").unwrap();
    let _t = w.task("both", &[("a/c.txt", "1"), ("x/c.txt", "1")]);
    let dir = mason_daemon::remote::holds_dir(&w.d.cfg.hosts_dir());
    wait_for("both suites to be out on GitHub", 180, || {
        std::fs::read_dir(&dir).is_ok_and(|d| d.count() >= 2)
    });
}
