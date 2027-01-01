// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

use crate::support::*;
use serde_json::Value;
use std::path::Path;
use std::process::Stdio;

pub(crate) fn coordinator(s: &Scratch, only: bool) {
    std::fs::write(
        s.config_dir.join("daemon.toml"),
        format!(
            "[nodes]\nenabled = true\ncoordinator_only = {only}\nstatus_every_s = 1\n\
             push_runtime = false\n[nodes.default]\nmax_jobs = 4\n\
             min_disk_free_gb = 0\nmin_other_disk_free_gb = 0\n"
        ),
    )
    .unwrap();
}

/// A loopback stand-in for a runner. It receives the real snapshot and job but runs only the
/// scratch project's scripted test. Use the built binaries in place, without copying them.
pub(crate) fn start_node(s: &Scratch) -> GroupChild {
    let data = s.root.path().join("node-data");
    let config = s.root.path().join("node-config");
    let log = std::fs::File::create(s.root.path().join("node.log")).unwrap();
    std::fs::create_dir(&config).unwrap();
    std::fs::write(
        config.join("daemon.toml"),
        "[node]\nserve = true\nport = 0\nbind = [\"127.0.0.1\"]\n",
    )
    .unwrap();
    let test_config = s.root.path().join("test-config-for-node");
    std::fs::write(
        &test_config,
        format!(
            "cpu_file={}\ndisk_file={}\n",
            s.root.path().join("cpu-for-masond").display(),
            s.root.path().join("disk-for-masond").display()
        ),
    )
    .unwrap();
    let mut cmd = s.command(env!("CARGO_BIN_EXE_masond"));
    let mut node = GroupChild::spawn(
        cmd.args([
            "--port",
            "0",
            "--heartbeat-ms",
            "100",
            "--sweep-ms",
            "3600000",
        ])
        .arg("--data-dir")
        .arg(&data)
        .arg("--config-dir")
        .arg(&config)
        .arg("--host-bin")
        .arg(bin("mason-step-host", "step-host"))
        .arg("--mcp-bin")
        .arg(bin("mason-adapters", "mason-mcp"))
        .env("MASON_NO_MDNS", "1")
        .env("MASON_NODE_ALLOW_UNSIGNED", "1")
        .env("MASON_TEST_CONFIG", &test_config)
        // The node reads the machine's memory pressure and swap; a busy machine must not make
        // it refuse the base check ("not taking work").
        .env("MASON_TEST_MEM_PRESSURE", "1")
        .env("MASON_TEST_SWAP_USED_MB", "0")
        .stdout(Stdio::null())
        .stderr(log),
    )
    .unwrap();
    let cli = bin("mason-pipeline", "mason");
    let node_cli = |args: &[&str]| {
        s.command(&cli)
            .arg("--data-dir")
            .arg(&data)
            .arg("--config-dir")
            .arg(&config)
            .args(args)
            .output()
            .unwrap()
    };
    let node_log = || std::fs::read_to_string(s.root.path().join("node.log")).unwrap_or_default();
    try_wait_for_exact("the loopback node to answer", 60, 100, || {
        assert!(node.try_wait().unwrap().is_none(), "node exited");
        node_cli(&["node", "status"]).status.success()
    })
    .unwrap_or_else(|e| panic!("{e}\nnode log:\n{}", node_log()));
    let pair = node_cli(&["node", "pair-code", "--json"]);
    assert!(pair.status.success(), "{pair:?}");
    let pair: Value = serde_json::from_slice(&pair.stdout).unwrap();
    s.mason_ok(&[
        "node",
        "add",
        "--host",
        &format!("127.0.0.1:{}", pair["port"]),
        "--fp",
        pair["fingerprint"].as_str().unwrap(),
        "--code",
        pair["code"].as_str().unwrap(),
        "--name",
        "loopback",
    ]);
    let accepted = node_cli(&["node", "accept", "on"]);
    assert!(accepted.status.success(), "{accepted:?}");
    s.mason_ok(&["node", "use", "on"]);
    let listed = || s.mason_ok(&["node", "list", "--json"]);
    try_wait_for_exact(
        "the coordinator to see the node accepting work",
        90,
        100,
        || {
            let v: Value = serde_json::from_str(&listed()).unwrap();
            v["nodes"][0]["usable"] == true
        },
    )
    .unwrap_or_else(|e| panic!("{e}\nnode list:\n{}\nnode log:\n{}", listed(), node_log()));
    node
}

