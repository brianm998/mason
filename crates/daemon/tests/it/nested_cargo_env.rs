// SPDX-License-Identifier: GPL-3.0-or-later

//! The variables a nested `cargo build` must not inherit (ring's `rerun-if-env-changed`).

use crate::support::{nested_cargo_env_removals, strip_nested_cargo_env};

const DROPPED: [&str; 9] = [
    "CARGO_MANIFEST_DIR",
    "CARGO_PKG_NAME",
    "CARGO_PKG_VERSION",
    "CARGO_BIN_EXE_masond",
    "CARGO_CRATE_NAME",
    "CARGO_PRIMARY_PACKAGE",
    "CARGO_TARGET_TMPDIR",
    "RUSTC_BOOTSTRAP",
    "OUT_DIR",
];

#[test]
fn removals_list_only_the_test_variables() {
    let mut names = DROPPED.to_vec();
    names.extend(["CARGO", "CARGO_HOME", "CARGO_TARGET_DIR", "PATH"]);
    assert_eq!(nested_cargo_env_removals(names), DROPPED.to_vec());
}

#[test]
fn stripping_marks_each_variable_removed() {
    // Set them in a scratch list rather than this process: the function reads the real
    // environment, so check the names the command records for what is present.
    let mut cmd = std::process::Command::new("cargo");
    strip_nested_cargo_env(&mut cmd);
    let expected =
        nested_cargo_env_removals(std::env::vars_os().filter_map(|(k, _)| k.into_string().ok()));
    assert!(
        !expected.is_empty(),
        "cargo sets CARGO_MANIFEST_DIR for a test binary"
    );
    for name in expected {
        let found = cmd
            .get_envs()
            .find(|(k, _)| *k == std::ffi::OsStr::new(&name));
        assert_eq!(found, Some((std::ffi::OsStr::new(&name), None)), "{name}");
    }
}
