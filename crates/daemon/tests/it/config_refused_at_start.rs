// SPDX-License-Identifier: GPL-3.0-or-later

//! Task #3990: a configuration file that cannot be read stops masond as a refusal, not as a
//! crash, and a build that cannot read the live files never takes over.

#![cfg(unix)]

use crate::support::*;
use mason_daemon::update::{Boots, Runtimes};
use serde_json::json;
use std::os::unix::fs::PermissionsExt;

/// A project file with a syntax error on its second line.
const BROKEN: &str = "path = \"x\"\nbase = [\n";

#[test]
fn a_bad_project_file_at_start_is_a_refusal_and_marks_no_build_bad() {
    let s = Scratch::new("true", json!({"steps": {}}));
    // Two runtimes, so that a counted crash would have one to roll back to.
    let rt = Runtimes::new(&s.data_dir);
    for sha in ["bbbb", "aaaa"] {
        std::fs::create_dir_all(rt.dir(sha)).unwrap();
        let script = format!(
            "#!/bin/sh\nexec '{}' \"$@\"\n",
            env!("CARGO_BIN_EXE_masond")
        );
        std::fs::write(rt.masond(sha), script).unwrap();
        std::fs::set_permissions(rt.masond(sha), std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(rt.dir(sha).join("READY"), "").unwrap();
        rt.set_current(sha).unwrap();
    }
    let file = s.config_dir.join("projects/broken.toml");
    std::fs::write(&file, BROKEN).unwrap();
    // More starts than the crash rule allows.
    for _ in 0..4 {
        let mut m = s.masond(&["--managed"], &[]);
        let mut code = None;
        wait_for("masond to refuse", 60, || {
            code = m.child.try_wait().unwrap().map(|st| st.code());
            code.is_some()
        });
        assert_eq!(code, Some(Some(1)));
    }
    let events: Vec<String> = Boots::new(&rt).all().into_iter().map(|b| b.event).collect();
    assert_eq!(events, ["start", "refused"].repeat(4));
    assert_eq!(rt.rollback(), None);
    assert_eq!(rt.current().as_deref(), Some("aaaa"));
    let named = file.display().to_string();
    let alert = rt.alert().expect("the owner is told");
    assert!(alert.contains(&named) && alert.contains("line "), "{alert}");
    let o = s.mason(&["status"]);
    let said = String::from_utf8_lossy(&o.stderr);
    assert!(!o.status.success() && said.contains(&named), "{said}");

    // daemon.toml is read before the daemon starts: a refusal too.
    std::fs::remove_file(&file).unwrap();
    std::fs::write(s.config_dir.join("daemon.toml"), "[daemon\n").unwrap();
    // As the loader records before it starts a runtime.
    Boots::new(&rt).record(mason_daemon::daemon::now_ms(), "aaaa", "start");
    let mut m = s.masond(&["--runtime-sha", "aaaa"], &[]);
    wait_for("masond to refuse", 60, || {
        m.child.try_wait().unwrap().is_some()
    });
    assert_eq!(Boots::new(&rt).all().pop().unwrap().event, "refused");
    let alert = rt.alert().unwrap();
    assert!(alert.contains("daemon.toml"), "{alert}");
}

#[test]
fn an_update_whose_build_cannot_read_the_live_config_is_refused() {
    let s = Scratch::new("true", json!({"steps": {}}));
    let _src = crate::update::source(&s, &[&[]]);
    let _m = crate::update::start(&s);
    // Broken after the running daemon read its files: only the new build would meet it.
    let file = s.config_dir.join("projects/broken.toml");
    std::fs::write(&file, BROKEN).unwrap();
    let o = s.mason(&["update"]);
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(!o.status.success(), "{said}");
    assert!(
        said.contains(&file.display().to_string()) && said.contains("line "),
        "{said}"
    );
    let v = crate::update::status(&s);
    assert!(
        v["running"].is_null() && v["current"].is_null(),
        "nothing was switched: {v:#}"
    );
}

/// `[health]` in the live file made every new build's self-test fail (2027-01-01).
#[test]
fn the_documented_tables_of_daemon_toml_can_be_read() {
    let s = Scratch::new("true", json!({"steps": {}}));
    std::fs::write(
        s.config_dir.join("daemon.toml"),
        "[health]\nowner_wait_window_h = 1\n\n[diagnose]\nproblems_per_day = 2\n\n\
         [coverage]\nrefresh_stale = 5\n\n[exitcov]\nrunner_hours_a_day = 2\n",
    )
    .unwrap();
    assert_eq!(mason_daemon::config_check::check(&s.config_dir), Ok(()));
    let health = mason_daemon::config::load_health(&s.config_dir).unwrap();
    assert_eq!(health.unwrap().owner_wait_window_h, 1);
}
