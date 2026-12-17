// SPDX-License-Identifier: GPL-3.0-or-later
//! The crash tests wait on gate files, never on a fixed sleep.
#![cfg(unix)]

use crate::crash::gated_develop_script;

#[test]
fn the_gated_develop_script_waits_on_a_gate_and_has_no_fixed_sleep() {
    let dir = tempfile::tempdir().unwrap();
    let text = gated_develop_script(dir.path()).to_string();
    assert!(text.contains("touch '"), "{text}");
    assert!(text.contains("/started"), "{text}");
    assert!(text.contains("/calling"), "{text}");
    assert!(text.contains("while [ -d"), "{text}");
    assert!(text.contains("/release"), "{text}");
    assert!(!text.contains("sleep_ms"), "{text}");
}
