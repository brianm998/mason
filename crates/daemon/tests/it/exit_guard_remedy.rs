// SPDX-License-Identifier: GPL-3.0-or-later

//! The exit-script guard names the marker's removal as the fix for a wrongly marked script, and
//! fails a script that would hand a test daemon the agent's run token or wait for it for ever.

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
    std::fs::write(d.join("crates/x/Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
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

/// The guard's verdict on a tree holding only this exit script.
fn guard_on(body: &str) -> (bool, String) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let tmp = tempfile::tempdir().expect("tempdir");
    let d = tmp.path();
    std::fs::create_dir_all(d.join("scripts/exit")).unwrap();
    std::fs::create_dir_all(d.join("crates/x")).unwrap();
    std::fs::write(d.join("crates/x/Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
    std::fs::copy(
        root.join("scripts/check-exit-guards.sh"),
        d.join("scripts/check-exit-guards.sh"),
    )
    .unwrap();
    std::fs::write(
        d.join("scripts/exit/s1-real.sh"),
        format!("#!/usr/bin/env bash\nset -euo pipefail\n{body}"),
    )
    .unwrap();
    assert!(sh(d, &["git", "init", "-q"]).status.success());
    let out = sh(d, &["bash", "scripts/check-exit-guards.sh"]);
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn a_script_that_keeps_the_run_token_or_waits_without_a_limit_fails_the_guard() {
    let start = "\"$bin/masond\" --data-dir \"$root/d\" &\n";
    let (ok, err) = guard_on(start);
    assert!(!ok);
    assert!(
        err.contains("s1-real.sh:3:") && err.contains("MASON_RUN_TOKEN"),
        "{err}"
    );

    for drop in [". scripts/lib/e2e.sh", "unset MASON_RUN_TOKEN"] {
        let (ok, err) = guard_on(&format!("{drop}\n{start}"));
        assert!(
            !ok && err.contains("--port 0") && !err.contains("MASON_RUN_TOKEN"),
            "{drop}: {err}"
        );
        let (ok, err) = guard_on(&format!("{drop}\n\"$bin/mason\" --data-dir d status\n"));
        assert!(ok, "{drop}: {err}");
    }

    for wait in [
        "until m status >/dev/null 2>&1; do sleep 0.1; done\n",
        "until [ -s \"$root/d/daemon.json\" ]; do\n  sleep 0.1\ndone\n",
    ] {
        let (ok, err) = guard_on(&format!("unset MASON_RUN_TOKEN\n{wait}"));
        assert!(!ok, "{wait}");
        assert!(
            err.contains("s1-real.sh:4:") && err.contains("daemon_wait"),
            "{err}"
        );
    }
    let (ok, err) =
        guard_on("until m status >/dev/null 2>&1; do\n  [ $SECONDS -lt $end ] || exit 1\ndone\n");
    assert!(ok, "{err}");
}

#[test]
fn daemon_launches_require_the_clean_environment_and_only_port_zero() {
    let setup = ". scripts/lib/e2e.sh\ne2e_root test\n";
    for launch in [
        "masond --data-dir d",
        "target/debug/masond --port 9040",
        "\"$bin/masond\" --port 0 --port 99",
        "env X=1 \"$bin/masond\" \\\n  --port 42",
    ] {
        let (ok, err) = guard_on(&format!("{setup}{launch}\n"));
        assert!(
            !ok && err.contains("s1-real.sh:5:") && err.contains("--port 0"),
            "{launch}: {err}"
        );
    }
    let (ok, err) = guard_on(". scripts/lib/e2e.sh\n\"$bin/masond\" --port 0\n");
    assert!(
        !ok && err.contains("s1-real.sh:4:") && err.contains("e2e_env"),
        "{err}"
    );
    let (ok, err) = guard_on(&format!("{setup}\"$bin/masond\" --port 0 &\n"));
    assert!(ok, "{err}");
}
