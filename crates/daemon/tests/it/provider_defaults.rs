// SPDX-License-Identifier: GPL-3.0-or-later

//! Every provider works for every project unless the project denies it (task 3150): a project
//! with no `provider`, `agents` or `agents_ack` key runs its step on codex when claude cannot be
//! started, and one that lists codex in `agents_deny` never does. Codex is the `fake-codex`
//! stand-in, so no network and no real CLI.

#![cfg(unix)]

use crate::support::*;
use mason_core::*;

const PROVIDERS: &str =
    "[provider.claude]\nadapter = \"claude\"\nbilling = \"subscription\"\npriority = 9\n\n\
     [provider.codex]\nadapter = \"codex\"\nbilling = \"subscription\"\npriority = 1\n";

fn project(s: &Scratch, extra: &str, claude_missing: bool) {
    s.write_project(
        "scratch",
        "test -f hello.txt",
        &format!(
            "codex_bin = \"{}\"\n{extra}\n",
            bin("mason-adapters", "fake-codex").display()
        ),
    );
    std::fs::write(s.config_dir.join("providers.toml"), PROVIDERS).unwrap();
    let path = s.config_dir.join("projects/scratch.toml");
    let text = std::fs::read_to_string(&path)
        .unwrap()
        .lines()
        .map(|l| {
            if claude_missing && l.starts_with("claude_bin = ") {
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
}

#[test]
fn a_project_with_no_provider_keys_runs_on_codex_when_claude_cannot_start() {
    let s = Scratch::new("test -f hello.txt", happy_script());
    project(&s, "", true);
    let d = s.start();
    let pid = d.project_id_by_name("scratch").unwrap();
    assert!(d
        .project(pid)
        .unwrap()
        .agent()
        .adapters()
        .iter()
        .any(|p| p.name() == "codex"));
    let t = file_task(&d, "Run on codex by default");
    wait_state(&d, t, State::Landed, 180);
    assert_eq!(d.chosen_account(t).as_deref(), Some("codex"));
}

#[test]
fn a_commit_carries_the_name_the_codex_model_list_gives() {
    let s = Scratch::new("test -f hello.txt", happy_script());
    project(&s, "", true);
    std::fs::create_dir_all(s.codex_home()).unwrap();
    std::fs::write(
        s.codex_home().join("models_cache.json"),
        r#"{"models": [{"slug": "gpt-scratch", "display_name": "GPT-Scratch",
            "visibility": "list", "priority": 1, "supported_reasoning_levels": []}]}"#,
    )
    .unwrap();
    let d = s.start();
    let t = file_task(&d, "Run on a listed codex model");
    wait_state(&d, t, State::Landed, 180);
    assert_eq!(d.chosen_account(t).as_deref(), Some("codex"));
    let log = sh(&s.origin, &["log", "--format=%B", "main"]);
    assert!(
        log.contains("Co-Authored-By: GPT-Scratch <noreply@openai.com>"),
        "{log}"
    );
}

#[test]
fn a_project_that_denies_codex_never_runs_on_it() {
    let s = Scratch::new("test -f hello.txt", happy_script());
    project(&s, "agents_deny = [\"codex\"]", false);
    let d = s.start();
    let pid = d.project_id_by_name("scratch").unwrap();
    assert!(!d
        .project(pid)
        .unwrap()
        .agent()
        .adapters()
        .iter()
        .any(|p| p.name() == "codex"));
    let t = file_task(&d, "Never on codex");
    wait_state(&d, t, State::Landed, 180);
    // codex has the better priority, yet the denied adapter is not a candidate.
    assert_eq!(d.chosen_account(t).as_deref(), Some("claude"));
}

#[test]
fn a_project_that_names_codex_runs_on_it_while_claude_has_the_better_priority() {
    let s = Scratch::new("test -f hello.txt", happy_script());
    project(&s, "provider = \"codex\"", false);
    let swapped = PROVIDERS
        .replace("priority = 9", "priority = 5")
        .replace("priority = 1", "priority = 9")
        .replace("priority = 5", "priority = 1");
    std::fs::write(s.config_dir.join("providers.toml"), swapped).unwrap();
    let d = s.start();
    let t = file_task(&d, "Run on the preferred codex");
    wait_state(&d, t, State::Landed, 180);
    assert_eq!(d.chosen_account(t).as_deref(), Some("codex"));
}
