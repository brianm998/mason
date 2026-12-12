// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]
// Unix-only: signals, permission bits or unix sockets. Windows coverage comes with the later port tasks.

//! The ssh command network git runs is the one registered for the repository, with MASON's
//! never-ask options appended; the repository's own `core.sshCommand` (agent-writable) is never
//! run. One test, because it edits the process environment.

use mason_landing::git;
use std::os::unix::fs::PermissionsExt;

fn fake_ssh(path: &std::path::Path, log: &std::path::Path) {
    std::fs::write(
        path,
        format!("#!/bin/sh\necho \"$@\" > {}\nexit 1\n", log.display()),
    )
    .unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn the_registered_ssh_command_is_the_base_and_the_repositorys_is_not_run() {
    std::env::remove_var("GIT_SSH_COMMAND");
    std::env::remove_var("GIT_SSH");
    std::env::remove_var("GIT_ALLOW_PROTOCOL");
    let d = tempfile::tempdir().unwrap();
    let planted_log = d.path().join("planted.txt");
    let planted = d.path().join("planted-ssh.sh");
    fake_ssh(&planted, &planted_log);
    let log = d.path().join("argv.txt");
    let fake = d.path().join("fake-ssh.sh");
    fake_ssh(&fake, &log);
    let repo = d.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git::run(&repo, &["init", "-q"]).unwrap();
    git::run(
        &repo,
        &["config", "core.sshCommand", &planted.display().to_string()],
    )
    .unwrap();
    git::set_ssh_command(
        &repo,
        Some(format!("{} -i /nonexistent/key", fake.display())),
    );
    let _ = git::run(
        &repo,
        &["ls-remote", "ssh://git@example.invalid/x.git", "HEAD"],
    );
    let argv = std::fs::read_to_string(&log).expect("the registered ssh was run");
    assert!(argv.contains("-i /nonexistent/key"), "{argv}");
    assert!(
        argv.contains(
            "-o BatchMode=yes -o ConnectTimeout=30 -o ServerAliveInterval=15 -o ServerAliveCountMax=4"
        ),
        "{argv}"
    );
    assert!(
        !planted_log.exists(),
        "the repository's core.sshCommand was run"
    );
}
