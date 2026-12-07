// SPDX-License-Identifier: GPL-3.0-or-later

//! Shims that keep a develop agent from running tests in its own shell when the task's runs go
//! to GitHub (#704).
//!
//! An agent's shell commands always run on this Mac, so `cargo test --workspace` there heats the
//! machine the switch was turned on to cool, and its result is no evidence. The daemon writes a
//! directory of wrappers under its data directory; the agent's PATH starts with it. A wrapper
//! refuses a test run (exit 69, with the message) and passes every other form straight to the
//! real tool, whose absolute path was resolved when the wrapper was written, never through PATH.
//! Builds for type-checking stay local. `MASON_REMOTE_SHIM=off` turns the wrappers off.
//!
//! With `[nodes] coordinator_only = true` in `daemon.toml` (read at each agent start) the wrappers
//! of every develop and review agent, whatever its project's placement, refuse anything that
//! compiles or tests, not tests only: this Mac only coordinates, and `run_check` (`build`,
//! `unit`, `tests`) runs the work on a node or GitHub. These wrappers are an allow-list of the
//! forms that only read (`cargo fmt`, `cargo metadata`, `swift package describe`,
//! `xcodebuild -list`, `gradle tasks`, `--version`, ...); everything else exits 69. They
//! live in a second directory (`shims-coordinator`), so the shared `shims` directory is never
//! rewritten under a running agent, and also cover `rustc`, `rustdoc`, `swiftc`, `swift-build`
//! and `swift-test`. Nothing the daemon itself runs (`run_check`, checks, builds) goes through
//! them: those start from the daemon's own environment, not the agent's.

use std::path::{Path, PathBuf};

/// What a refused test run prints.
pub const MESSAGE: &str =
    "Tests run on GitHub for this task: call run_check (it runs them there and reports here)";

/// What a refused build or test run prints when this Mac only coordinates.
pub const MESSAGE_COORDINATOR: &str = "This Mac only coordinates: call run_check with name 'build' (compile + clippy), 'unit' or 'tests'; it runs on a node or GitHub and reports here";

/// The tools that get a wrapper.
pub const TOOLS: [&str; 5] = ["cargo", "swift", "xcodebuild", "gradle", "gradlew"];

/// The tools that get a wrapper when this Mac only coordinates.
pub const TOOLS_COORDINATOR: [&str; 10] = [
    "cargo",
    "swift",
    "xcodebuild",
    "gradle",
    "gradlew",
    "rustc",
    "rustdoc",
    "swiftc",
    "swift-build",
    "swift-test",
];

/// The directory the wrappers live in.
pub fn shim_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("shims")
}

/// The directory of the wrappers that refuse builds too (`[nodes] coordinator_only`).
pub fn shim_dir_coordinator(data_dir: &Path) -> PathBuf {
    data_dir.join("shims-coordinator")
}

/// The first executable file called `name` on `path` that is not in `skip`.
#[cfg(unix)]
fn resolve(name: &str, path: &str, skip: &Path) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    std::env::split_paths(path)
        .filter(|d| d.is_absolute() && d != skip)
        .map(|d| d.join(name))
        .find(|p| {
            p.metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
}

/// The shell test that says "these arguments are a test run" for `tool`.
fn refusal_condition(tool: &str) -> &'static str {
    match tool {
        // The first word that is not an option or a `+toolchain`, and for nextest the next one.
        "cargo" => {
            r#"sub=""; nxt=""
for a in "$@"; do
  case "$a" in -*|+*) continue ;; esac
  if [ -z "$sub" ]; then sub=$a; elif [ -z "$nxt" ]; then nxt=$a; fi
done
case "$sub" in test) refuse ;; nextest) case "$nxt" in run|r) refuse ;; esac ;; esac"#
        }
        "swift" => {
            r#"for a in "$@"; do
  case "$a" in -*) continue ;; test) refuse ;; esac
  break
done"#
        }
        "xcodebuild" => {
            r#"for a in "$@"; do
  case "$a" in test|test-without-building) refuse ;; esac
done"#
        }
        _ => {
            r#"for a in "$@"; do
  case "$a" in test|check|*:test|*:check) refuse ;; esac
done"#
        }
    }
}

/// The shell test for `[nodes] coordinator_only`: refuse unless the arguments are a form that
/// only reads.
fn refusal_condition_coordinator(tool: &str) -> &'static str {
    match tool {
        // The first word that is not an option, a `+toolchain` or an option's value.
        "cargo" => {
            r#"sub=""; skip=0
for a in "$@"; do
  if [ "$skip" = 1 ]; then skip=0; continue; fi
  case "$a" in
    --manifest-path|--config|-C|-Z|--color|--target-dir|--message-format) skip=1; continue ;;
    -*|+*) continue ;;
  esac
  sub=$a; break
