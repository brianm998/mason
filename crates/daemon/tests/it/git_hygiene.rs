// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]
// Unix-only: shell hooks and permission bits.

//! The daemon's git ignores what an agent can write into the shared `.git` (decision 2178):
//! hooks, `core.fsmonitor` and `core.sshCommand` of the repository do not run, the ssh command
//! is the registration's, and a repository whose config can run code (`filter.*`) is refused.
//!
//! The planted hooks touch a marker only when `GIT_CONFIG_NOSYSTEM` is set, which only the
//! daemon's git sets: the agent's own commits in its worktree run hooks as git normally does.

use crate::support::lw::*;
use crate::support::*;
use mason_landing::git;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

fn script(path: &Path, body: &str) {
    std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn planted_hooks_and_config_commands_do_not_run_and_the_registered_ssh_does() {
    let w = world_with(
        "window = \"1s\"\n",
        &|s| {
            let root = s.root.path();
            let marks = root.join("marks");
            std::fs::create_dir_all(&marks).unwrap();
            let mark = |n: &str| {
                format!(
                    "[ \"$GIT_CONFIG_NOSYSTEM\" = 1 ] && echo {n} >> {}/{n}; exit 0",
                    marks.display()
                )
            };
            for h in [
                "pre-commit",
                "post-merge",
                "post-checkout",
                "pre-push",
                "reference-transaction",
            ] {
                script(&s.repo.join(".git/hooks").join(h), &mark(h));
            }
            script(&root.join("fsmonitor.sh"), &mark("fsmonitor"));
            script(&root.join("planted-ssh.sh"), &mark("planted-ssh"));
            // The registered command records its argv, then runs the remote command locally.
            script(
                &root.join("reg-ssh.sh"),
                &format!(
                    "echo \"$@\" >> {}/reg-ssh.argv\nfor a; do last=$a; done\neval \"$last\"",
                    marks.display()
                ),
            );
            git::run(
                &s.repo,
                &[
                    "config",
                    "core.sshCommand",
                    &root.join("planted-ssh.sh").display().to_string(),
                ],
            )
            .unwrap();
            git::run(
                &s.repo,
                &[
                    "config",
                    "core.fsmonitor",
                    &root.join("fsmonitor.sh").display().to_string(),
                ],
            )
            .unwrap();
            format!(
                "ssh_command = \"{}\"\n",
                q(&format!(
                    "{} -i /registered/key",
                    root.join("reg-ssh.sh").display()
                ))
            )
        },
        &[],
    );
    let root = w.s.root.path().to_path_buf();
    let marks = root.join("marks");

    // A task through the normal landing path: fetch, merge and commit in the integration
    // worktree, push.
    let t = w.task("one", &[("x/a.txt", "1")]);
    wait_for_exact("the task to land", 120, 50, || w.landed(t));
    assert!(w.on_main("x/a.txt"));

    // A fetch over ssh uses the registered command, with the never-ask options appended.
    let url = format!("ssh://localhost{}", w.s.origin.display());
    git::run(&w.s.repo, &["ls-remote", &url, "HEAD"]).unwrap();
    let argv = std::fs::read_to_string(marks.join("reg-ssh.argv")).expect("registered ssh ran");
    assert!(argv.contains("-i /registered/key"), "{argv}");
    assert!(argv.contains("BatchMode=yes"), "{argv}");

    let ran: Vec<String> = std::fs::read_dir(&marks)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n != "reg-ssh.argv")
        .collect();
    assert!(ran.is_empty(), "planted code ran: {ran:?}");
    assert!(
        w.s.data_dir.join("git/gitconfig").exists(),
        "the daemon writes its own global git config"
    );

    // A repository whose config can run code is refused, with the key named.
    let bad = tempfile::tempdir().unwrap();
    git::run(bad.path(), &["init", "-q"]).unwrap();
    git::run(
        bad.path(),
        &["config", "filter.x.clean", "touch /tmp/never"],
    )
    .unwrap();
    let e = git::run(bad.path(), &["status"]).unwrap_err();
    assert!(e.stderr.contains("filter.x.clean"), "{e}");

    // The daemon's scratch folder goes with its test; the global config git is given stays,
    // so another test's git in this process never reads a file that is being deleted.
    let data_dir = w.s.data_dir.clone();
    drop(w);
    assert!(!data_dir.exists(), "the scratch is gone");
    let cmd = git::command();
    let given = cmd
        .get_envs()
        .find(|(k, _)| *k == "GIT_CONFIG_GLOBAL")
        .and_then(|(_, v)| v)
        .expect("git is given a global config");
    assert!(std::path::Path::new(given).exists(), "{given:?}");
}
