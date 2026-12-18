// SPDX-License-Identifier: GPL-3.0-or-later

//! A project that lists `claude` and `codex` whose `claude` cannot be started is not held: its
//! task is claimed and the agent step runs on codex, and the missing CLI raises only a quiet
//! notice. The codex adapter is the `fake-codex` stand-in, so no network and no real CLI.

#![cfg(unix)]

use crate::support::*;
use mason_core::*;

#[test]
fn a_project_with_claude_missing_runs_its_agent_step_on_codex() {
    let s = Scratch::new("test -f hello.txt", happy_script());
    s.write_project(
        "scratch",
        "test -f hello.txt",
        &format!(
            "codex_bin = \"{}\"\nagents = [\"claude\", \"codex\"]\n\
             agents_ack = [\"codex-without-guard-hook\"]\n",
            bin("mason-adapters", "fake-codex").display()
        ),
    );
    std::fs::write(
        s.config_dir.join("providers.toml"),
        "[provider.claude]\nadapter = \"claude\"\nbilling = \"subscription\"\npriority = 9\n\n\
         [provider.codex]\nadapter = \"codex\"\nbilling = \"subscription\"\npriority = 1\n",
    )
    .unwrap();
    let path = s.config_dir.join("projects/scratch.toml");
    let text = std::fs::read_to_string(&path)
        .unwrap()
        .lines()
        .map(|l| {
            if l.starts_with("claude_bin = ") {
                "claude_bin = \"/nonexistent/claude\"".to_string()
            } else {
                l.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(
        &path,
        format!("{text}\nFAKE_CODEX_SCRIPT = \"{}\"\n", s.script.display()),
    )
    .unwrap();
    let d = s.start();
    let pid = d.project_id_by_name("scratch").unwrap();
    assert!(
        !mason_daemon::agentbin::holds_claims(&d, pid),
        "codex can serve the project"
    );
    let t = file_task(&d, "Run on codex while claude is missing");
    wait_state(&d, t, State::Landed, 180);
    assert_eq!(d.chosen_account(t).as_deref(), Some("codex"));
    assert_eq!(d.world().unwrap().tasks[&t].failures, 0);
    let quiet = mason_daemon::attention::alerts_now(&d)
        .into_iter()
        .find(|a| a.0 == "agent-bin:scratch:claude");
    assert!(quiet.is_some_and(|a| a.1 == "notice"));
    assert!(mason_daemon::attention::alerts_now(&d)
        .iter()
        .all(|a| a.0 != "agent-bin:scratch"));
}