done
case "$sub" in
  ""|fmt|metadata|tree|locate-project|pkgid|fetch|generate-lockfile|update|search|version|help|verify-project|read-manifest|config) ;;
  *) refuse ;;
esac"#
        }
        "swift" => {
            r#"sub=""
for a in "$@"; do
  case "$a" in -*) continue ;; esac
  sub=$a; break
done
case "$sub" in
  "") ;;
  package) case " $* " in *" build "*|*" test "*|*" run "*) refuse ;; esac ;;
  help|sdk) ;;
  *) refuse ;;
esac"#
        }
        "xcodebuild" => {
            r#"ok=0
for a in "$@"; do
  case "$a" in -list|-version|-show*|-help|-usage|-checkFirstLaunchStatus) ok=1 ;; esac
done
[ "$ok" = 1 ] || refuse"#
        }
        "rustc" | "rustdoc" => {
            r#"ok=0
for a in "$@"; do
  case "$a" in -V|-vV|--version|-h|--help|--print|--print=*|--explain) ok=1 ;; esac
done
[ "$ok" = 1 ] || refuse"#
        }
        "swiftc" | "swift-build" | "swift-test" => {
            r#"ok=0
for a in "$@"; do
  case "$a" in -version|--version|-help|--help|-print-target-info) ok=1 ;; esac
done
[ "$ok" = 1 ] || refuse"#
        }
        // gradle and gradlew: only tasks that read.
        _ => {
            r#"skip=0
for a in "$@"; do
  if [ "$skip" = 1 ]; then skip=0; continue; fi
  case "$a" in
    -p|--project-dir|-b|--build-file|-c|--settings-file|-g|--gradle-user-home|-I|--init-script|-x|--exclude-task) skip=1; continue ;;
    -*) continue ;;
  esac
  case "$a" in
    tasks|help|dependencies|properties|projects|*:tasks|*:help|*:dependencies|*:properties|*:projects) ;;
    *) refuse ;;
  esac
done"#
        }
    }
}

/// The text of the wrapper for `tool`, passing everything else to `real`.
pub fn script(tool: &str, real: &str) -> String {
    script_for(tool, real, false)
}

/// The text of the wrapper for `tool`: with `coordinator` it refuses every build and test, else
/// only test runs.
pub fn script_for(tool: &str, real: &str, coordinator: bool) -> String {
    let q = |s: &str| format!("'{}'", s.replace('\'', r"'\''"));
    let target = if tool == "gradlew" {
        // `./gradlew` belongs to the project: it is found where the agent is.
        "./gradlew".to_string()
    } else {
        q(real)
    };
    format!(
        "#!/bin/sh\n# SPDX-License-Identifier: GPL-3.0-or-later\n\
         # Written by masond (#704): refuses test runs for a task whose runs go to GitHub, and\n\
         # every build or test when this Mac only coordinates.\n\
         real={target}\n\
         refuse() {{ echo {msg} >&2; exit 69; }}\n\
         if [ \"${{MASON_REMOTE_SHIM:-}}\" != off ]; then\n{cond}\nfi\n\
         exec \"$real\" \"$@\"\n",
        msg = q(if coordinator {
            MESSAGE_COORDINATOR
        } else {
            MESSAGE
        }),
        cond = if coordinator {
            refusal_condition_coordinator(tool)
        } else {
            refusal_condition(tool)
        },
    )
}

/// Write the wrappers into `dir` for every tool found on `path`. Returns the directory, or
/// nothing when it could not be made.
#[cfg(unix)]
pub fn write(dir: &Path, path: &str, coordinator: bool) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(dir).ok()?;
    let tools: &[&str] = if coordinator {
        &TOOLS_COORDINATOR
    } else {
        &TOOLS
    };
    for &tool in tools {
        let real = if tool == "gradlew" {
            Some(PathBuf::from("./gradlew"))
        } else {
            resolve(tool, path, dir)
        };
        let file = dir.join(tool);
        let Some(real) = real else {
            let _ = std::fs::remove_file(&file);
            continue;
        };
        let text = script_for(tool, &real.to_string_lossy(), coordinator);
        if std::fs::read_to_string(&file).ok().as_deref() != Some(text.as_str()) {
            let tmp = dir.join(format!(".{tool}.{}.tmp", std::process::id()));
            std::fs::write(&tmp, text).ok()?;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).ok()?;
            std::fs::rename(&tmp, &file).ok()?;
        }
    }
    Some(dir.to_path_buf())
}

