// SPDX-License-Identifier: GPL-3.0-or-later

#![cfg(unix)]

//! #3327: the prebuilt pack of a narrowed run carries the helper binaries (`fake-claude`, ...), and
//! a pack that lacks one is a build failure or an infrastructure verdict, never ~2,000 red tests.
//! `scripts/test-shard.py --emit-manifest` runs here against a fake `cargo`; no real build runs
//! and nothing is timed.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

/// A `cargo` that answers `test --no-run` with one `mason-daemon` `it` executable (and no helper
/// binary, as a narrowed pick builds none) and `build` by creating each `--bin` it is given in
/// `$FAKE_TARGET/debug`, except those named in `$FAKE_SKIP`.
const FAKE_CARGO: &str = r#"#!/bin/sh
case "$1" in
test)
  T="$FAKE_TARGET/debug/deps"
  mkdir -p "$T"
  printf '#!/bin/sh\nexit 0\n' > "$T/it-1234"; chmod +x "$T/it-1234"
  echo '{"reason":"compiler-artifact","profile":{"test":true},"executable":"'"$T"'/it-1234","manifest_path":"'"$FAKE_PKG"'/Cargo.toml","package_id":"path+file:///x/crates/daemon#mason-daemon@0.1.0","target":{"name":"it","kind":["test"],"src_path":"'"$FAKE_PKG"'/tests/it/main.rs"}}'
  ;;
build)
  shift
  while [ $# -gt 0 ]; do
    if [ "$1" = "--bin" ]; then
      case " $FAKE_SKIP " in *" $2 "*) ;; *) mkdir -p "$FAKE_TARGET/debug"; printf '#!/bin/sh\nexit 0\n' > "$FAKE_TARGET/debug/$2"; chmod +x "$FAKE_TARGET/debug/$2" ;; esac
    fi
    shift
  done
  ;;
esac
"#;

struct Run {
    out: Output,
    pack: PathBuf,
    _tmp: tempfile::TempDir,
}