fn write_project(s: &Scratch, suite: bool) {
    let mut def = format!(
        r#"
schema = 1
start = "develop"

[resource.test-suite]
count = 1

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
{}
on_red = "develop"
max_rounds = 1
next = "land"

[step.land]
type = "landing"
category = "landing"
"#,
        if suite {
            r#"suites = ["checks"]"#
        } else {
            r#"command = "sh checks.sh""#
        }
    );
    if suite {
        def.push_str(
            r#"
[suite.checks]
command = "sh checks.sh"
parser = "regex"
pass_regex = "^test (\\S+) \\.\\.\\. ok$"
fail_regex = "^test (\\S+) \\.\\.\\. FAILED$"
level = "unit"
"#,
        );
    }
    let gate = if suite {
        // The suite's first comparison finds the base green locally. Change placement while
        // that comparison is still running, so the last-round check has to wait for a node.
        "if [ \"$phase\" = base ] && [ -z \"${MASON_NODE:-}\" ]; then\n\
           echo 'initial baseline local' >> '$root/runs'\n\
           touch '$root/started'; read -r go < '$root/release'\n\
           echo 'test legacy_red ... ok'; exit 0\n\
         fi"
    } else {
        ""
    };
    let check = format!(
        "if [ -f hello.txt ]; then phase=branch; else phase=base; fi\n\
         {gate}\n\
         printf '%s %s\\n' \"$phase\" \"${{MASON_NODE:-local}}\" >> '$root/runs'\n\
         echo 'test legacy_red ... FAILED'\nexit 1\n"
    )
    .replace("$root", s.root.path().to_str().unwrap());
    s.push_files(
        &[(".mason/mason.toml", &def), ("checks.sh", &check)],
        "scratch project with a red at base",
    );
    s.write_project("scratch", "sh checks.sh", "test_reruns = 0");
}

fn add_task(s: &Scratch) {
    s.mason_ok(&[
        "task",
        "add",
        "Compare the red at base",
        "--project",
        "scratch",
        "--body",
        "Make a change.",
        "--explored",
    ]);
}

fn check_capacity(s: &Scratch) -> String {
    let show = s.mason_ok(&["task", "show", "0"]);
    assert!(
        !show.contains("needs 1 of test-suite slot but the limit is 0"),
        "{show}"
    );
    let v: Value = serde_json::from_str(&s.mason_ok(&["resources", "--json"])).unwrap();
    for waiter in v["waiting"].as_array().unwrap() {
        assert!(waiter["uses"]["test-suite"].is_null(), "{waiter}");
    }
    show
}

fn through_testing(s: &Scratch, runs: &Path) {
    try_wait_for_exact(
        "the task to pass testing after a base check",
        120,
        100,
        || {
            check_capacity(s);
            let t = s.task_json(0);
            assert_ne!(t["state"], "failed", "{t}");
            matches!(t["state"].as_str(), Some("landing" | "landed"))
        },
    )
    .unwrap_or_else(|e| {
        let ran = std::fs::read_to_string(runs).unwrap_or_default();
        let log = std::fs::read_to_string(s.root.path().join("node.log")).unwrap_or_default();
        panic!(
            "{e}\nruns:\n{ran}\n{}\nnode log:\n{log}",
            s.mason_ok(&["task", "show", "0"])
        )
    });
    let ran = std::fs::read_to_string(runs).unwrap();
    assert!(ran.lines().any(|line| line == "base 1"), "{ran}");
    assert!(!ran.lines().any(|line| line == "base local"), "{ran}");
}

#[test]
fn command_base_check_runs_on_the_node_with_a_zero_local_limit() {
    let s = Scratch::new("true", happy_script());
    write_project(&s, false);
    coordinator(&s, true);
    let mut daemon = s.masond(
        &[],
        &[
            ("MASON_NO_MDNS", "1"),
            ("MASON_NODE", ""),
            ("MASON_NODE_POLL_MS", "50"),
        ],
    );
    s.wait_daemon(&mut daemon);
    s.mason_ok(&["resources", "limit", "test-suite", "0"]);
    let _node = start_node(&s);
    add_task(&s);
    let runs = s.root.path().join("runs");
    through_testing(&s, &runs);
    assert!(std::fs::read_to_string(runs)
        .unwrap()
        .starts_with("branch 1\n"));
    let show = check_capacity(&s);
    assert!(
        show.contains("legacy_red: also fails at the merge base"),
        "{show}"
    );
}

#[test]
fn last_round_base_check_waits_for_a_node_without_a_local_slot() {
    let s = Scratch::new("true", happy_script());
    write_project(&s, true);
    coordinator(&s, false);
    let release = s.root.path().join("release");
    nix::unistd::mkfifo(&release, nix::sys::stat::Mode::S_IRWXU).unwrap();
    let mut daemon = s.masond(
        &[],
        &[
            ("MASON_NO_MDNS", "1"),
            ("MASON_NODE", ""),
            ("MASON_NODE_POLL_MS", "50"),
        ],
    );
    s.wait_daemon(&mut daemon);
    add_task(&s);
    try_wait_for_exact(
        "the initial local baseline to reach its gate",
        120,
        50,
        || s.root.path().join("started").exists(),
    )
    .unwrap_or_else(|e| panic!("{e}\n{}", s.mason_ok(&["task", "show", "0"])));
    coordinator(&s, true);
    s.mason_ok(&["resources", "limit", "test-suite", "0"]);
    std::fs::write(release, "go\n").unwrap();
    try_wait_for_exact(
        "the last-round base check to report a node wait",
        90,
        50,
        || check_capacity(&s).contains("base check waits for a node"),
    )
    .unwrap_or_else(|e| panic!("{e}\n{}", check_capacity(&s)));
    let _node = start_node(&s);
    through_testing(&s, &s.root.path().join("runs"));
}
