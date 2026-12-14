// SPDX-License-Identifier: GPL-3.0-or-later

//! A self-test that fails with megabytes of output is reported by its first line (#2405),
//! not as "did not finish": its output goes to a file, never a pipe.

#![cfg(unix)]

use crate::support::*;
use serde_json::json;

#[test]
fn a_noisy_failing_self_test_is_reported_by_its_first_line() {
    let s = Scratch::new("true", json!({"steps": {}}));
    let _src = crate::update::source(&s, &[&[("selftest-noisy", "x")]]);
    let _m = crate::update::start(&s);
    let o = s.mason(&["update"]);
    assert!(!o.status.success(), "the update must fail");
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(said.contains("noisy failure first line"), "{:.2000}", said);
    assert!(!said.contains("did not finish"), "{:.2000}", said);
    let v = crate::update::status(&s);
    assert_eq!(v["phase"], "failed", "{v:#}");
    assert!(
        v["error"]
            .as_str()
            .unwrap_or("")
            .contains("noisy failure first line"),
        "{v:#}"
    );
    let backups = s.data_dir.join("runtimes").join("backups");
    let found = std::fs::read_dir(&backups)
        .unwrap()
        .filter_map(|e| e.ok())
        .any(|e| {
            e.file_name()
                .to_string_lossy()
                .ends_with(".selftest-output.txt")
                && e.metadata().map(|m| m.len() > 3_000_000).unwrap_or(false)
        });
    assert!(
        found,
        "the full output file is kept in {}",
        backups.display()
    );
}
