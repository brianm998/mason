// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]
// Unix-only: runs the bash guard scripts.

//! The SPDX and DCO checks reject bad samples and accept good ones (the part of s00 that is not a build).

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn passes(script: &str, args: &[&Path]) -> bool {
    Command::new("bash")
        .arg(script)
        .args(args)
        .current_dir(root())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap()
        .success()
}

#[test]
fn the_spdx_and_dco_checks_reject_bad_samples_and_accept_good() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    let w = |n: &str, s: &str| {
        let p = d.join(n);
        std::fs::write(&p, s).unwrap();
        p
    };
    let good = w(
        "good.rs",
        "// SPDX-License-Identifier: GPL-3.0-or-later\nfn main() {}\n",
    );
    let bad = w("bad.rs", "fn main() {}\n");
    assert!(passes("scripts/check-spdx.sh", &[&good]));
    assert!(!passes("scripts/check-spdx.sh", &[&bad]));

    let good = w("good.msg", "x\n\nSigned-off-by: A B <a@example.com>\n");
    let bad = w("bad.msg", "x\n\nno sign off here\n");
    assert!(passes(
        "scripts/check-dco.sh",
        &[Path::new("--message"), &good]
    ));
    assert!(!passes(
        "scripts/check-dco.sh",
        &[Path::new("--message"), &bad]
    ));
}
