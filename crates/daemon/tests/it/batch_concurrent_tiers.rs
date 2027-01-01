// SPDX-License-Identifier: GPL-3.0-or-later

//! The suites of one landing round that run off this Mac go out side by side, not one after
//! another. The fake GitHub accepts connections and never answers, so the first suite stays out
//! for good: were the round serial, the second suite would never be started. No duration is
//! asserted; the test waits until both runs have written their hold records.
//!
//! A batch's exit scripts go to a free node beside its cargo tests (decision 4723). The node is a
//! second daemon on this machine behind the real TLS and job routes, or the fake that takes no
//! job. Each suite writes what it saw to a file, and the cargo suite waits while a gate file is
//! there. What is not run: a node on another machine.

use crate::batch_suite_home::{serve_node, Starts};
use crate::support;
use mason_daemon::node_serve::{router, PeerFp};
use mason_daemon::{lan, node_serve, place};
use serde_json::json;
use std::path::Path;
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

const TIERS: &str =
    "window = \"1s\"\n[[tier]]\nname = \"batch\"\nsuites = [\"cargo-workspace\", \"exit-scripts\"]\n";

const BESIDE: &str = r#"schema = 1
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

[impact]
"a/**" = ["cargo-workspace", "exit-scripts"]

[suite.cargo-workspace]
command = "sh cargo.sh"
parser = "tap"
min_tests = 1
level = "unit"

[suite.exit-scripts]
command = "sh run-changed-exit-scripts.sh"
parser = "tap"
min_tests = 1
level = "unit"
"#;

/// A landing world whose two suites write to `marks`: `cargo` gets `start` and `end`, and `exit`
/// one line per run, saying whether the cargo run had ended and what names it was given. The
/// exit script is red in a tree that holds `red.exit`.
fn beside_world(marks: &Path) -> W {
    std::env::set_var("MASON_NODE_POLL_MS", "10");
    let m = marks.display();
    let cargo = format!(
        "echo start >> '{m}/cargo'\ni=0\nwhile [ -e '{m}/gate' ] && [ $i -lt 1500 ]; do sleep 0.2; i=$((i+1)); done\n\
         echo end >> '{m}/cargo'\necho 1..1\necho 'ok 1 - unit::a'\n"
    );
    let exit = format!(
        "ended=$(grep -c end '{m}/cargo' 2>/dev/null)\n\
         names=$([ -n \"$MASON_CARGO_RUN_LOG\" ] && tr '\\n' ' ' < \"$MASON_CARGO_RUN_LOG\")\n\
         echo \"ended=${{ended:-0}} names=$names\" >> '{m}/exit'\necho 1..1\n\
         if [ -n \"$(find . -name red.exit -not -path './.git/*')\" ]; then echo 'not ok 1 - s1'; exit 1; fi\n\
         echo 'ok 1 - s1'\n"
    );
    let nodes = |s: &support::Scratch| {
        std::fs::write(
            s.config_dir.join("daemon.toml"),
            "[nodes]\nenabled = true\n",
        )
        .unwrap();
        String::new()
    };
    let w = world_with(
        TIERS,
        &nodes,
        &[
            (".mason/mason.toml", BESIDE),
            ("cargo.sh", &cargo),
            ("run-changed-exit-scripts.sh", &exit),
        ],
    );
    place::set_global(&w.d, place::Mode::FavorLocal, "test").unwrap();
    w
}

/// A second daemon paired with `w`'s as the node `marmot`: it runs the jobs it is sent.
fn real_node(w: &W, rt: &tokio::runtime::Runtime) -> (support::Scratch, tempfile::TempDir) {
    let s = support::Scratch::new("true", support::happy_script());
    let node = s.start_with(|c| {
        c.node_memory = Some(mason_daemon::node_mem::Memory {
            pressure: Some(mason_daemon::node_mem::NORMAL_PRESSURE),
            swap_used_mb: Some(0),
        });
    });
    let coordinator = "f".repeat(64);
    node.node
        .add_coordinator(&coordinator, "coord", 1, None)
        .expect("the coordinator is paired");
    node_serve::set_switch(&node, true, "test").unwrap();
    let dir = tempfile::tempdir().unwrap();
    let identity = lan::load_or_create_identity(dir.path()).unwrap();
    let fp = lan::sha256_hex(&identity.0);
    let acceptor =
        tokio_rustls::TlsAcceptor::from(node_serve::server_config(identity.0, identity.1).unwrap());
    let app = router(node).layer(axum::Extension(PeerFp(coordinator)));
    let port = rt.block_on(async {
        let l = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(node_serve::serve(l, acceptor, app));
        port
    });
    w.d.nodes.seed_at(
        "n1",
        "marmot",
        port,
        &fp,
        json!({
            "accepting": true,
            "jobs": {"max": 8, "running": 0},
            "toolchains": {"rust": ["1.96.0"], "xcode": []},
            "needs": {},
        }),
    );
    w.d.broker
        .set_pool_units(&mason_daemon::nodes::resource("n1"), 8);
    (s, dir)
}

