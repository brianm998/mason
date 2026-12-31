// SPDX-License-Identifier: GPL-3.0-or-later
//! scripts/lib/e2e.sh (decision 2898): the once-per-tree build, `wait_for`, the exit trap, and the
//! scan that no converted exit script has a fixed `sleep`. Results only; nothing here times anything.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

/// Run `body` in bash from `cwd` with e2e.sh sourced and `path_front` first on PATH.
fn bash(cwd: &Path, path_front: Option<&Path>, body: &str) -> Output {
    let lib = repo_root().join("scripts/lib/e2e.sh");
    let mut path = String::new();
    if let Some(p) = path_front {
        path = format!("{}:", p.display());
    }
    path.push_str(&std::env::var("PATH").unwrap());
    Command::new("bash")
        .arg("-c")
        .arg(format!(". '{}'\n{body}", lib.display()))
        .current_dir(cwd)
        .env("PATH", path)
        .output()
        .unwrap()
}

fn git(dir: &Path, args: &[&str]) {
    let st = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(dir)
        .status()
        .unwrap();
    assert!(st.success(), "git {args:?}");
}

#[test]
fn e2e_build_runs_cargo_once_for_the_same_tree() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    std::fs::write(repo.join("f"), "x").unwrap();
    std::fs::write(repo.join(".gitignore"), "target\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-qm", "base"]);
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let count = dir.path().join("count");
    // The fake cargo counts its calls, one line each.
    std::fs::write(
        bin.join("cargo"),
        format!(
            "#!/bin/sh\necho \"$@\" >> '{}'\nmkdir -p target/debug && touch target/debug/masond && chmod +x target/debug/masond\n",
            count.display()
        ),
    )
    .unwrap();
    Command::new("chmod")
        .arg("+x")
        .arg(bin.join("cargo"))
        .status()
        .unwrap();
    let out = bash(&repo, Some(&bin), "e2e_build\ne2e_build\n");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let calls = std::fs::read_to_string(&count).unwrap();
    assert_eq!(calls.lines().count(), 1, "{calls}");
    assert!(calls.contains("--workspace --bins"), "{calls}");

    // A binary written after the stamp (another cargo build) forces a rebuild.
    let out = bash(
        &repo,
        Some(&bin),
        "touch -t 209901010000 target/debug/masond\ne2e_build\n",
    );
    assert!(out.status.success());
    assert_eq!(std::fs::read_to_string(&count).unwrap().lines().count(), 2);

    // A changed tree builds again; so do other arguments.
    std::fs::write(repo.join("f"), "y").unwrap();
    let out = bash(&repo, Some(&bin), "e2e_build\n");
    assert!(out.status.success());
    assert_eq!(std::fs::read_to_string(&count).unwrap().lines().count(), 3);
    let out = bash(&repo, Some(&bin), "e2e_build --features a/b --bins\n");
    assert!(out.status.success());
    assert_eq!(std::fs::read_to_string(&count).unwrap().lines().count(), 4);
}

#[test]
fn wait_for_names_the_command_when_the_deadline_passes() {
    let dir = tempfile::tempdir().unwrap();
    let out = bash(dir.path(), None, "wait_for 1 false\n");
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("false"), "{err}");
}

#[test]
fn sourcing_the_harness_drops_an_inherited_run_token() {
    let dir = tempfile::tempdir().unwrap();
    let lib = repo_root().join("scripts/lib/e2e.sh");
    let out = Command::new("bash")
        .arg("-c")
        .arg(format!(
            ". '{}'\n[ -z \"${{MASON_RUN_TOKEN+set}}\" ]",
            lib.display()
        ))
        .current_dir(dir.path())
        .env("MASON_RUN_TOKEN", "dummy")
        .output()
        .unwrap();
    assert!(out.status.success());
}

#[test]
fn daemon_wait_gives_up_with_the_last_error_and_the_log() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("log"), "from the daemon log\n").unwrap();
    let ask = "ask() { echo 'from the command' >&2; return 1; }";
    // A live process and a limit already passed, then a process that is gone.
    for (body, why) in [
        (
            "E2E_DAEMON_WAIT_S=0; daemon_wait $$ log ask",
            "gave up after 0s",
        ),
        ("true & p=$!; wait $p; daemon_wait $p log ask", "exited"),
    ] {
        let out = bash(dir.path(), None, &format!("{ask}\n{body}\n"));
        assert!(!out.status.success(), "{body}");
        let err = String::from_utf8_lossy(&out.stderr);
        for want in [why, "from the command", "from the daemon log"] {
            assert!(err.contains(want), "{want}: {err}");
        }
    }
}

