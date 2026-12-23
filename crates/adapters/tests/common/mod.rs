// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(dead_code)]

use std::path::PathBuf;

/// A scratch directory. On Unix it lives under `/tmp`, because the paths must
/// stay short enough for an AF_UNIX socket; Windows has no `/tmp`, so it uses
/// the platform temp dir.
pub fn short_tempdir() -> std::io::Result<tempfile::TempDir> {
    #[cfg(unix)]
    {
        tempfile::tempdir_in("/tmp")
    }
    #[cfg(windows)]
    {
        tempfile::tempdir()
    }
}

/// The `step-host` binary. It belongs to another package, so cargo only builds
/// it for `cargo test --workspace`; build it on demand otherwise.
pub fn step_host_bin() -> PathBuf {
    // A sharded run's build job shipped the binaries (`scripts/test-shard.py --prebuilt`) and
    // names where they are: a nested build here would recompile the workspace.
    if let Some(dir) = std::env::var_os("MASON_PREBUILT_BINS") {
        let bin = PathBuf::from(dir).join("step-host");
        if bin.exists() {
            return bin;
        }
    }
    let exe = std::env::current_exe().unwrap();
    let target = exe.parent().unwrap().parent().unwrap(); // target/debug
    let bin = target.join("step-host");
    // The suite's build step built it (#2891): run no nested cargo.
    if std::env::var_os("MASON_TEST_HELPERS_BUILT").is_some() {
        assert!(
            bin.exists(),
            "{} is missing: the helper binaries are built by the suite's build step; run \
             `scripts/build-test-helpers.sh`",
            bin.display()
        );
        return bin;
    }
    static BUILT: std::sync::Once = std::sync::Once::new();
    BUILT.call_once(|| {
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
        let mut cmd = std::process::Command::new(cargo);
        cmd.args(["build", "-q", "-p", "mason-step-host", "--bin", "step-host"]);
        // RUSTC_BOOTSTRAP (s634) and cargo's per-test variables make `ring`'s build script
        // rerun, recompiling the workspace the suite's build just compiled.
        for name in
            nested_cargo_env_removals(std::env::vars_os().filter_map(|(k, _)| k.into_string().ok()))
        {
            cmd.env_remove(name);
        }
        let ok = cmd.status().unwrap().success();
        assert!(ok, "could not build step-host");
    });
    bin
}

/// The variables to drop from a nested `cargo`, given the names of the current environment.
/// Cargo and `scripts/test-shard.py` set these for a test binary; `ring`'s build script declares
/// `rerun-if-env-changed` for `CARGO_MANIFEST_DIR` and `CARGO_PKG_NAME`, so a nested build that
/// kept them reruns it and rebuilds rustls and everything above it. It watches `OUT_DIR` too, which
/// cargo sets for the tests of a package with a build script (`mason-daemon`): a nested build that
/// kept it leaves the next cargo call, which has none, to rebuild again. `CARGO`, `CARGO_HOME`,
/// `CARGO_TARGET_DIR`, `CARGO_BUILD_*` and the like are kept: the nested build needs them.
/// This is a copy of the one in `crates/daemon/tests/support/mod.rs`; keep the two in step.
pub fn nested_cargo_env_removals<I, S>(names: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    names
        .into_iter()
        .map(|n| n.as_ref().to_string())
        .filter(|n| {
            matches!(
                n.as_str(),
                "CARGO_MANIFEST_DIR"
                    | "CARGO_MANIFEST_PATH"
                    | "CARGO_CRATE_NAME"
                    | "CARGO_PRIMARY_PACKAGE"
                    | "CARGO_TARGET_TMPDIR"
                    | "RUSTC_BOOTSTRAP"
                    | "OUT_DIR"
            ) || n.starts_with("CARGO_PKG_")
                || n.starts_with("CARGO_BIN_")
        })
        .collect()
}
