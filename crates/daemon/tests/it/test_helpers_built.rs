// SPDX-License-Identifier: GPL-3.0-or-later

//! The suite's build step builds the test helper binaries once (#2891); tests find them instead
//! of running a nested `cargo build`. No cargo runs here and nothing is timed.

use crate::support::helper_path;
use std::path::Path;
use std::process::Command;

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").leak()
}

#[test]
fn a_built_helper_that_exists_is_returned() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("masond"), b"x").unwrap();
    assert_eq!(
        helper_path(d.path(), "masond", true).unwrap(),
        Some(d.path().join("masond"))
    );
}

#[test]
fn a_built_helper_that_is_missing_names_the_build_step() {
    let d = tempfile::tempdir().unwrap();
    let e = helper_path(d.path(), "masond", true).unwrap_err();
    assert!(e.contains("build step"), "{e}");
    assert!(e.contains("scripts/build-test-helpers.sh"), "{e}");
}

#[test]
fn an_unbuilt_helper_is_left_to_the_caller() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("masond"), b"x").unwrap();
    assert_eq!(helper_path(d.path(), "masond", false).unwrap(), None);
}

/// Run the script with `cargo` replaced by a shim that records its arguments.
fn shim_run(args: &[&str]) -> String {
    let d = tempfile::tempdir().unwrap();
    let log = d.path().join("log");
    let shim = d.path().join("cargo");
    std::fs::write(
        &shim,
        format!("#!/bin/sh\necho \"$@\" >> {}\n", log.display()),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = format!(
        "{}:{}",
        d.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let out = Command::new("bash")
        .arg(root().join("scripts/build-test-helpers.sh"))
        .args(args)
        .current_dir(root())
        .env("PATH", path)
        .env("CARGO_TARGET_DIR", d.path().join("t"))
        .env_remove("MASON_GATES")
        .output()
        .unwrap();
    assert!(out.status.success(), "{:?}", out);
    std::fs::read_to_string(&log).unwrap_or_default()
}

#[test]
fn the_script_builds_the_helpers_for_the_workspace_only() {
    let all = shim_run(&["--workspace"]);
    for bin in [
        "masond",
        "mason",
        "step-host",
        "mason-mcp",
        "fake-claude",
        "fake-codex",
        "fake-github",
        "fake-opencode",
    ] {
        assert!(all.contains(&format!("--bin {bin}")), "{bin}: {all}");
    }
    assert!(
        all.contains("--features test-config"),
        "masond needs its test hooks: {all}"
    );
    assert_eq!(shim_run(&["-p", "mason-core"]), "");
    assert!(
        shim_run(&["-p", "mason-core", "-p", "mason-adapters", "--test", "x"])
            .contains("--bin step-host")
    );
}

#[test]
fn every_test_running_command_sets_the_flag() {
    let text = std::fs::read_to_string(root().join(".mason/mason.toml")).unwrap();
    let def = mason_definition::parse(&text).unwrap_or_else(|p| panic!("{p:?}"));
    let s = def.testing.suite("cargo-workspace").expect("the suite");
    let get = |k: &str| {
        match k {
            "command" => Some(s.command.clone()),
            "rerun" => s.rerun.clone(),
            "fast_command" => s.fast_command.clone(),
            "shard_command" => s.shard_command.clone(),
            "dev_command" => s.dev_command.clone(),
            "dev_shard_command" => s.dev_shard_command.clone(),
            "build" => s.build.clone(),
            _ => s.dev_build.clone(),
        }
        .unwrap_or_else(|| panic!("{k} is unset"))
    };
    for k in [
        "command",
        "rerun",
        "fast_command",
        "shard_command",
        "dev_command",
        "dev_shard_command",
    ] {
        let c = get(k);
        let c = c.strip_prefix(": {packages}; ").unwrap_or(&c);
        assert!(c.starts_with("MASON_TEST_HELPERS_BUILT=1 "), "{k}: {c}");
    }
    for k in ["build", "dev_build"] {
        assert!(get(k).contains("build-test-helpers.sh"), "{k}");
    }
}