#[test]
fn wait_for_returns_when_the_file_appears() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("there");
    let body = format!(
        "( touch '{f}' ) &\nwait_for 60 test -e '{f}'\n",
        f = file.display()
    );
    let out = bash(dir.path(), None, &body);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(file.exists());
}

#[test]
fn e2e_root_trap_removes_the_directory_and_kills_a_tracked_pid() {
    let dir = tempfile::tempdir().unwrap();
    let info = dir.path().join("info");
    let body = format!(
        "e2e_root t\nsleep 300 &\ne2e_track $!\nprintf '%s %s\\n' \"$E2E_ROOT\" \"$!\" > '{}'\nexit 1\n",
        info.display()
    );
    let out = bash(dir.path(), None, &body);
    assert_eq!(out.status.code(), Some(1));
    let text = std::fs::read_to_string(&info).unwrap();
    let (root, pid) = text.trim().split_once(' ').unwrap();
    assert!(!Path::new(root).exists(), "{root} was not removed");
    let alive = Command::new("kill")
        .args(["-0", pid])
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap()
        .success();
    assert!(!alive, "pid {pid} is still alive");
}

#[test]
fn e2e_root_stays_short_under_a_long_tmpdir() {
    let dir = tempfile::tempdir().unwrap();
    let long = format!("/x/{}", "y".repeat(147));
    let body = format!("TMPDIR={long}\ne2e_root t\nprintf '%s' \"$E2E_ROOT\"\n");
    let out = bash(dir.path(), None, &body);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let root = String::from_utf8(out.stdout).unwrap();
    assert!(root.starts_with("/tmp/mason-t."), "{root}");
    assert!(root.len() <= 60, "{root}");
}

/// `rm_tree` (scripts/lib/rm-tree.sh) with an `rm` that fails its first `fails` calls, as when a
/// process still writes into the tree. The exit status, the calls made, and whether `tree` is left.
fn rm_tree_after(fails: u32) -> (bool, usize, bool) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("tree/.git/objects")).unwrap();
    let body = format!(
        ". '{}'\nsleep() {{ :; }}\n\
         rm() {{ echo x >> calls; [ \"$(grep -c x calls)\" -gt {fails} ] || return 1; command rm \"$@\"; }}\n\
         set -e\nrm_tree tree\n",
        repo_root().join("scripts/lib/rm-tree.sh").display()
    );
    let ok = bash(dir.path(), None, &body).status.success();
    let calls = std::fs::read_to_string(dir.path().join("calls")).unwrap();
    (ok, calls.lines().count(), dir.path().join("tree").exists())
}

#[test]
fn rm_tree_tries_again_while_the_tree_is_written_and_still_fails_when_it_stays() {
    assert_eq!(rm_tree_after(0), (true, 1, false));
    assert_eq!(rm_tree_after(3), (true, 4, false));
    // 50 tries, then a last one that shows rm's message and is the result.
    assert_eq!(rm_tree_after(1000), (false, 51, true));
}

/// The scripts the stage note lists under "## Converted" (lines `- scripts/exit/NAME.sh`).
fn converted() -> Vec<String> {
    let note = std::fs::read_to_string(repo_root().join("docs/stages/s3145.md")).unwrap();
    let mut in_list = false;
    let mut out = Vec::new();
    for line in note.lines() {
        if line.starts_with("## ") {
            in_list = line.trim() == "## Converted";
        } else if in_list {
            if let Some(p) = line.strip_prefix("- ") {
                out.push(p.trim().to_string());
            }
        }
    }
    out
}

#[test]
fn converted_exit_scripts_source_the_harness_and_have_no_sleep() {
    let list = converted();
    assert!(!list.is_empty(), "the stage note lists no converted script");
    for rel in list {
        let text = std::fs::read_to_string(repo_root().join(&rel))
            .unwrap_or_else(|e| panic!("{rel}: {e}"));
        assert!(
            text.lines()
                .any(|l| l.trim_start().starts_with(". scripts/lib/e2e.sh")),
            "{rel} does not source scripts/lib/e2e.sh"
        );
        for (i, l) in text.lines().enumerate() {
            let t = l.trim_start();
            assert!(
                !(t.starts_with("sleep") || t.contains("; sleep ") || t.contains("&& sleep ")),
                "{rel}:{}: a fixed sleep: {l}",
                i + 1
            );
        }
    }
}

