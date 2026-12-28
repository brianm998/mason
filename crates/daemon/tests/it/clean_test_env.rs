// SPDX-License-Identifier: GPL-3.0-or-later
//! Observe what a real daemon passes to a scheduled command. Poison only a child
//! libtest process, so the other tests sharing this executable never see the bait.

use crate::support::*;
use std::process::Command;

fn probe(check: &str) {
    // Identify the re-executed test so only the child runs under the simulated host.
    const CHILD: &str = "MASON_CLEAN_ENV_PROBE";
    let thread = std::thread::current();
    let name = thread.name().unwrap();
    if std::env::var(CHILD).as_deref() != Ok(name) {
        let host = tempfile::tempdir_in("/tmp").unwrap();
        let root = host.path();
        let long = root.join("x".repeat(140));
        std::fs::create_dir(&long).unwrap();
        std::fs::write(root.join("host-marker"), "host").unwrap();
        let codex = root.join("codex");
        std::fs::write(&codex, "#!/bin/sh\nexit 0\n").unwrap();
        mason_platform::fs::set_executable(&codex, true).unwrap();
        // Resolve the helpers before replacing HOME, including a nested
        // cargo build on machines without a prebuilt test pack.
        bin("mason-adapters", "fake-claude");
        bin("mason-adapters", "mason-mcp");
        bin("mason-step-host", "step-host");
        bin("mason-pipeline", "mason");
        let out = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name, "--nocapture"])
            .env(CHILD, name)
            .env("MASON_TEST_HELPERS_BUILT", "1")
            .env(
                "PATH",
                format!("{}:{}", root.display(), std::env::var("PATH").unwrap()),
            )
            .env("HOME", root)
            .env("CODEX_HOME", root)
            .env("TMPDIR", long)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        assert!(
            String::from_utf8_lossy(&out.stdout).contains("1 passed"),
            "{out:?}"
        );
        return;
    }
    let s = Scratch::new("true", happy_script());
    let marker = s.root.path().join("passed");
    let cmd = format!("{check} && touch {}", marker.display());
    s.write_project(
        "scratch",
        "true",
        &format!("[schedule.probe]\nkind = \"command\"\nevery = \"1h\"\ncommand = {cmd:?}\n"),
    );
    let mut daemon = s.masond(&[], &[]);
    s.wait_daemon(&mut daemon);
    let out = s.mason(&["schedule", "run", "scratch/probe"]);
    assert!(out.status.success() && marker.exists(), "{check}: {out:?}");
}

#[test]
fn an_agent_installed_on_the_host_is_not_seen_by_a_test_daemon() {
    probe("! command -v codex");
}

#[test]
fn the_hosts_home_and_codex_home_are_not_read() {
    probe(
        r#"test -d "$HOME" && test -d "$CODEX_HOME" && test ! -e "$HOME/host-marker" && test ! -e "$CODEX_HOME/host-marker""#,
    );
}

#[test]
fn a_long_tmpdir_does_not_reach_the_socket_path() {
    probe(
        r#"python3 -c 'import socket,tempfile; socket.socket(socket.AF_UNIX).bind(tempfile.gettempdir()+"/nd-node-hosts-0123456789abcdef.sock")'"#,
    );
}
