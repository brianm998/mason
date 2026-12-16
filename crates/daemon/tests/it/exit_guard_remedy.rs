// SPDX-License-Identifier: GPL-3.0-or-later

//! The exit-script guard names the marker's removal as the fix for a wrongly marked script.

use std::path::Path;
use std::process::Command;

fn sh(dir: &Path, args: &[&str]) -> std::process::Output {
    Command::new(args[0])
        .args(&args[1..])
        .current_dir(dir)
        .output()
        .expect("run")
}

#[test]
fn a_cargo_only_script_with_a_grep_line_names_the_marker_as_the_fix() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let tmp = tempfile::tempdir().expect("tempdir");
    let d = tmp.path();
    std::fs::create_dir_all(d.join("scripts/exit")).unwrap();
    std::fs::create_dir_all(d.join("crates/x")).unwrap();
    std::fs::write(
        d.join("crates/x/Cargo.toml"),
        "[package]\nname = \"x\"\n",
    )
    .unwrap();
    for f in ["check-exit-guards.sh", "cargo-only.sh"] {
        std::fs::copy(root.join("scripts").join(f), d.join("scripts").join(f)).unwrap();
    }
    std::fs::write(
        d.join("scripts/exit/s1.sh"),
        "#!/usr/bin/env bash\n# SPDX-License-Identifier: GPL-3.0-or-later\n# mason: cargo-only\n\
         set -euo pipefail\ncargo test -p x\ngrep -q '^Summary: ' docs/stages/s1.md\n",
    )
    .unwrap();
    assert!(sh(d, &["git", "init", "-q"]).status.success());
    let out = sh(d, &["bash", "scripts/check-exit-guards.sh"]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("marked cargo-only but"), "{err}");
    assert!(
        err.contains("remove the '# mason: cargo-only' line so the script runs whole"),
        "{err}"
    );
}
