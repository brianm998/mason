// SPDX-License-Identifier: GPL-3.0-or-later

//! s2537 (decision 2312): a lock file a killed git left in the integration worktree does not
//! fail every later batch of that slot, and a registration with a remote that git would read
//! as an option is refused. No timing assertions.

use crate::support;
use serde_json::json;
use support::lw::*;
use support::*;

const TOML: &str =
    "window = \"2s\"\nmax_size = 5\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";

fn world() -> W {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let definition = r#"schema = 1
start = "develop"

[step.develop]
type = "agent"
category = "developing"
next = "land"

[step.land]
type = "landing"
category = "landing"
on_red = "develop"
max_rounds = 3

[suite.integration]
command = "sh checks.sh"
rerun = "sh checks.sh {tests}"
parser = "tap"
min_tests = 1
level = "unit"
timeout = "60s"
"#;
    s.push_files(
        &[
            (".mason/mason.toml", definition),
            (".mason/landing.toml", TOML),
            ("checks.sh", "echo 1..1\necho 'ok 1 - integration'\n"),
            ("shared.txt", "base\\n"),
        ],
        "project setup",
    );
    sh(&s.repo, &["fetch", "-q", "origin"]);
    let d = s.start_with(|_| {});
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    W { s, d }
}

#[test]
fn a_stale_index_lock_in_the_integration_worktree_is_recreated_not_fatal() {
    let w = world();
    let t1 = w.task("one", &[("x/one.txt", "1")]);
    wait_for("the first to land", 240, || w.landed(t1));
    let wt = w.d.cfg.landing_dir().join("scratch-b0");
    assert!(wt.join(".git").exists());
    let lock = sh(&wt, &["rev-parse", "--absolute-git-path", "index.lock"]);
    std::fs::write(&lock, "").unwrap();
    let t2 = w.task("two", &[("x/two.txt", "2")]);
    wait_for("the second to land", 240, || w.landed(t2));
    assert!(w.sent_back(t2).is_none());
    let notes: Vec<String> =
        w.d.store
            .batches(Some("scratch"), 10)
            .unwrap()
            .into_iter()
            .map(|b| b.note)
            .collect();
    assert!(notes.iter().any(|n| n.contains("recreated")), "{notes:?}");
}

#[test]
fn a_remote_that_looks_like_an_option_is_refused() {
    let e = mason_daemon::config::parse_project(
        "p",
        "path=\"/r\"\nbase=\"main\"\ntest=\"t\"\nremote=\"--upload-pack=touch /tmp/x\"\n",
    )
    .unwrap_err();
    assert!(e.contains("--upload-pack=touch /tmp/x"), "{e}");
}