/// Writes `text` to `path` as an executable from a child process, so this process never holds a
/// write handle on a file that is about to be executed (ETXTBSY).
fn write_executable(path: &Path, text: &str) {
    let mut child = Command::new("sh")
        .args(["-ec", r#"cat > "$1"; chmod 755 "$1""#, "sh"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .expect("sh runs");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(text.as_bytes())
        .unwrap();
    assert!(child.wait().unwrap().success(), "{}", path.display());
}

fn emit(pick: &[&str], skip: &str) -> Run {
    let tmp = tempfile::tempdir().unwrap();
    let t = tmp.path();
    let bindir = t.join("bin");
    let pkg = t.join("pkg");
    std::fs::create_dir_all(&bindir).unwrap();
    std::fs::create_dir_all(&pkg).unwrap();
    let cargo = bindir.join("cargo");
    write_executable(&cargo, FAKE_CARGO);
    let run_json = t.join("run.json");
    std::fs::write(&run_json, r#"{"shards":2,"shard_lists":[["a"],["b"]]}"#).unwrap();
    let pack = t.join("pack");
    let path = format!(
        "{}:{}",
        bindir.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let out = Command::new("python3")
        .arg("-I")
        .arg(root().join("scripts/test-shard.py"))
        .arg("--run-json")
        .arg(&run_json)
        .arg("--emit-manifest")
        .arg(&pack)
        .arg("--")
        .arg("cargo")
        .arg("test")
        .args(pick)
        .current_dir(root())
        .env("PATH", path)
        .env("FAKE_TARGET", t.join("target"))
        .env("FAKE_PKG", &pkg)
        .env("FAKE_SKIP", skip)
        .env("CARGO_TARGET_DIR", t.join("target"))
        .env_remove("MASON_GATES")
        .env_remove("MASON_PREBUILT")
        .env_remove("MASON_EMIT_MANIFEST")
        // The suite's command sets these, and MASON_TEST_ENGINE=nextest would hand the child to
        // nextest-run.py and its `helpers/` layout; these tests check the libtest pack.
        .env_remove("MASON_TEST_ENGINE")
        .env_remove("MASON_SHARD")
        .env_remove("MASON_SHARDS")
        // The script reads these too, so the outcome does not depend on the suite's environment.
        .env_remove("MASON_TEST_EXE_LIMIT_S")
        .env_remove("MASON_TEST_MIN_WAIT_S")
        .env_remove("MASON_TEST_HELPERS_BUILT")
        .env_remove("RUSTDOC")
        .output()
        .unwrap();
    Run {
        out,
        pack,
        _tmp: tmp,
    }
}

fn helper_names() -> Vec<String> {
    std::fs::read_to_string(root().join("scripts/lib/test-helpers.txt"))
        .unwrap()
        .lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.split_whitespace().nth(1).map(str::to_string))
        .collect()
}

/// The binary names the Rust files under `dir` take with `env!`.
fn binaries_named(dir: &Path, names: &mut std::collections::BTreeSet<String>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            binaries_named(&path, names);
        } else if path.extension().is_some_and(|x| x == "rs") {
            let text = std::fs::read_to_string(&path).unwrap();
            for rest in text.split("env!(\"CARGO_BIN_EXE_").skip(1) {
                names.insert(rest.split('"').next().unwrap().to_string());
            }
        }
    }
}

/// A shard runs the tests from a prebuilt archive, where a test's `env!` path holds a binary only
/// if it was shipped as a helper. `step-host-ctl` was not, and the tests that start it went red.
#[test]
fn every_binary_a_test_starts_is_shipped_as_a_helper() {
    let mut started = std::collections::BTreeSet::new();
    for krate in std::fs::read_dir(root().join("crates")).unwrap() {
        let tests = krate.unwrap().path().join("tests");
        if tests.is_dir() {
            binaries_named(&tests, &mut started);
        }
    }
    assert!(started.contains("step-host-ctl"), "{started:?}");
    let listed = helper_names();
    // The `fake-*` stand-ins the archive's build made are shipped whether listed or not.
    let unlisted: Vec<&String> = started
        .iter()
        .filter(|n| !n.starts_with("fake-") && !listed.contains(n))
        .collect();
    assert!(
        unlisted.is_empty(),
        "add to scripts/lib/test-helpers.txt: {unlisted:?}"
    );
}

#[test]
fn a_narrowed_pick_without_adapters_still_packs_fake_claude() {
    let r = emit(&["-p", "mason-daemon", "--test", "it"], "");
    assert!(
        r.out.status.success(),
        "{}",
        String::from_utf8_lossy(&r.out.stderr)
    );
    for n in helper_names() {
        assert!(
            r.pack.join("debug").join(&n).is_file(),
            "{n} is not in the pack"
        );
    }
    assert!(r.pack.join("debug/fake-claude").is_file());
    let man: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(r.pack.join("manifest.json")).unwrap())
            .unwrap();
    assert!(man["helpers"]
        .as_array()
        .unwrap()
        .iter()
        .any(|h| h == "debug/fake-claude"));
}

#[test]
fn a_pack_missing_a_helper_fails_the_build_job_naming_it() {
    let r = emit(&["-p", "mason-daemon", "--test", "it"], "fake-claude");
    assert!(!r.out.status.success());
    let err = String::from_utf8_lossy(&r.out.stderr);
    assert!(err.contains("fake-claude"), "{err}");
    assert!(err.contains("lacks the helper"), "{err}");
}

#[test]
fn all_shards_failing_on_a_missing_helper_is_an_infra_verdict() {
    use mason_daemon::suites::all_failures_missing_helper as missing;
    let panic = "the helper binaries are built by the suite's build step";
    let out = format!(
        "---- a::one stdout ----\nthread panicked: /x/fake-claude is missing: {panic}\n\n---- a::two stdout ----\nthread panicked: {panic}\n\nfailures:\n    a::one\n    a::two\n"
    );
    let both = vec!["a::one".to_string(), "a::two".to_string()];
    assert!(missing(&out, &both));
    // A test that failed for another reason is never excused.
    let mixed = format!(
        "---- a::one stdout ----\n{panic}\n\n---- a::two stdout ----\nassertion failed\n\nfailures:\n"
    );
    assert!(!missing(&mixed, &both));
    assert!(!missing(&out, &[]));
    assert!(!missing("no sections here", &both));
}
