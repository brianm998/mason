// SPDX-License-Identifier: GPL-3.0-or-later

//! What the stand-in CLIs share. A real CLI's model signs its commits with the line it was
//! given (task 4741); a stand-in's commits are made by scripts, so a `commit-msg` hook does it.

use std::path::Path;
use std::process::Command;

/// The line in backticks that the prompt or an argument tells the session to sign with.
pub fn told_line(text: &str) -> Option<String> {
    let at = text.rfind("`Co-Authored-By: ")? + 1;
    let len = text[at..].find('`')?;
    Some(text[at..at + len].to_string())
}

/// Every `git commit` under `cmd` ends with `line`, unless the message credits someone already.
pub fn sign_commits(cmd: &mut Command, line: &str) {
    let Ok(o) = Command::new("git")
        .args(["rev-parse", "--absolute-git-dir"])
        .output()
    else {
        return;
    };
    if !o.status.success() {
        return;
    }
    let git_dir = String::from_utf8_lossy(&o.stdout).trim().to_string();
    let hooks = Path::new(&git_dir).join("standin-hooks");
    if write_hook(&hooks).is_err() {
        return;
    }
    let n: usize = std::env::var("GIT_CONFIG_COUNT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    cmd.env("GIT_CONFIG_COUNT", (n + 1).to_string())
        .env(format!("GIT_CONFIG_KEY_{n}"), "core.hooksPath")
        .env(format!("GIT_CONFIG_VALUE_{n}"), &hooks)
        .env("STANDIN_CREDIT", line);
}

fn write_hook(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let hook = dir.join("commit-msg");
    std::fs::write(
        &hook,
        "#!/bin/sh\ngrep -qi '^co-authored-by:' \"$1\" && exit 0\n\
         git interpret-trailers --in-place --trailer \"$STANDIN_CREDIT\" \"$1\"\n",
    )?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}
