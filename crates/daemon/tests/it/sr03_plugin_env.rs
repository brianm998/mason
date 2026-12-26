// SPDX-License-Identifier: GPL-3.0-or-later

//! SR-03: an extension starts from the allow-listed environment, not the daemon's.

use mason_daemon::plugins::launch_env;
use mason_plugins::host::{Launch, Plugin};
use serde_json::json;
use std::time::Duration;

/// The environment a process started as an extension with these needs sees.
fn seen_by_an_extension(needs: &[String]) -> String {
    let dir = tempfile::tempdir().unwrap();
    let l = Launch {
        dir: dir.path().to_path_buf(),
        run: vec!["/bin/sh".into(), "-c".into(), "env > env.txt".into()],
        log: None,
        env: launch_env(needs),
    };
    let mut p = Plugin::spawn(&l).unwrap();
    // It answers nothing: the call ends when the script has exited and closed its output.
    let _ = p.call("ping", &json!({}), Duration::from_secs(60));
    std::fs::read_to_string(dir.path().join("env.txt")).unwrap()
}

#[test]
fn an_extension_does_not_inherit_the_daemons_secrets() {
    std::env::set_var("SR03_DAEMON_SECRET", "hunter2");
    let env = seen_by_an_extension(&[]);
    assert!(!env.contains("SR03_DAEMON_SECRET"), "{env}");
    assert!(env.lines().any(|l| l.starts_with("PATH=")), "{env}");
}

#[test]
fn an_approved_env_need_reaches_the_extension() {
    std::env::set_var("SR03_NEED_TOKEN", "approved");
    std::env::set_var("SR03_OTHER_TOKEN", "not asked for");
    let env = seen_by_an_extension(&["env:SR03_NEED_TOKEN".into()]);
    assert!(
        env.lines().any(|l| l == "SR03_NEED_TOKEN=approved"),
        "{env}"
    );
    assert!(!env.contains("SR03_OTHER_TOKEN"), "{env}");
}