#[test]
fn e2e_root_exposes_only_named_tools_and_private_homes() {
    let host = tempfile::tempdir().unwrap();
    let agent = host.path().join("codex");
    std::fs::write(&agent, "#!/bin/sh\nexit 0\n").unwrap();
    mason_platform::fs::set_executable(&agent, true).unwrap();
    let out = bash(
        host.path(),
        Some(host.path()),
        r#"
set -eu
command -v codex
export HOST_BAIT=bad
e2e_root probe
! command -v codex || exit 1
test "$HOME" = "$E2E_ROOT/.env/home"
test "$CODEX_HOME" = "$E2E_ROOT/.env/codex"
test "$TMPDIR" = "$E2E_ROOT/.env/tmp"
sh -c 'test -z "${HOST_BAIT+set}"'
command -v cargo
"#,
    );
    assert!(out.status.success(), "{out:?}");
}

#[test]
fn e2e_env_starts_the_compiler_cache_server_in_the_callers_environment() {
    let host = tempfile::tempdir().unwrap();
    let sccache = host.path().join("sccache");
    std::fs::write(
        &sccache,
        "#!/bin/sh\necho \"$1 $HOME $TMPDIR\" >> \"$SCCACHE_CALLS\"\nexit 2\n",
    )
    .unwrap();
    mason_platform::fs::set_executable(&sccache, true).unwrap();
    // The fake fails, as the real one does when a server runs already: the script goes on.
    let out = bash(
        host.path(),
        Some(host.path()),
        r#"
set -eu
export SCCACHE_CALLS=$PWD/calls TMPDIR=$PWD
want="--start-server $HOME $TMPDIR"
root=$(mktemp -d /tmp/mason-envtest.XXXXXX)
trap 'rm -rf "$root"' EXIT
e2e_env "$root"
test "$TMPDIR" = "$root/.env/tmp"
test "$(cat calls)" = "$want"
"#,
    );
    assert!(out.status.success(), "{out:?}");
}

/// Scripts run side by side in one checkout, and two SwiftPM builds there break each other.
#[cfg(target_os = "macos")]
#[test]
fn e2e_env_runs_one_swift_command_at_a_time() {
    let host = tempfile::tempdir().unwrap();
    let swift = host.path().join("swift");
    // While it runs, nobody else can take the lock; its arguments and exit code pass through.
    std::fs::write(
        &swift,
        "#!/bin/sh\nif /usr/bin/lockf -s -t 0 -k \"$LOCK\" true; then echo unlocked; else echo locked; fi\necho \"$*\"\nexit 3\n",
    )
    .unwrap();
    mason_platform::fs::set_executable(&swift, true).unwrap();
    let out = bash(
        host.path(),
        Some(host.path()),
        r#"
set -eu
_e2e_swift_lock=$PWD/target/lock
root=$(mktemp -d /tmp/mason-envtest.XXXXXX)
trap 'rm -rf "$root"' EXIT
e2e_env "$root"
rc=0
out=$(LOCK=$_e2e_swift_lock swift test --filter 'A|B') || rc=$?
test "$rc" = 3
test "$out" = "locked
test --filter A|B"
/usr/bin/lockf -s -t 0 -k "$_e2e_swift_lock" true
"#,
    );
    assert!(out.status.success(), "{out:?}");
}

#[test]
fn e2e_env_keeps_cargo_after_the_root_is_removed() {
    let host = tempfile::tempdir().unwrap();
    let cargo = host.path().join("cargo");
    // The fake cargo says it ran, and fails in an environment that names a removed folder, or has lost a variable.
    std::fs::write(
        &cargo,
        "#!/bin/sh\necho ran\ntest -d \"$HOME\" && test -d \"${TMPDIR:-/tmp}\" && test \"$HOST_SETTING\" = kept\n",
    )
    .unwrap();
    mason_platform::fs::set_executable(&cargo, true).unwrap();
    let python = host.path().join("python3");
    std::fs::write(&python, "#!/bin/sh\necho the-host-python\n").unwrap();
    mason_platform::fs::set_executable(&python, true).unwrap();
    let out = bash(
        host.path(),
        Some(host.path()),
        r#"
set -eu
export HOST_SETTING=kept
root=$(mktemp -d /tmp/mason-envtest.XXXXXX)
e2e_env "$root"
test "$(python3)" = the-host-python
test "$(command cargo || true)" = ran
rm -rf "$root"
cargo test
"#,
    );
    assert!(out.status.success(), "{out:?}");
}