fn lines(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

fn batch_note(w: &W) -> String {
    let rows = w.d.store.batches(Some("scratch"), 10).unwrap();
    rows.into_iter()
        .map(|b| b.note)
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn a_free_node_runs_the_exit_suite_while_the_cargo_suite_is_still_running() {
    let marks = tempfile::tempdir().unwrap();
    let m = marks.path();
    std::fs::write(m.join("gate"), "").unwrap();
    let w = beside_world(m);
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _node = real_node(&w, &rt);
    let _t = w.task("beside", &[("a/c.txt", "1")]);
    wait_for("the exit suite to run on the node", 180, || {
        !lines(&m.join("exit")).is_empty()
    });
    // The cargo suite is held at its gate, and the node's run had no names from it.
    assert_eq!(lines(&m.join("exit")), ["ended=0 names="]);
    std::fs::remove_file(m.join("gate")).unwrap();
    wait_for("the batch to land", 180, || w.on_main("a/c.txt"));
    assert_eq!(lines(&m.join("exit")).len(), 1);
    // The note is whole once the batch has ended, which is after the push.
    wait_for("the batch's note to say where the scripts ran", 180, || {
        let note = batch_note(&w);
        note.contains("sent to node marmot") && note.contains("no script was answered")
    });
}

#[test]
fn a_red_exit_suite_on_a_node_holds_the_batch_though_the_cargo_suite_is_green() {
    let marks = tempfile::tempdir().unwrap();
    let m = marks.path();
    let w = beside_world(m);
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _node = real_node(&w, &rt);
    let t = w.task("red", &[("a/red.exit", "1")]);
    wait_for("the task to be sent back", 180, || w.sent_back(t).is_some());
    assert!(!w.on_main("a/red.exit"));
    assert!(lines(&m.join("cargo")).contains(&"end".to_string()));
    let why = w.sent_back(t).unwrap();
    assert!(why.contains("exit-scripts"), "{why}");
    // The red is the node's own. The note is whole once the batch has ended, after the send-back.
    wait_for("the batch's note to say where the scripts ran", 180, || {
        batch_note(&w).contains("sent to node marmot")
    });
    let rows = mason_daemon::batch_suite::read(&w.d.store, 1);
    assert!(
        rows.iter()
            .any(|r| r.suite == "exit-scripts" && r.runner == "marmot" && r.result == "red"),
        "{rows:?}"
    );
}

#[test]
fn with_no_node_free_the_exit_suite_follows_the_cargo_suite_and_reads_its_names() {
    let marks = tempfile::tempdir().unwrap();
    let m = marks.path();
    let w = beside_world(m);
    let _t = w.task("serial", &[("a/c.txt", "1")]);
    wait_for("the batch to land", 180, || w.on_main("a/c.txt"));
    assert_eq!(
        lines(&m.join("exit")),
        ["ended=1 names=test unit::a ... ok "]
    );
}

#[test]
fn a_node_that_gives_nothing_gets_a_second_run_here_and_the_batch_one_verdict() {
    let marks = tempfile::tempdir().unwrap();
    let m = marks.path();
    std::fs::write(m.join("gate"), "").unwrap();
    let w = beside_world(m);
    let rt = tokio::runtime::Runtime::new().unwrap();
    let starts = Starts::default();
    let _dir = serve_node(&w.d, &rt, "n1", "marmot", &starts);
    let _t = w.task("lost", &[("a/c.txt", "1")]);
    // The node is asked while the cargo suite is held at its gate.
    wait_for("the node to be asked", 180, || {
        !starts.lock().unwrap().is_empty()
    });
    assert!(!lines(&m.join("cargo")).contains(&"end".to_string()));
    std::fs::remove_file(m.join("gate")).unwrap();
    wait_for("the batch to land", 180, || w.on_main("a/c.txt"));
    assert_eq!(
        lines(&m.join("exit")),
        ["ended=1 names=test unit::a ... ok "]
    );
    wait_for("the batch's note to say the node gave nothing", 180, || {
        batch_note(&w).contains("node marmot gave no result")
    });
}
