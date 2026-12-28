// SPDX-License-Identifier: GPL-3.0-or-later

//! #2880: stage-note format is checked once, by `scripts/check-stage-notes.sh`, not by a `grep`
//! line in each exit script; and every exit script that only runs `cargo test` carries the
//! `# mason: cargo-only` mark. Reads files and runs two shell scripts; no timing.

use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn exit_scripts() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(root().join("scripts/exit"))
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            let n = p.file_name().unwrap().to_string_lossy().to_string();
            n.starts_with('s')
                && n.ends_with(".sh")
                && !n.ends_with("-real.sh")
                && !n.ends_with("-manual.sh")
        })
        .collect();
    v.sort();
    v
}

fn problems(script: &Path) -> String {
    let out = Command::new("bash")
        .arg(root().join("scripts/cargo-only.sh"))
        .arg("problems")
        .arg(script)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn is_marked(script: &Path) -> bool {
    std::fs::read_to_string(script)
        .unwrap()
        .lines()
        .any(|l| l == "# mason: cargo-only")
}

/// Runs the check over a scratch tree; (exit ok, stdout).
fn run_check(tree: &Path) -> (bool, String) {
    let out = Command::new("bash")
        .arg(root().join("scripts/check-stage-notes.sh"))
        .env("STAGE_NOTES_ROOT", tree)
        .output()
        .unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).to_string(),
    )
}

fn scratch(name: &str, exempt: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("stage-notes-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let st = dir.join("docs/stages");
    std::fs::create_dir_all(&st).unwrap();
    std::fs::write(st.join("s1.md"), "# s1\n\nSummary: has one.\n").unwrap();
    std::fs::write(st.join("s2.md"), "# s2\n\nno summary here\n").unwrap();
    std::fs::write(st.join("s3.md"), "# s3\n\nnone either\n").unwrap();
    std::fs::write(st.join("summary-exempt.txt"), exempt).unwrap();
    dir
}

#[test]
fn the_stage_note_check_fails_exactly_the_note_without_a_summary() {
    let dir = scratch("one", "s3.md\n");
    let (ok, out) = run_check(&dir);
    assert!(!ok);
    assert!(out.contains("test stage_note_summary::s1 ... ok"), "{out}");
    assert!(
        out.contains("test stage_note_summary::s2 ... FAILED"),
        "{out}"
    );
    assert!(out.contains("test stage_note_summary::s3 ... ok"), "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_empty_exempt_list_fails_every_note_without_a_summary() {
    let dir = scratch("empty", "");
    let (ok, out) = run_check(&dir);
    assert!(!ok);
    assert!(out.contains("test stage_note_summary::s1 ... ok"), "{out}");
    assert!(
        out.contains("test stage_note_summary::s2 ... FAILED"),
        "{out}"
    );
    assert!(
        out.contains("test stage_note_summary::s3 ... FAILED"),
        "{out}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_real_stage_notes_pass_the_check() {
    let (ok, out) = run_check(&root());
    assert!(
        ok,
        "{}",
        out.lines()
            .filter(|l| l.ends_with("FAILED"))
            .collect::<Vec<_>>()
            .join("\n")
    );
}

#[test]
fn marked_scripts_are_cargo_only_and_no_unmarked_one_could_be() {
    let mut bad = Vec::new();
    for s in exit_scripts() {
        let p = problems(&s);
        if is_marked(&s) {
            if !p.is_empty() {
                bad.push(format!("{}: marked but {p}", s.display()));
            }
        } else {
            let text = std::fs::read_to_string(&s).unwrap();
            let mut lines: Vec<&str> = text.lines().collect();
            if let Some(i) = lines
                .iter()
                .position(|l| l.contains("SPDX-License-Identifier"))
            {
                lines.insert(i + 1, "# mason: cargo-only");
                let tmp = std::env::temp_dir().join(format!(
                    "marked-{}-{}.sh",
                    std::process::id(),
                    s.file_name().unwrap().to_string_lossy()
                ));
                std::fs::write(&tmp, lines.join("\n") + "\n").unwrap();
                let q = problems(&tmp);
                let _ = std::fs::remove_file(&tmp);
                if q.is_empty() {
                    bad.push(format!("{}: unmarked but cargo-only", s.display()));
                }
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn odd_lines_of_a_marked_script_are_judged_line_by_line() {
    let tmp = std::env::temp_dir().join(format!("cargo-only-odd-{}.sh", std::process::id()));
    let judge = |body: &[u8]| {
        std::fs::write(&tmp, body).unwrap();
        problems(&tmp)
    };
    // Blank lines, comments (one holds a byte that is not UTF-8), allowed lines, no final newline.
    let good = b"# mason: cargo-only\n\n \t\n\t# c \\\n  # \xff\nset -euo pipefail\n\
        cd \"$(dirname \"$0\")/../..\"\necho \"h\xc3\xa9 ; |\"\ncargo test -p a \"b c\"";
    assert_eq!(judge(good), "");
    for line in [
        "cargo test x ",
        " cargo test x",
        "cargo test\tx",
        "cargo test x \\",
        "cargo test x # c",
        "cargo test \"$x\"",
        "cargo test x; ls",
        "x # c",
    ] {
        assert_eq!(
            judge(format!("# mason: cargo-only\ncargo test z\n{line}").as_bytes()),
            // `problems` trims what the script printed.
            format!("line is more than cargo test: {line}").trim_end(),
        );
    }
    assert_eq!(judge(b"# mason: cargo-only\n"), "no cargo test line");
    assert_eq!(judge(b""), "not marked");
    assert_eq!(judge(b"# mason: cargo-only \ncargo test z\n"), "not marked");
    assert!(judge(b"# mason: cargo-only\ncargo test z\0\n").contains("Binary file"));
    let _ = std::fs::remove_file(&tmp);
}

#[test]
fn no_exit_script_still_greps_the_stage_note_summary() {
    let mut bad = Vec::new();
    for s in exit_scripts() {
        for l in std::fs::read_to_string(&s).unwrap().lines() {
            if l.starts_with("grep -q '^Summary: ' docs/stages/") {
                bad.push(s.display().to_string());
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn the_exempt_list_names_only_notes_that_exist_and_lack_a_summary() {
    let st = root().join("docs/stages");
    let list = std::fs::read_to_string(st.join("summary-exempt.txt")).unwrap();
    let mut bad = Vec::new();
    for n in list.lines().filter(|l| !l.is_empty()) {
        match std::fs::read_to_string(st.join(n)) {
            Err(_) => bad.push(format!("{n}: no such note")),
            Ok(t) if t.lines().any(|l| l.starts_with("Summary: ")) => {
                bad.push(format!("{n}: has a Summary line, remove it from the list"))
            }
            Ok(_) => {}
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}