/// The wrappers are POSIX sh scripts and cannot run on Windows, so nothing is written there and
/// `apply` leaves `PATH` unchanged.
#[cfg(not(unix))]
pub fn write(_dir: &Path, _path: &str, _coordinator: bool) -> Option<PathBuf> {
    None
}

/// The agent environment's `PATH` with the shim directory first, over `path`.
pub fn path_with(dir: &Path, path: &str) -> String {
    format!("{}:{path}", dir.display())
}

/// Add the shim directory to the front of `PATH` in `env` (a project's `agent_env` may set its
/// own PATH; otherwise the daemon's is used). Does nothing when the shims cannot be written.
/// With `coordinator` the wrappers refuse builds too, from their own directory.
pub fn apply(env: &mut Vec<(String, String)>, data_dir: &Path, coordinator: bool) {
    let base = env
        .iter()
        .find(|(k, _)| k == "PATH")
        .map(|(_, v)| v.clone())
        .or_else(|| std::env::var("PATH").ok())
        .unwrap_or_default();
    let dir = if coordinator {
        shim_dir_coordinator(data_dir)
    } else {
        shim_dir(data_dir)
    };
    if write(&dir, &base, coordinator).is_none() {
        return;
    }
    env.retain(|(k, _)| k != "PATH");
    env.push(("PATH".into(), path_with(&dir, &base)));
}

/// The line the develop prompt gets when the shims are on.
pub const PROMPT_LINE: &str = "Tests for this task run on GitHub: run them with `run_check`; \
     `cargo test`, `swift test` and the like are refused in your shell. Local builds \
     (`cargo check`, `cargo build`, `swift build`) are fine.";

