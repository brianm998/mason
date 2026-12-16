// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]
// Unix-only: git and a scratch repository on disk.

//! An https remote with no `credential_helper` raises a `git_credentials` banner (not
//! `push_auth`, whose key picker cannot help it); choosing an SSH key for it is refused and
//! writes nothing; a reload with the file unchanged looks at the credentials again, so fixing
//! the repository's remote clears the alert.

use crate::support;
use mason_daemon::ssh_keys;
use mason_daemon::views::Ctx;
use support::*;

const P: &str = "gitcred";

#[test]
fn an_https_remote_gets_its_own_banner_and_a_reload_clears_it_once_the_remote_is_ssh() {
    let s = Scratch::new("true", happy_script());
    std::fs::remove_file(s.config_dir.join("projects/scratch.toml")).unwrap();
    s.write_project(P, "true", "");
    sh(
        &s.repo,
        &["remote", "set-url", "origin", "https://example.org/o/r.git"],
    );
    let d = s.start();
    assert!(
        ssh_keys::credential_problem_of(P).is_some(),
        "the look at start"
    );

    let hv = Ctx::new(&d, &d.world().unwrap()).header("");
    let mine: Vec<_> = hv
        .banners
        .iter()
        .filter(|b| b.text.starts_with(&format!("{P}:")))
        .collect();
    assert!(!mine.is_empty(), "the alert is a banner");
    assert!(
        mine.iter().all(|b| b.kind == "git_credentials"),
        "{:?}",
        mine.iter().map(|b| &b.kind).collect::<Vec<_>>()
    );

    // No key can help: refused, and the registration is as it was.
    let reg = s.config_dir.join(format!("projects/{P}.toml"));
    let before = std::fs::read_to_string(&reg).unwrap();
    let err = ssh_keys::choose_in(
        &d,
        P,
        &s.repo,
        "origin",
        &s.root.path().join("no-ssh"),
        "/nonexistent",
        None,
    )
    .unwrap_err();
    assert!(err.contains("remote is https"), "{err}");
    assert_eq!(std::fs::read_to_string(&reg).unwrap(), before);

    // The owner fixes the remote; a reload with nothing changed looks again.
    sh(
        &s.repo,
        &["remote", "set-url", "origin", s.origin.to_str().unwrap()],
    );
    let changed = d.reload_registration(P).unwrap();
    assert!(changed.is_empty(), "{changed:?}");
    assert!(ssh_keys::credential_problem_of(P).is_none());
    assert!(
        ssh_keys::credential_alerts(&d)
            .iter()
            .all(|(k, _, _)| *k != ssh_keys::credentials_alert_key(P)),
        "the git-credentials alert is gone"
    );
}
