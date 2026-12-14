// SPDX-License-Identifier: GPL-3.0-or-later

//! The read-only state tool shows what a step waits for and whether the daemon would refuse a
//! restart, so a session does not retry what the daemon will refuse (#2646). No durations are
//! asserted.

#![cfg(unix)]

use crate::support;
use mason_core::*;
use std::os::unix::fs::PermissionsExt;
use support::*;

#[test]
fn task_state_shows_an_environment_wait_and_the_refusal() {
    let s = Scratch::new("true", happy_script());
    // An agent CLI that cannot be started puts the step into an environment wait.
    let broken = s.root.path().join("broken-claude");
    std::fs::write(&broken, "#!no-such-interpreter\n").unwrap();
    std::fs::set_permissions(&broken, std::fs::Permissions::from_mode(0o755)).unwrap();
    let file = s.config_dir.join("projects/scratch.toml");
    let text: Vec<String> = std::fs::read_to_string(&file)
        .unwrap()
        .lines()
        .map(|l| match l.starts_with("claude_bin = ") {
            true => format!("claude_bin = \"{}\"", broken.display()),
            false => l.to_string(),
        })
        .collect();
    std::fs::write(&file, text.join("\n") + "\n").unwrap();
    let d = s.start();
    let t = file_task(&d, "Cannot start");
    wait_for("the environment wait", 120, || {
        matches!(&task_of(&d, t).activity, Activity::Waiting(WaitReason::On(on))
            if on.contains("failed to start"))
    });
    let said = mason_daemon::statetools::task_state(&d, t.0).unwrap();
    assert!(
        said.contains("Waiting: for capacity (") && said.contains("failed to start"),
        "{said}"
    );
    assert!(
        said.contains("restart_round/release_holder would be refused"),
        "{said}"
    );
}

#[test]
fn task_state_says_accepted_when_nothing_is_waiting() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let pid = d.project_id_by_name("scratch").unwrap();
    let a = d
        .emit(EventKind::TaskFiled {
            project: pid,
            title: "idle".into(),
            body: "x".into(),
            priority: Priority::Normal,
            trust: TrustSource::Owner,
            explored: false,
            proposed: true,
            blockers: vec![],
            not_before: None,
        })
        .unwrap();
    let t = a
        .effects
        .iter()
        .find_map(|e| match e {
            Effect::TaskCreated { task } => Some(*task),
            _ => None,
        })
        .unwrap();
    let w = d.world().unwrap();
    let task = &w.tasks[&t];
    let said = mason_daemon::statetools::wait_lines(&d, &w, task, 0);
    assert!(said.contains("no wait for capacity"), "{said}");
    assert!(said.contains("would be accepted"), "{said}");
}
