// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 4741: every commit an agent makes credits the model that wrote it. `submit_change`
//! refuses one that does not, and an account that cannot name its model gets no session.

use crate::support::*;
use mason_core::*;
use mason_daemon::Daemon;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;

const QWEN: &str = "Co-Authored-By: Qwen4 <noreply@qwen.ai>";
/// A CI runner has no git identity, so every script that commits names one.
const WHO: &str = "export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@t \
                   GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@t; ";
const COMMIT: &str = "echo hello > hello.txt && git add -A && git commit -qm 'add hello'";

fn commit_turn(script: &str) -> Value {
    json!({"sh": format!("{WHO}{script}")})
}

/// A script whose stand-in signs nothing by itself.
fn unsigned(develop: Vec<Value>) -> Value {
    json!({"no_credit": true, "steps": {"explore": [explore_turn()], "develop": [develop]}})
}

fn submit() -> Value {
    json!({"call": {"tool": "submit_change", "args": {"summary": "added hello.txt", "head": "$HEAD"}}})
}

fn local_account(s: &Scratch, co_author: &str) {
    std::fs::write(
        s.config_dir.join("providers.toml"),
        format!(
            "[provider.local]\nadapter = \"claude\"\nbilling = \"free\"\n\
             endpoint = \"http://127.0.0.1:9\"\n{co_author}"
        ),
    )
    .unwrap();
    s.write_project("scratch", "test -f hello.txt", "account = \"local\"");
}

/// What `submit_change` answered when it refused the commits, from the sessions' streams.
fn refusal(d: &Daemon) -> Option<String> {
    let hosts = std::fs::read_dir(d.cfg.hosts_dir()).ok()?;
    hosts
        .flatten()
        .filter_map(|h| std::fs::read_to_string(h.path().join("journal")).ok())
        .find_map(|j| {
            j.lines()
                .find(|l| l.contains("do not credit the model"))
                .map(String::from)
        })
}

fn wait_refusal(d: &Daemon) -> String {
    let mut found = None;
    wait_for("submit_change to refuse the commit", 90, || {
        found = refusal(d);
        found.is_some()
    });
    found.unwrap_or_default()
}

fn credits(repo: &Path) -> String {
    sh(
        repo,
        &[
            "log",
            "--format=%(trailers:key=Co-Authored-By,valueonly)",
            "main",
        ],
    )
}

fn run(s: &Scratch, title: &str) -> (Arc<Daemon>, TaskId) {
    let d = s.start();
    let t = file_task(&d, title);
    (d, t)
}

#[test]
fn a_commit_without_the_models_line_is_refused_with_the_line_to_add() {
    let s = Scratch::new(
        "test -f hello.txt",
        unsigned(vec![commit_turn(COMMIT), submit()]),
    );
    let (d, t) = run(&s, "Forget the line");
    let said = wait_refusal(&d);
    assert!(said.contains("add hello"), "{said}");
    assert!(said.contains("<noreply@anthropic.com>"), "{said}");
    assert!(said.contains("commit --amend"), "{said}");
    assert_ne!(d.world().unwrap().tasks[&t].state, State::Landed);
}

#[test]
fn a_local_models_commit_credited_to_claude_is_refused() {
    let claude = format!("{COMMIT} -m 'Co-Authored-By: Claude Code <noreply@anthropic.com>'");
    let s = Scratch::new(
        "test -f hello.txt",
        unsigned(vec![commit_turn(&claude), submit()]),
    );
    local_account(&s, "co_author = \"Qwen4 <noreply@qwen.ai>\"\n");
    let (d, t) = run(&s, "Claim to be Claude");
    let said = wait_refusal(&d);
    assert!(said.contains(QWEN), "{said}");
    assert_ne!(d.world().unwrap().tasks[&t].state, State::Landed);
}

#[test]
fn a_corrected_commit_is_accepted() {
    let amend = format!("git commit --amend --no-edit --trailer '{QWEN}'");
    let s = Scratch::new(
        "test -f hello.txt",
        unsigned(vec![
            commit_turn(COMMIT),
            submit(),
            commit_turn(&amend),
            submit(),
        ]),
    );
    local_account(&s, "co_author = \"Qwen4 <noreply@qwen.ai>\"\n");
    let (d, t) = run(&s, "Correct the commit");
    wait_state(&d, t, State::Landed, 90);
    assert!(refusal(&d).is_some(), "the first submission was refused");
    let got = credits(&s.origin);
    assert!(got.contains("Qwen4 <noreply@qwen.ai>"), "{got}");
}

