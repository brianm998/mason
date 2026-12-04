// SPDX-License-Identifier: GPL-3.0-or-later

//! An adapter that reads neither the project's instruction file nor its skills gets both in
//! its prompt, read from the base commit (task 1632, decision 1617). No network, no CLI.

use mason_daemon::config::parse_project;
use mason_daemon::{adapter_registry, prompts, skills};
use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) {
    let st = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(dir)
        .status()
        .unwrap();
    assert!(st.success(), "git {args:?}");
}

fn caps(name: &str) -> mason_adapter_api::AgentCaps {
    (adapter_registry::ADAPTERS
        .iter()
        .find(|a| a.name == name)
        .unwrap()
        .bare)()
    .capabilities()
}

fn project(files: &[(&str, &str)]) -> (tempfile::TempDir, mason_daemon::config::ProjectCfg) {
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-q", "-b", "main"]);
    for (path, text) in files {
        let p = repo.path().join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-qm", "x"]);
    let text = format!(
        "path = \"{}\"\nbase = \"main\"\ntest = \"t\"\n",
        repo.path().display()
    );
    let p = parse_project("web", &text).unwrap();
    (repo, p)
}

const FILES: &[(&str, &str)] = &[
    ("CLAUDE.md", "Always sign commits."),
    (
        ".mason/skills/deploy/SKILL.md",
        "---\nname: deploy\ndescription: How to deploy\n---\nrun it",
    ),
];

#[test]
fn a_codex_prompt_carries_the_instructions_and_a_skill_index_once() {
    let (_repo, p) = project(FILES);
    let copy = tempfile::tempdir().unwrap();
    let sk = skills::load(&p);
    let out =
        prompts::foreign_blocks(&p, &caps("codex"), &sk, &copy.path().join("skills")).unwrap();
    assert_eq!(out.matches("Always sign commits.").count(), 1);
    assert!(out.contains("PROJECT INSTRUCTIONS (CLAUDE.md)"));
    assert!(out.contains("- deploy: How to deploy"));
    assert!(copy.path().join("skills/deploy/SKILL.md").exists());
}

#[test]
fn claude_gets_neither_twice() {
    let (_repo, p) = project(FILES);
    let copy = tempfile::tempdir().unwrap();
    let sk = skills::load(&p);
    assert!(prompts::foreign_blocks(&p, &caps("claude"), &sk, &copy.path().join("s")).is_none());
}

#[test]
fn an_agents_md_the_cli_reads_is_not_repeated() {
    let (_repo, p) = project(&[("AGENTS.md", "Be brief.")]);
    let copy = tempfile::tempdir().unwrap();
    assert!(prompts::foreign_blocks(&p, &caps("codex"), &[], &copy.path().join("s")).is_none());
    let out = prompts::foreign_blocks(&p, &caps("claude"), &[], &copy.path().join("s")).unwrap();
    assert!(out.contains("Be brief."));
}
