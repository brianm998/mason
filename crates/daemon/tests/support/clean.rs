// SPDX-License-Identifier: GPL-3.0-or-later

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

const INPUTS: &str = include_str!("../../../../scripts/lib/test-env.txt");

pub fn root() -> tempfile::TempDir {
    #[cfg(unix)]
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    #[cfg(not(unix))]
    let dir = tempfile::tempdir().unwrap();
    prepare(dir.path());
    dir
}

/// Each world exposes individual toolchain programs, never the rest of ~/.cargo/bin.
pub(super) fn prepare(root: &Path) {
    for dir in ["home", "codex", "tmp", "tools", "stubs"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    #[cfg(unix)]
    for tool in [
        "cargo",
        "rustc",
        "rustdoc",
        "rustup",
        "rustfmt",
        "cargo-fmt",
        "cargo-clippy",
        "clippy-driver",
    ] {
        expose_host_tool(root, tool);
    }
}

/// Make only the requested executable visible in this world's PATH.
#[cfg(unix)]
pub fn expose_host_tool(root: &Path, tool: &str) -> bool {
    let path = env::var_os("PATH").unwrap_or_default();
    let Some(src) = env::split_paths(&path)
        .filter(|p| p.is_absolute())
        .map(|p| p.join(tool))
        .find(|p| p.is_file())
    else {
        return false;
    };
    std::os::unix::fs::symlink(src, root.join("tools").join(tool)).unwrap();
    true
}

pub fn command(root: &Path, program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut cmd = Command::new(program);
    cmd.env_clear();
    for name in INPUTS
        .lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.split_whitespace().next())
    {
        if let Some(value) = env::var_os(name) {
            cmd.env(name, value);
        } else if let Some(dir) = match name {
            "CARGO_HOME" => Some(".cargo"),
            "RUSTUP_HOME" => Some(".rustup"),
            "GRADLE_USER_HOME" => Some(".gradle"),
            _ => None,
        } {
            if let Some(home) = env::var_os("HOME") {
                cmd.env(name, PathBuf::from(home).join(dir));
            }
        }
    }
    cmd.env("HOME", root.join("home"))
        .env("CODEX_HOME", root.join("codex"))
        .env("TMPDIR", root.join("tmp"))
        .env(
            "PATH",
            format!(
                "{}/stubs:{}/home/.local/bin:{}/tools:/usr/bin:/bin:/usr/sbin:/sbin",
                root.display(),
                root.display(),
                root.display()
            ),
        );
    cmd
}
