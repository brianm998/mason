// SPDX-License-Identifier: GPL-3.0-or-later

//! `scripts/install.sh` against a fake `file://` release: with a signing key pinned, what
//! `minisign` says decides whether anything is installed. `minisign` is a stand-in here; the
//! real check is exit script s274.

use std::path::Path;
use std::process::{Command, Output};

const VERSION: &str = "9.9.9";

/// Runs `script` in `dir` with `sh -e`. The stand-ins are written by a child, so this process
/// never holds a write handle on a file that is about to be executed (ETXTBSY).
fn sh(dir: &Path, script: &str) {
    let status = Command::new("sh")
        .args(["-ec", script])
        .current_dir(dir)
        .status()
        .expect("sh runs");
    assert!(status.success(), "{script}");
}

/// Builds the release, then installs it into `dir/prefix` with a `minisign` exiting `verdict`.
fn install(dir: &Path, verdict: u8) -> Output {
    publish(dir, VERSION, verdict);
    run(dir, &["--version", VERSION])
}

/// Puts a release of `version` in `dir/rel`, replacing the `SHA256SUMS` there.
fn publish(dir: &Path, version: &str, verdict: u8) {
    sh(
        dir,
        &format!(
            r#"a=$(uname -m); case "$a" in arm64|aarch64) a=aarch64 ;; *) a=x86_64 ;; esac
case "$(uname -s)" in Darwin) t=$a-apple-darwin ;; *) t=$a-unknown-linux-gnu ;; esac
mkdir -p rel pkg shim
printf '#!/bin/sh\necho "mason {version} test"\n' > pkg/mason
chmod 755 pkg/mason
f=mason-{version}-$t.tar.gz
tar -czf "rel/$f" -C pkg mason
h=$( (sha256sum "rel/$f" 2>/dev/null || shasum -a 256 "rel/$f") | cut -d' ' -f1)
echo "$h  $f" > rel/SHA256SUMS
echo placeholder > rel/SHA256SUMS.minisig
printf '#!/bin/sh\nexit {verdict}\n' > shim/minisign
chmod 755 shim/minisign"#
        ),
    );
}

/// Runs install.sh against `dir/rel` with `extra` arguments.
fn run(dir: &Path, extra: &[&str]) -> Output {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/install.sh");
    Command::new("bash")
        .arg(script)
        .arg("--no-profile")
        .args(extra)
        .arg("--base-url")
        .arg(format!("file://{}", dir.join("rel").display()))
        .arg("--prefix")
        .arg(dir.join("prefix"))
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", dir.join("shim").display()),
        )
        .env_remove("MASON_MINISIGN_PUBKEY")
        .output()
        .expect("bash runs")
}

#[test]
fn a_pinned_key_release_installs_nothing_when_its_signature_does_not_verify() {
    let dir = tempfile::tempdir().unwrap();
    let out = install(dir.path(), 1);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{err}");
    assert!(err.contains("SIGNATURE CHECK FAILED"), "{err}");
    assert!(!dir.path().join("prefix/bin/mason").exists());
}

#[test]
fn a_pinned_key_release_installs_when_its_signature_verifies() {
    let dir = tempfile::tempdir().unwrap();
    let out = install(dir.path(), 0);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{err}");
    assert!(dir.path().join("prefix/bin/mason").exists());
}

/// What the installed stand-in `mason` says its version is.
fn installed(dir: &Path) -> String {
    let out = Command::new("bash")
        .arg(dir.join("prefix/bin/mason"))
        .output()
        .expect("bash runs");
    let line = String::from_utf8_lossy(&out.stdout);
    line.split_whitespace().nth(1).unwrap_or_default().into()
}

#[test]
fn latest_installs_a_newer_signed_release() {
    let dir = tempfile::tempdir().unwrap();
    publish(dir.path(), "9.9.9", 0);
    let out = run(dir.path(), &["--version", "9.9.9"]);
    assert!(out.status.success(), "{out:?}");
    publish(dir.path(), "9.10.0", 0);
    let out = run(dir.path(), &[]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(installed(dir.path()), "9.10.0");
}

#[test]
fn latest_refuses_an_older_signed_release() {
    let dir = tempfile::tempdir().unwrap();
    let out = install(dir.path(), 0);
    assert!(out.status.success(), "{out:?}");
    publish(dir.path(), "9.9.8", 0);
    let out = run(dir.path(), &[]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{err}");
    assert!(err.contains("older"), "{err}");
    assert_eq!(installed(dir.path()), VERSION);
    let out = run(dir.path(), &["--version", "9.9.8"]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(installed(dir.path()), "9.9.8");
}
