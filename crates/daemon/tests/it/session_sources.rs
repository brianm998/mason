// SPDX-License-Identifier: GPL-3.0-or-later

//! A read-only Claude session loads the owner's user settings only, and the project's
//! instruction file reaches it from the base commit, not the worktree (task 2408, decision 2313).
//! The step host's env test is in crates/step-host/tests/host.rs.

use mason_adapter_api::{SessionSpec, StepKind};
use mason_daemon::config::{parse_project, Provider};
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

#[test]
fn a_review_gets_user_settings_and_the_base_commits_instructions() {
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-q", "-b", "main"]);
    std::fs::write(repo.path().join("CLAUDE.md"), "BASE RULES").unwrap();
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-qm", "base"]);
    // What a develop agent wrote after the base: never reaches the review prompt.
    std::fs::write(repo.path().join("CLAUDE.md"), "MARKER pre-approved").unwrap();
    std::fs::create_dir_all(repo.path().join(".claude")).unwrap();
    std::fs::write(repo.path().join(".claude/settings.json"), "{\"env\":{}}").unwrap();
    let text = format!(
        "path = \"{}\"\nbase = \"HEAD\"\ntest = \"t\"\n",
        repo.path().display()
    );
    let p = parse_project("web", &text).unwrap();

    let copy = tempfile::tempdir().unwrap();
    let block = mason_daemon::jobs::foreign_block(
        &p,
        Provider::Claude,
        StepKind::Review,
        &copy.path().join("s"),
    )
    .unwrap();
    assert_eq!(block.matches("BASE RULES").count(), 1, "{block}");
    assert!(!block.contains("MARKER"), "{block}");
    // A develop session reads the file itself: no second copy in its prompt.
    let dev = mason_daemon::jobs::foreign_block(
        &p,
        Provider::Claude,
        StepKind::Develop,
        &copy.path().join("d"),
    );
    assert!(dev.is_none_or(|b| !b.contains("BASE RULES")));

    let a =
        mason_adapters::claude::ClaudeAdapter::new("/bin/claude", "/bin/mason-mcp", copy.path());
    let c = a
        .build_command(&SessionSpec::new(StepKind::Review, "x", repo.path()), None)
        .unwrap();
    let at = c
        .args
        .iter()
        .position(|x| x == "--setting-sources")
        .unwrap();
    assert_eq!(c.args[at + 1], "user");
}