#[test]
fn a_base_merge_and_masons_own_commits_are_not_checked() {
    // The explore turn leaves a commit on the branch before the develop session starts, as
    // MASON's own commits are; the develop session merges a base that moved.
    let before = "echo m > mason.txt && git add -A && git commit -qm 'made by MASON'";
    let merge = format!(
        "{COMMIT} -m '{QWEN}' && branch=$(git symbolic-ref --short HEAD) && \
         git checkout -q --detach origin/main && echo b > base.txt && git add -A && \
         git commit -qm 'the base moves' && git update-ref refs/remotes/origin/main HEAD && \
         git checkout -q $branch && git merge -q --no-edit origin/main"
    );
    let mut explore = vec![commit_turn(before)];
    explore.extend(explore_turn().as_array().unwrap().clone());
    let s = Scratch::new(
        "test -f hello.txt",
        json!({"no_credit": true, "steps": {"explore": [explore],
            "develop": [[commit_turn(&merge), submit()]]}}),
    );
    local_account(&s, "co_author = \"Qwen4 <noreply@qwen.ai>\"\n");
    let (d, t) = run(&s, "Merge the base");
    wait_state(&d, t, State::Landed, 90);
    assert_eq!(refusal(&d), None);
}

/// Develop, a command step that commits, a second agent step.
const STAMPED: &str = r#"schema = 1
start = "develop"

[step.develop]
type = "agent"
category = "developing"
next = "stamp"

[step.stamp]
type = "command"
category = "developing"
command = "echo s > stamp.txt && git add -A && git -c user.name=t -c user.email=t@t commit -qm stamp"
next = "polish"

[step.polish]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
next = "land"

[step.land]
type = "landing"
category = "landing"
"#;

#[test]
fn a_command_steps_commit_between_two_sessions_is_not_checked() {
    let polish = "echo p > polish.txt && git add -A && git commit -qm polish";
    let s = Scratch::new(
        "test -f hello.txt",
        json!({"steps": {"explore": [explore_turn()], "develop": [
            [commit_turn(COMMIT), submit()], [commit_turn(polish), submit()]]}}),
    );
    s.push_files(&[(".mason/mason.toml", STAMPED)], "a command step");
    let (d, t) = run(&s, "Stamp between sessions");
    wait_state(&d, t, State::Landed, 90);
    assert_eq!(refusal(&d), None);
    assert!(sh(&s.origin, &["log", "--format=%s", "main"]).contains("stamp"));
}

#[test]
fn a_commit_a_session_never_submitted_is_checked_in_the_next_one() {
    let amend = format!("git commit --amend --no-edit --trailer '{QWEN}'");
    let s = Scratch::new(
        "test -f hello.txt",
        json!({"no_credit": true, "steps": {"explore": [explore_turn()], "develop": [
            [commit_turn(COMMIT), {"exit": 3}],
            [submit(), commit_turn(&amend), submit()]]}}),
    );
    local_account(&s, "co_author = \"Qwen4 <noreply@qwen.ai>\"\n");
    let (d, t) = run(&s, "Die before submitting");
    let said = wait_refusal(&d);
    assert!(said.contains("add hello"), "{said}");
    wait_state(&d, t, State::Landed, 90);
}

#[test]
fn an_account_without_a_credit_gets_no_session_and_says_why() {
    let s = Scratch::new("test -f hello.txt", happy_script());
    local_account(&s, "");
    let (d, t) = run(&s, "Wait for the key");
    let why = "co_author = \"Model name <noreply@vendor>\"";
    wait_for("the task to wait with the reason", 60, || {
        let w = d.world().unwrap();
        d.proxy_waits(&w)
            .iter()
            .any(|(id, c)| *id == t && c.skipped().iter().any(|(_, r)| r.contains(why)))
    });
    let w = d.world().unwrap();
    let usage = mason_daemon::views::Ctx::new(&d, &w).usage();
    let row = usage.providers.iter().find(|p| p.name == "local").unwrap();
    assert_eq!(row.availability, "paused");
    assert!(row.availability_reason.contains(why), "{row:?}");
    let mut argv = s.script.clone().into_os_string();
    argv.push(".argv");
    assert!(!Path::new(&argv).exists(), "no session was started");
    // Adding such an account is refused, with the same words.
    let body = json!({"name": "other", "adapter": "opencode", "billing": "free"});
    let e = mason_daemon::provider_api::add(&d, "owner", &body).unwrap_err();
    assert!(e.message.contains(why), "{}", e.message);
    assert_eq!(d.accounts.len(), 1);
}

#[test]
fn commit_credit_off_checks_nothing() {
    let s = Scratch::new(
        "test -f hello.txt",
        unsigned(vec![commit_turn(COMMIT), submit()]),
    );
    s.write_project(
        "scratch",
        "test -f hello.txt",
        "[agent]\ncommit_credit = \"off\"",
    );
    let (d, t) = run(&s, "No lines here");
    wait_state(&d, t, State::Landed, 90);
    assert_eq!(refusal(&d), None);
}
