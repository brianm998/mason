// SPDX-License-Identifier: GPL-3.0-or-later

//! With `[backups] keep = 2`, only the two newest takeover backups stay, and a `--check`
//! leaves no backup at all (#2403).

#![cfg(unix)]

use crate::support::*;
use crate::update::{source, start, wait_status};
use serde_json::json;
use std::time::Duration;

fn backups(s: &Scratch) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(s.data_dir.join("runtimes/backups"))
        .map(|rd| {
            rd.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

fn boots(s: &Scratch) -> String {
    std::fs::read_to_string(s.data_dir.join("runtimes/boots.log")).unwrap_or_default()
}

#[test]
fn only_the_newest_takeover_backups_stay_and_a_check_keeps_none() {
    let s = Scratch::new("true", json!({"steps": {}}));
    let src = source(
        &s,
        &[
            &[] as &[(&str, &str)],
            &[("f2", "x")],
            &[("f3", "x")],
            &[("f4", "x")],
        ],
    );
    let toml = s.config_dir.join("update.toml");
    let t = std::fs::read_to_string(&toml).unwrap();
    // Top-level keys come first, so the table goes last.
    std::fs::write(&toml, format!("{t}\n[backups]\nkeep = 2\n")).unwrap();
    let _m = start(&s);
    for sha in &src.shas[..3] {
        s.mason_ok(&["update", "--sha", sha]);
        wait_status(&s, "the takeover", 120, |v| v["running"] == sha.as_str());
        wait_for("the runtime to be recorded healthy", 120, || {
            boots(&s)
                .lines()
                .any(|l| l.contains(&format!("{sha} healthy")))
        });
        // The successor prunes right after it writes the mark.
        std::thread::sleep(Duration::from_millis(500));
    }
    let before = {
        wait_for("the older backups to be pruned", 60, || {
            backups(&s).len() == 2
        });
        backups(&s)
    };
    for _ in 0..2 {
        s.mason_ok(&["update", "--check", "--sha", &src.shas[3]]);
        assert_eq!(backups(&s), before, "a --check left a backup behind");
    }
    // The two that stay are the restore points of the running and the previous runtime.
    let v = wait_status(&s, "status", 30, |_| true);
    let listed = v["backups"].as_array().unwrap();
    assert_eq!(listed.len(), 2, "{v:#}");
    assert!(listed.iter().all(|b| b["restores_to"].is_string()), "{v:#}");
}
