// SPDX-License-Identifier: GPL-3.0-or-later

//! A project that lists two agent adapters (task 2195): the proxy may pick an account of
//! either, and the step then runs on that account's adapter. The second adapter is the
//! `fake-opencode` stand-in, so no network and no real CLI. Config load refuses a listed
//! adapter that has no account to run on, and one that lacks the acknowledgement.

#![cfg(unix)]

use crate::support::*;
use mason_core::*;

const PROVIDERS: &str = "[provider.cl]\nadapter = \"claude\"\nbilling = \"free\"\npriority = 5\n\
    [provider.oc]\nadapter = \"opencode\"\nbilling = \"free\"\nco_author = \"Qwen3-Coder <noreply@qwen.ai>\"\npriority = 1\n";

fn project(s: &Scratch, extra: &str) {
    s.write_project(
        "scratch",
        "test -f hello.txt",
        &format!(
            "opencode_bin = \"{}\"\n{extra}\n",
            bin("mason-adapters", "fake-opencode").display()
        ),
    );
    // The stand-in reads its own script variable.
    let file = s.config_dir.join("projects/scratch.toml");
    let text = std::fs::read_to_string(&file)
        .unwrap()
        .replace("FAKE_CLAUDE_SCRIPT", "FAKE_OPENCODE_SCRIPT");
    std::fs::write(&file, text).unwrap();
}

#[test]
fn a_task_of_a_two_agent_project_runs_on_the_second_adapters_account() {
    let s = Scratch::new("test -f hello.txt", happy_script());
    // The preferred adapter's account is below the step's tier floor, so the second serves.
    let providers = PROVIDERS
        .replace("priority = 5\n", "priority = 5\ntier = \"basic\"\n")
        .replace("priority = 1\n", "priority = 1\ntier = \"frontier\"\n");
    std::fs::write(s.config_dir.join("providers.toml"), providers).unwrap();
    project(
        &s,
        "agents = [\"claude\", \"opencode\"]\nagents_ack = [\"opencode-without-guard-hook\"]\n\
         min_tier = { explore = \"strong\" }",
    );
    let d = s.start();
    let pid = d.project_id_by_name("scratch").unwrap();
    let agent = d.project(pid).unwrap().agent();
    assert_eq!(agent.adapters().len(), 2);
    let t = file_task(&d, "Run on the second adapter");
    wait_state(&d, t, State::Landed, 120);
    // `cl` cannot take the step and `oc`'s adapter is listed, so it ran there.
    assert_eq!(d.chosen_account(t).as_deref(), Some("oc"));
    assert_eq!(d.world().unwrap().tasks[&t].failures, 0);
}

#[test]
fn config_load_refuses_a_listed_adapter_with_no_account_or_no_acknowledgement() {
    let s = Scratch::new("true", happy_script());
    std::fs::write(
        s.config_dir.join("providers.toml"),
        "[provider.cl]\nadapter = \"claude\"\nbilling = \"free\"\n",
    )
    .unwrap();
    project(
        &s,
        "agents = [\"claude\", \"opencode\"]\nagents_ack = [\"opencode-without-guard-hook\"]",
    );
    let e = mason_daemon::config::load_project(&s.config_dir, "scratch").unwrap_err();
    assert!(e.contains("no account") && e.contains("opencode"), "{e}");
    std::fs::write(s.config_dir.join("providers.toml"), PROVIDERS).unwrap();
    assert!(mason_daemon::config::load_project(&s.config_dir, "scratch").is_ok());
    project(&s, "agents = [\"claude\", \"opencode\"]");
    let e = mason_daemon::config::load_project(&s.config_dir, "scratch").unwrap_err();
    assert!(e.contains("opencode-without-guard-hook"), "{e}");
}
