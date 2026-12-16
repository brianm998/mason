// SPDX-License-Identifier: GPL-3.0-or-later

//! Stage 2887: the phase lines of a test world's set-up. The switch is a parameter of a pure
//! function, so these tests never read or set the process environment.

use crate::support::{format_phase, SCRATCH_PHASES};

#[test]
fn off_writes_nothing() {
    for p in SCRATCH_PHASES {
        assert_eq!(format_phase(false, p, 5, "t"), None);
    }
}

#[test]
fn scratch_phases_in_order() {
    assert_eq!(SCRATCH_PHASES, ["sweep", "slot", "claim", "git"]);
    let lines: Vec<String> = SCRATCH_PHASES
        .iter()
        .map(|p| format_phase(true, p, 0, "t").unwrap())
        .collect();
    assert_eq!(
        lines,
        [
            "mason-world-phase sweep 0 t",
            "mason-world-phase slot 0 t",
            "mason-world-phase claim 0 t",
            "mason-world-phase git 0 t",
        ]
    );
}

#[test]
fn line_format() {
    assert_eq!(
        format_phase(true, "bin:mason", 12, "a::b").as_deref(),
        Some("mason-world-phase bin:mason 12 a::b")
    );
}
