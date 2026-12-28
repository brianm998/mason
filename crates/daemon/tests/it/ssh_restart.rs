// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]
// Unix-only: the fake `ssh` and `ssh-add` are shell scripts.

//! After a restart: the Keychain's keys are loaded into the agent, and a remote that goes on
//! refusing the key raises one `ssh-refused:<project>` alert.

use crate::support;
use mason_daemon::ssh_keys;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::time::Duration;
use support::*;

fn script(path: &Path, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path.to_path_buf()
}

#[test]
fn the_keychain_is_loaded_with_the_apple_flag_and_a_failure_is_only_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("argv");
    let good = script(
        &dir.path().join("good"),
        &format!("echo \"$@\" >> '{}'", log.display()),
    );
    ssh_keys::load_keychain_with(&good).unwrap();
    assert_eq!(
        std::fs::read_to_string(&log).unwrap(),
        "--apple-load-keychain\n"
    );

    let bad = script(&dir.path().join("bad"), "echo 'no agent' >&2; exit 2");
    let e = ssh_keys::load_keychain_with(&bad).unwrap_err();
    assert!(e.contains("no agent"), "{e}");
}

#[test]
fn only_an_ssh_refusal_counts_as_one() {
    assert!(ssh_keys::ssh_refusal("git@github.com: Permission denied (publickey).").is_some());
    assert!(ssh_keys::ssh_refusal("ERROR: Permission to o/r.git denied to someone.").is_some());
    for other in [
        "ssh: connect to host github.com port 22: Operation timed out",
        "fatal: could not read Username for 'https://github.com': terminal prompts disabled",
        "remote: Permission to o/r.git denied to someone.\nfatal: unable to access 'https://github.com/o/r.git/': The requested URL returned error: 403",
    ] {
        assert!(ssh_keys::ssh_refusal(other).is_none(), "{other}");
    }
}

/// The alerts for a fetch that has failed with `said` for `minutes`.
fn alerts_after(said: &str, minutes: u64) -> Vec<(String, String, String)> {
    let s = Scratch::new("true", json!({"steps": {}}));
    let d = s.start_with(|c| {
        c.reload_interval = Duration::from_secs(3600);
        c.fetch_interval = Duration::from_secs(3600);
    });
    let pid = *d.projects().keys().next().unwrap();
    let repo = d.project(pid).unwrap().path.clone();
    let ssh = script(
        &s.root.path().join("fake-ssh"),
        &format!("echo '{said}' >&2; exit 255"),
    );
    mason_landing::git::set_ssh_command(&repo, Some(ssh.display().to_string()));
    mason_landing::git::run(
        &repo,
        &["remote", "set-url", "origin", "git@github.com:o/r.git"],
    )
    .unwrap();
    assert!(d.fetch_remote(pid).is_err());
    // The failure began just now, so this is `minutes` (and a moment) after it.
    let now = mason_daemon::daemon::now_ms() + minutes * 60_000;
    let out = ssh_keys::refusal_alerts(&d, now);
    mason_landing::git::set_ssh_command(&repo, None);
    out
}

#[test]
fn a_key_refused_for_five_minutes_raises_one_alert_with_the_advice() {
    let said = "git@github.com: Permission denied (publickey).";
    assert!(alerts_after(said, 4).is_empty());
    let a = alerts_after(said, 5);
    assert_eq!(a.len(), 1, "{a:?}");
    let (key, category, text) = &a[0];
    assert_eq!(key, "ssh-refused:scratch");
    assert_eq!(category, "needs_you");
    for advice in [
        "scratch:",
        "mason ssh-key use",
        "ssh-add --apple-use-keychain",
    ] {
        assert!(text.contains(advice), "{text}");
    }
}

#[test]
fn a_fetch_that_times_out_is_not_a_refused_key() {
    let said = "ssh: connect to host github.com port 22: Operation timed out";
    assert!(alerts_after(said, 10).is_empty());
}
