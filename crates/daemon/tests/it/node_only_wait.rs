// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]
// Unix-only: the scratch daemon runs step hosts.

//! A project with no GitHub route has only nodes to go to, so its check is never said to wait on
//! GitHub (#3268). Nothing here asserts a duration.

use crate::support::*;
use mason_daemon::hostedcheck::{waits_on_github, CheckSpec};
use std::time::Duration;

#[test]
fn a_project_without_github_is_never_said_to_wait_on_github() {
    let s = Scratch::new("true", happy_script());
    std::fs::write(
        s.config_dir.join("daemon.toml"),
        "[nodes]\nenabled = true\ncoordinator_only = true\n",
    )
    .unwrap();
    let d = s.start();
    let work = tempfile::tempdir().unwrap();
    let spec = CheckSpec {
        id_prefix: "t0r1-check".into(),
        log_dir: work.path().join("logs"),
        cmd: "true".into(),
        build: None,
        cwd: s.repo.clone(),
        env: vec![],
        limit: Duration::from_secs(60),
        tree: "tree-a".into(),
        stop: None,
        holds: Default::default(),
        label: String::new(),
        place: None,
        global: false,
        reuse_delivered: false,
    };
    assert!(
        !waits_on_github(&d, &spec),
        "a check with no GitHub setup was said to wait on GitHub"
    );
}
