// SPDX-License-Identifier: GPL-3.0-or-later

//! A shard of the cargo-workspace suite runs the archive the build job made (#3347, decision
//! 3137). A stand-in `cargo` on PATH records what it was asked, so neither cargo nor nextest runs.

#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

#[test]
fn an_archive_shard_runs_its_hash_partition_and_finds_helper_binaries() {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/nextest-run.py");
    let d = tempfile::tempdir().unwrap();
    let prebuilt = d.path().join("prebuilt");
    std::fs::create_dir_all(prebuilt.join("helpers")).unwrap();
    std::fs::write(prebuilt.join("tests.tar.zst"), b"archive").unwrap();
    std::fs::write(prebuilt.join("helpers/fake-claude"), b"helper").unwrap();
    let bin = d.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let log = d.path().join("cargo.log");
    let stub = bin.join("cargo");
    std::fs::write(
        &stub,
        format!(
            "#!/bin/sh\n[ \"$2\" = --version ] && exit 0\n\
             echo \"$MASON_TEST_HELPERS_BUILT $*\" >> '{}'\n\
             echo \"$MASON_PREBUILT_BINS\" > '{}.bins'\n\
             echo '        PASS [   0.250s] mason-daemon::it a::b'\n",
            log.display(),
            log.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    let target = d.path().join("target");
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let out = Command::new("python3")
        .arg("-I")
        .arg(&script)
        .args(["--shard", "2", "--shards", "4", "--run-json"])
        .arg(d.path().join("no-run.json"))
        // The suite's own command line: `--target-dir` names where the tests were built.
        .args(["--", "cargo", "test", "--no-fail-fast", "--target-dir"])
        .arg(&target)
        .args(["-p", "mason-daemon", "--test", "it", "--config", "x=1"])
        .args(["--", "-Z", "unstable-options", "--report-time"])
        .env("PATH", path)
        .env("MASON_PREBUILT", &prebuilt)
        .current_dir(d.path())
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(
        out.status.success(),
        "{text}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let ran = std::fs::read_to_string(&log).unwrap();
    assert_eq!(ran.lines().count(), 1, "one nextest run, no build: {ran}");
    assert!(
        ran.starts_with("1 nextest run "),
        "helpers flagged as built: {ran}"
    );
    assert!(ran.contains("--no-fail-fast"), "{ran}");
    assert!(ran.contains("--partition hash:2/4"), "{ran}");
    assert!(
        ran.contains(&format!(
            "--archive-file {}",
            prebuilt.join("tests.tar.zst").display()
        )),
        "{ran}"
    );
    assert!(
        ran.contains("package(=mason-daemon)") && ran.contains("binary(=it)"),
        "{ran}"
    );
    // nextest takes none of cargo's flags with an archive, and each of its own once.
    assert!(
        !ran.contains("--target-dir") && !ran.contains("--config"),
        "{ran}"
    );
    assert_eq!(ran.matches("--no-fail-fast").count(), 1, "{ran}");
    // A shard that draws no test is green, as under libtest.
    assert!(ran.contains("--no-tests=pass"), "{ran}");
    // The tests start the shipped helpers (`masond` with the test hooks), not the archive's own.
    let bins = std::fs::read_to_string(d.path().join("cargo.log.bins")).unwrap();
    assert_eq!(Path::new(bins.trim()), prebuilt.join("helpers"));
    // The helper the archive's tests start is where they look for it.
    assert_eq!(
        std::fs::read(target.join("debug/fake-claude")).unwrap(),
        b"helper"
    );
    assert!(text.contains("test a::b ... ok <0.250s>"), "{text}");
    assert!(
        text.contains("test-shard: shard 2 of 4: 1 executables, 1 listed tests"),
        "{text}"
    );
}

#[test]
fn doc_tests_run_by_one_well_formed_cargo_command() {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/nextest-run.py");
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(d.path().join(".mason")).unwrap();
    std::fs::write(d.path().join(".mason/doc-test-packages.txt"), "with-docs\n").unwrap();
    let bin = d.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let log = d.path().join("cargo.log");
    let stub = bin.join("cargo");
    std::fs::write(
        &stub,
        format!("#!/bin/sh\necho \"$*\" >> '{}'\n", log.display()),
    )
    .unwrap();
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let out = Command::new("python3")
        .arg("-I")
        .arg(&script)
        .args(["--shard", "1", "--shards", "1", "--", "cargo", "test"])
        .args(["--workspace", "--config", "x=1", "--"])
        .args(["-Z", "unstable-options", "--report-time"])
        .env("PATH", path)
        .env_remove("MASON_PREBUILT")
        .env_remove("MASON_EMIT_MANIFEST")
        .current_dir(d.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let ran = std::fs::read_to_string(&log).unwrap();
    let docs: Vec<&str> = ran.lines().filter(|l| l.contains("--doc")).collect();
    assert_eq!(
        docs,
        ["test -p with-docs --doc -- -Z unstable-options --report-time"],
        "{ran}"
    );
}

/// A `cargo` for a whole split run in `$FAKE`: `nextest` works only where `$FAKE/has-nextest`
/// exists, `test --no-run` answers with one executable of the tests `a::one` to `a::four`, and
/// `build` (and `nextest archive`) make the helper binaries, except the one named by `$FAKE_SKIP`.
const FAKE_CARGO: &str = r#"#!/bin/sh
D="$FAKE/target/debug"
echo "$*" >> "$FAKE/cargo.log"
mkdir -p "$D/deps"
case "$1" in
nextest)
  [ -e "$FAKE/has-nextest" ] || { echo "error: no such command: nextest" >&2; exit 101; }
  [ "$2" = archive ] || exit 0
  printf 'plain' > "$D/masond"
  printf 'x' > "$D/fake-copilot"
  while [ $# -gt 0 ]; do [ "$1" = --archive-file ] && printf 'archive' > "$2"; shift; done
  ;;
test)
  cat > "$D/deps/it-1" <<'EXE'
#!/bin/sh
for t in a::one a::two a::three a::four; do
  case " $* " in
  *" --list "*) echo "$t: test" ;;
  *" $t "*) echo "test $t ... ok" ;;
  esac
done
EXE
  chmod +x "$D/deps/it-1"
  echo '{"reason":"compiler-artifact","profile":{"test":true},"executable":"'"$D"'/deps/it-1","manifest_path":"'"$FAKE"'/Cargo.toml","package_id":"path+file:///x/crates/daemon#mason-daemon@0.1.0","target":{"name":"it","kind":["test"],"src_path":"'"$FAKE"'/tests/it/main.rs"}}'
  ;;
build)
  while [ $# -gt 0 ]; do
    [ "$1" = --bin ] && [ "$2" != "$FAKE_SKIP" ] && printf 'hooks' > "$D/$2"
    shift
  done
  ;;
esac
exit 0
"#;

struct Fake(tempfile::TempDir);

impl Fake {
    fn new() -> Fake {
        let d = tempfile::tempdir().unwrap();
        let bin = d.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let cargo = bin.join("cargo");
        std::fs::write(&cargo, FAKE_CARGO).unwrap();
        std::fs::set_permissions(&cargo, std::fs::Permissions::from_mode(0o755)).unwrap();
        Fake(d)
    }

    fn at(&self, name: &str) -> std::path::PathBuf {
        self.0.path().join(name)
    }

    /// The suite's shard command as `crates/daemon/src/node_split.rs` runs it, plus `env`.
    fn run(&self, env: &[(&str, &str)]) -> std::process::Output {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let path = format!(
            "{}:{}",
            self.at("bin").display(),
            std::env::var("PATH").unwrap()
        );
        let mut c = Command::new("python3");
        c.arg("-I")
            .arg(root.join("scripts/test-shard.py"))
            .args(["--", "cargo", "test", "--no-fail-fast", "--target-dir"])
            .arg(self.at("target"))
            .args(["-p", "mason-daemon", "--test", "it", "--config", "x=1"])
            .args(["--", "-Z", "unstable-options", "--report-time"])
            .current_dir(&root)
            .env_remove("MASON_GATES")
            .env_remove("MASON_PREBUILT")
            .env_remove("MASON_EMIT_MANIFEST")
            .env("CARGO_TARGET_DIR", self.at("target"))
            .env("MASON_TEST_ENGINE", "nextest")
            .env("PATH", path)
            .env("FAKE", self.0.path());
        for (k, v) in env {
            c.env(k, v);
        }
        c.output().unwrap()
    }
}

/// A node builds once and runs its shards from that build. Without cargo-nextest both halves are
/// the libtest engine's, whatever an earlier run left in the slot's pack directory.
#[test]
fn a_node_without_nextest_builds_and_runs_a_split_with_the_libtest_engine() {
    let f = Fake::new();
    let pack = f.at("pack");
    std::fs::create_dir_all(&pack).unwrap();
    std::fs::write(pack.join("tests.tar.zst"), b"of an earlier run").unwrap();
    let pack = pack.to_str().unwrap();
    let built = f.run(&[("MASON_EMIT_MANIFEST", pack)]);
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let mut ran: Vec<String> = vec![];
    for k in ["1", "2"] {
        let out = f.run(&[
            ("MASON_PREBUILT", pack),
            ("MASON_SHARD", k),
            ("MASON_SHARDS", "2"),
        ]);
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        assert!(
            out.status.success(),
            "{text}{}",
            String::from_utf8_lossy(&out.stderr)
        );
        ran.extend(
            text.lines()
                .filter(|l| l.starts_with("test a::"))
                .map(str::to_string),
        );
    }
    ran.sort();
    assert_eq!(
        ran,
        [
            "test a::four ... ok",
            "test a::one ... ok",
            "test a::three ... ok",
            "test a::two ... ok"
        ],
        "each test ran on exactly one shard"
    );
}

/// The archive is built in the suite's target directory, and the helpers beside it are the ones
/// scripts/build-test-helpers.sh made, `masond` with the test hooks among them.
#[test]
fn the_archive_ships_every_helper_and_a_missing_one_fails_the_build() {
    let f = Fake::new();
    std::fs::write(f.at("has-nextest"), b"").unwrap();
    let pack = f.at("pack");
    std::fs::create_dir_all(&pack).unwrap();
    std::fs::write(pack.join("manifest.json"), b"{}").unwrap();
    let emit = [("MASON_EMIT_MANIFEST", pack.to_str().unwrap())];
    let out = f.run(&emit);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(pack.join("tests.tar.zst").is_file());
    assert!(
        !pack.join("manifest.json").exists(),
        "the libtest engine's old pack is gone"
    );
    let calls = std::fs::read_to_string(f.at("cargo.log")).unwrap();
    let archive = calls
        .lines()
        .find(|l| l.starts_with("nextest archive"))
        .expect(&calls);
    let target = format!("--target-dir {}", f.at("target").display());
    assert!(archive.contains(&target), "{archive}");
    let helper = |n: &str| std::fs::read_to_string(pack.join("helpers").join(n)).unwrap();
    assert_eq!(helper("masond"), "hooks");
    for n in [
        "mason",
        "step-host",
        "mason-mcp",
        "fake-claude",
        "fake-agy",
        "fake-copilot",
    ] {
        assert!(!helper(n).is_empty(), "{n}");
    }

    let f = Fake::new();
    std::fs::write(f.at("has-nextest"), b"").unwrap();
    let out = f.run(&[
        ("MASON_EMIT_MANIFEST", f.at("pack").to_str().unwrap()),
        ("FAKE_SKIP", "fake-claude"),
    ]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert!(
        err.contains("lacks the helper binaries fake-claude"),
        "{err}"
    );
}

/// Linux refuses one argument over 128 KiB, so long lists of names are split or left out.
#[test]
fn thousands_of_names_fit_the_argument_limit() {
    let d = tempfile::tempdir().unwrap();
    let name =
        |i: usize| format!("some_module::with_a_long_name::a_test_that_says_what_it_checks_{i}");
    let skip: Vec<String> = (0..5000).map(name).collect();
    let run_json = d.path().join("run.json");
    std::fs::write(&run_json, serde_json::json!({ "skip": skip }).to_string()).unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/nextest-run.py");
    let plan = |names: &[String]| {
        let out = Command::new("python3")
            .arg("-I")
            .arg(&script)
            .args(["--plan", "--shard", "1", "--shards", "1", "--run-json"])
            .arg(&run_json)
            .args(["--", "cargo", "test", "-p", "mason-daemon", "--", "--exact"])
            .args(names)
            .env_remove("MASON_PREBUILT")
            .env_remove("MASON_EMIT_MANIFEST")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    // Picked by name: split over several `-E`, less the ones already green.
    let picked: Vec<String> = (4990..8000).map(name).collect();
    let line = plan(&picked);
    let args: Vec<&str> = line.split(" -E ").collect();
    assert!(args.len() > 2, "one filterset holds every name");
    assert!(args.iter().all(|a| a.len() < 128 * 1024));
    assert_eq!(line.matches("a_test_that_says").count(), 3000);
    // Not picked by name: a list of green tests too long to pass is dropped, not the run.
    let line = plan(&[]);
    assert!(
        line.starts_with("cargo nextest run ") && line.len() < 1024,
        "{line}"
    );
}

/// The installer unpacks only an archive whose SHA-256 is the pinned one. A stand-in `curl`
/// downloads a fake release; the second run, with its digest pinned, shows the first was refused
/// for the digest alone.
#[test]
fn a_nextest_archive_with_a_wrong_digest_installs_nothing() {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/install-nextest.sh");
    let d = tempfile::tempdir().unwrap();
    let release = d.path().join("release");
    std::fs::create_dir_all(&release).unwrap();
    std::fs::write(release.join("cargo-nextest"), "#!/bin/sh\necho fake\n").unwrap();
    std::fs::set_permissions(
        release.join("cargo-nextest"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    let archive = d.path().join("fake.tar.gz");
    let packed = Command::new("tar")
        .arg("-czf")
        .arg(&archive)
        .arg("-C")
        .arg(&release)
        .arg("cargo-nextest")
        .status()
        .unwrap();
    assert!(packed.success());
    let bin = d.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(
        bin.join("curl"),
        format!(
            "#!/bin/sh\nwhile [ $# -gt 0 ]; do [ \"$1\" = -o ] && cp '{}' \"$2\"; shift; done\n",
            archive.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(bin.join("curl"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let home = d.path().join("cargo-home");
    let install = |script: &Path| {
        Command::new("bash")
            .arg(script)
            .env("PATH", &path)
            .env("CARGO_HOME", &home)
            .output()
            .unwrap()
    };

    let out = install(&script);
    let err = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(!out.status.success(), "{err}");
    assert!(
        err.contains("SHA-256 mismatch") && err.contains("nothing installed"),
        "{err}"
    );
    assert!(!home.join("bin/cargo-nextest").exists(), "{err}");

    let digest = Command::new("python3")
        .args(["-I", "-c"])
        .arg("import hashlib,sys;print(hashlib.sha256(open(sys.argv[1],'rb').read()).hexdigest())")
        .arg(&archive)
        .output()
        .unwrap();
    let digest = String::from_utf8(digest.stdout).unwrap().trim().to_string();
    let pinned: String = std::fs::read_to_string(&script)
        .unwrap()
        .lines()
        .map(|l| match l.split_once("=\"") {
            Some((name, _)) if name.starts_with("sha_") => format!("{name}=\"{digest}\"\n"),
            _ => format!("{l}\n"),
        })
        .collect();
    let repinned = d.path().join("install-nextest.sh");
    std::fs::write(&repinned, pinned).unwrap();
    let out = install(&repinned);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(home.join("bin/cargo-nextest").exists());
}
