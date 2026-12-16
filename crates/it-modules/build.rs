// SPDX-License-Identifier: GPL-3.0-or-later

//! Writes `it_modules!`, one `mod` per `.rs` file of `crates/daemon/tests/it` except `main.rs`.
//!
//! This is a crate of its own, not the daemon's build script, because a script that watches
//! `tests/it` reruns on every edit of a test file, and a rerun rebuilds the package's library
//! (the daemon's is about 314,000 lines). Here only this small crate is rebuilt.

use std::path::PathBuf;

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let dir = manifest.join("../daemon/tests/it");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={}", dir.display());
    let names = mason_modlist::test_modules(&dir).expect("read crates/daemon/tests/it");
    let text = mason_modlist::render("it_modules", "MODULES", "", &names);
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR")).join("it_modules.rs");
    mason_modlist::write_if_changed(&out, &text).expect("write it_modules.rs");
}
