// SPDX-License-Identifier: GPL-3.0-or-later

//! Stage 2887: the phase lines of a test world's set-up. The switch is a parameter of a pure
//! function, so these tests never read or set the process environment.

use crate::support::{format_phase, write_line, SCRATCH_PHASES};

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

/// Records each write by itself, as unbuffered stderr would see them.
struct Writes(Vec<Vec<u8>>);

impl std::io::Write for Writes {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.push(buf.to_vec());
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Stage 4720: a line written in pieces lets libtest's `test … ok` land inside it.
#[test]
fn a_stderr_line_is_one_write() {
    let mut out = Writes(vec![]);
    write_line(&mut out, "mason-world-wait 1234 some::test");
    assert_eq!(out.0, [b"mason-world-wait 1234 some::test\n".to_vec()]);
}