/// The line the develop prompt gets when this Mac only coordinates.
pub const PROMPT_LINE_COORDINATOR: &str = "This Mac only coordinates: builds and tests run on a \
     node or GitHub. Run them with `run_check` (name `build` for compile + clippy, `unit`, or \
     `tests`); `cargo build`, `cargo check`, `cargo clippy`, `cargo test`, `swift build`, \
     `xcodebuild` and the like are refused in your shell. `cargo fmt` works.";

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::process::Command;

    /// A directory with a fake tool of each name that records its argv.
    fn world() -> (tempfile::TempDir, PathBuf, PathBuf, String) {
        use std::os::unix::fs::PermissionsExt;
        let t = tempfile::tempdir().unwrap();
        let real = t.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let log = t.path().join("argv.log");
        for tool in [
            "cargo",
            "swift",
            "xcodebuild",
            "gradle",
            "rustc",
            "rustdoc",
            "swiftc",
            "swift-build",
            "swift-test",
        ] {
            let f = real.join(tool);
            // Write, close, then rename into place: a fork from another test thread can hold a
            // copy of a still-open writable fd, which makes exec fail with ETXTBSY.
            let tmp = real.join(format!(".{tool}.tmp"));
            std::fs::write(
                &tmp,
                format!("#!/bin/sh\necho \"{tool} $*\" >> '{}'\n", log.display()),
            )
            .unwrap();
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).unwrap();
            std::fs::rename(&tmp, &f).unwrap();
        }
        let shims = t.path().join("shims");
        let path = format!("{}:/usr/bin:/bin", real.display());
        write(&shims, &path, false).unwrap();
        (t, shims, log, path)
    }

    /// Like `world`, with the coordinator-only wrappers in `shims-coordinator`.
    fn world_coordinator() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let (t, _s, log, path) = world();
        let shims = t.path().join("shims-coordinator");
        write(&shims, &path, true).unwrap();
        (t, shims, log)
    }

    fn run(shims: &Path, tool: &str, args: &[&str], off: bool) -> (i32, String) {
        // Another test thread's fork can briefly hold a writable copy of a script's fd, so exec
        // fails with "Text file busy" (here, or in the shim's own exec: exit 126). Retry that.
        let mut tries = 0;
        loop {
            let mut c = Command::new(shims.join(tool));
            c.args(args);
            if off {
                c.env("MASON_REMOTE_SHIM", "off");
            }
            tries += 1;
            let o = match c.output() {
                Ok(o) => o,
                Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy && tries < 100 => {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                    continue;
                }
                Err(e) => panic!("{e}"),
            };
            let err = String::from_utf8_lossy(&o.stderr).into_owned();
            if o.status.code() == Some(126) && err.contains("busy") && tries < 100 {
                std::thread::sleep(std::time::Duration::from_millis(50));
                continue;
            }
            return (o.status.code().unwrap(), err);
        }
    }

    #[test]
    fn test_runs_are_refused_with_exit_69_and_the_message() {
        let (_t, s, log, _) = world();
        let refused: &[(&str, &[&str])] = &[
            ("cargo", &["test", "-p", "x"]),
            ("cargo", &["+nightly", "test"]),
            ("cargo", &["nextest", "run"]),
            ("swift", &["test"]),
            ("swift", &["test", "--filter", "A"]),
            ("xcodebuild", &["-scheme", "A", "test"]),
            ("xcodebuild", &["test-without-building"]),
            ("gradle", &["test"]),
            ("gradle", &[":app:check"]),
        ];
        for (tool, args) in refused {
            let (code, err) = run(&s, tool, args, false);
            assert_eq!(code, 69, "{tool} {args:?}");
            assert!(err.contains(MESSAGE), "{tool} {args:?}: {err}");
        }
        assert!(!log.exists(), "a refused run reached the real tool");
    }

    #[test]
    fn other_forms_reach_the_real_tool() {
        let (_t, s, log, _) = world();
        let ok: &[(&str, &[&str])] = &[
            ("cargo", &["check", "-p", "x"]),
            ("cargo", &["build"]),
            ("cargo", &["nextest", "list"]),
            ("cargo", &["--version"]),
            ("swift", &["build"]),
            ("xcodebuild", &["build"]),
            ("gradle", &["assemble"]),
        ];
        for (tool, args) in ok {
            let (code, _) = run(&s, tool, args, false);
            assert_eq!(code, 0, "{tool} {args:?}");
        }
        let seen = std::fs::read_to_string(&log).unwrap();
        assert!(seen.contains("cargo check -p x\n") && seen.contains("swift build\n"));
        assert_eq!(seen.lines().count(), ok.len());
    }

    #[test]
    fn the_off_switch_lets_a_test_run_through() {
        let (_t, s, log, _) = world();
        assert_eq!(run(&s, "cargo", &["test"], true).0, 0);
        assert!(std::fs::read_to_string(&log)
            .unwrap()
            .contains("cargo test"));
    }

    #[test]
    fn apply_puts_the_shim_directory_first_on_path() {
        let (t, _s, _l, path) = world();
        let mut env = vec![("PATH".to_string(), path.clone())];
        apply(&mut env, t.path(), false);
        let p = &env.iter().find(|(k, _)| k == "PATH").unwrap().1;
        assert!(p.starts_with(&format!("{}:", shim_dir(t.path()).display())));
        assert!(p.ends_with(&path));
        assert_eq!(env.iter().filter(|(k, _)| k == "PATH").count(), 1);
    }

    #[test]
    fn coordinator_only_refuses_builds_and_tests() {
        let (_t, s, log) = world_coordinator();
        let refused: &[(&str, &[&str])] = &[
            ("cargo", &["build"]),
            ("cargo", &["b", "--release"]),
            ("cargo", &["check", "-p", "x"]),
            ("cargo", &["c"]),
            ("cargo", &["clippy", "--all-targets"]),
            ("cargo", &["+nightly", "clippy"]),
            ("cargo", &["test"]),
            ("cargo", &["t"]),
            ("cargo", &["bench"]),
            ("cargo", &["run"]),
            ("cargo", &["r"]),
            ("cargo", &["doc"]),
            ("cargo", &["nextest", "run"]),
            ("cargo", &["install", "x"]),
            ("cargo", &["rustc"]),
            ("cargo", &["rustdoc"]),
            ("cargo", &["miri", "test"]),
            ("cargo", &["fix"]),
            ("cargo", &["--manifest-path", "a/Cargo.toml", "build"]),
            ("cargo", &["xtask"]),
            ("swift", &["build"]),
            ("swift", &["test"]),
            ("swift", &["run"]),
            ("swift", &["-v", "build"]),
            ("swift", &["a.swift"]),
            ("swift-build", &["-c", "release"]),
            ("swift-test", &[]),
            ("swiftc", &["a.swift"]),
            ("xcodebuild", &["build"]),
            ("xcodebuild", &["-scheme", "A", "test"]),
            ("xcodebuild", &["test-without-building"]),
            ("xcodebuild", &["build-for-testing"]),
            ("xcodebuild", &["archive"]),
            ("xcodebuild", &["analyze"]),
            ("xcodebuild", &["install"]),
            ("xcodebuild", &["-scheme", "A"]),
            ("xcodebuild", &[]),
            ("gradle", &["assemble"]),
            ("gradle", &["assembleDebug"]),
            ("gradle", &["build"]),
            ("gradle", &["test"]),
            ("gradle", &["testDebugUnitTest"]),
            ("gradle", &["check"]),
            ("gradle", &["connectedAndroidTest"]),
            ("gradle", &[":app:assembleDebug"]),
            ("gradle", &[":app:build"]),
            ("gradle", &[":app:testDebugUnitTest"]),
            ("gradle", &[":app:check"]),
            ("gradle", &["installDebug"]),
            ("gradle", &["-p", "android", "build"]),
            ("gradle", &["tasks", "build"]),
            ("gradlew", &["assembleDebug"]),
            ("rustc", &["a.rs"]),
            ("rustdoc", &["a.rs"]),
        ];
        for (tool, args) in refused {
            let (code, err) = run(&s, tool, args, false);
            assert_eq!(code, 69, "{tool} {args:?}");
            assert!(err.contains(MESSAGE_COORDINATOR), "{tool} {args:?}: {err}");
            assert!(err.contains("run_check"), "{tool} {args:?}: {err}");
        }
        assert!(!log.exists(), "a refused run reached the real tool");
    }

    #[test]
    fn coordinator_only_lets_reading_forms_through() {
        let (_t, s, log) = world_coordinator();
        let ok: &[(&str, &[&str])] = &[
            ("cargo", &["fmt"]),
            ("cargo", &["fmt", "--all", "--", "--check"]),
            ("cargo", &["+nightly", "fmt"]),
            ("cargo", &["metadata", "--format-version", "1"]),
            ("cargo", &["tree"]),
            ("cargo", &["locate-project"]),
            ("cargo", &["pkgid"]),
            ("cargo", &["fetch"]),
            ("cargo", &["generate-lockfile"]),
            ("cargo", &["update"]),
            ("cargo", &["search", "build"]),
            ("cargo", &["version"]),
            ("cargo", &["--version"]),
            ("cargo", &["help"]),
            ("cargo", &["verify-project"]),
            ("cargo", &["read-manifest"]),
            ("cargo", &["--manifest-path", "a/Cargo.toml", "metadata"]),
            ("swift", &["--version"]),
            ("swift", &["package", "describe"]),
            ("swift", &["package", "resolve"]),
            ("swift", &["package", "dump-package"]),
            ("xcodebuild", &["-list"]),
            ("xcodebuild", &["-showBuildSettings", "-scheme", "A"]),
            ("xcodebuild", &["-version"]),
            ("xcodebuild", &["-showsdks"]),
            ("xcodebuild", &["-showdestinations", "-scheme", "A"]),
            ("gradle", &["tasks"]),
            ("gradle", &["help"]),
            ("gradle", &["--version"]),
            ("gradle", &["dependencies"]),
            ("gradle", &[":app:dependencies"]),
            ("gradle", &["-q", "-p", "android", "tasks"]),
            ("rustc", &["--version"]),
            ("rustc", &["-vV"]),
            ("rustc", &["-", "--crate-name", "___", "--print=file-names"]),
            ("swiftc", &["--version"]),
        ];
        for (tool, args) in ok {
            let (code, err) = run(&s, tool, args, false);
            assert_eq!(code, 0, "{tool} {args:?}: {err}");
        }
        assert_eq!(
            std::fs::read_to_string(&log).unwrap().lines().count(),
            ok.len()
        );
    }

    #[test]
    fn coordinator_only_off_switch_lets_a_build_through() {
        let (_t, s, log) = world_coordinator();
        assert_eq!(run(&s, "cargo", &["build"], true).0, 0);
        assert_eq!(run(&s, "xcodebuild", &["build"], true).0, 0);
        assert!(std::fs::read_to_string(&log)
            .unwrap()
            .contains("cargo build"));
    }

    #[test]
    fn test_only_mode_is_unchanged_and_has_its_own_directory() {
        let (t, s, _log, path) = world();
        assert_eq!(run(&s, "cargo", &["build"], false).0, 0);
        assert!(
            !s.join("rustc").exists(),
            "extra wrappers only in the coordinator directory"
        );
        let mut env = vec![("PATH".to_string(), path.clone())];
        apply(&mut env, t.path(), true);
        let p = &env.iter().find(|(k, _)| k == "PATH").unwrap().1;
        assert!(p.starts_with(&format!("{}:", shim_dir_coordinator(t.path()).display())));
        assert!(shim_dir_coordinator(t.path()).join("rustc").exists());
        assert_ne!(shim_dir(t.path()), shim_dir_coordinator(t.path()));
    }
}
