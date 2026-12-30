// SPDX-License-Identifier: GPL-3.0-or-later

//! `scripts/ios-unit.sh` with stand-ins for `make ios-test`, `xcrun`, `xcodegen` and
//! `xcodebuild`: each run has a simulator of its own, only dead runs' leftovers are removed,
//! and a Mac without a tool says so.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};

const SCRIPT: &str = include_str!("../../../../scripts/ios-unit.sh");
/// What `make ios-test` of clients/swift/Makefile does with the script's two variables.
const MAKEFILE: &str =
    "ios-test:\n\txcodebuild test -destination 'id=$(IOS_TEST_UDID)' $(IOS_SETTINGS)\n";

/// `simctl` over a file of `name udid` lines.
const XCRUN: &str = r#"#!/bin/sh
shift
f="$FAKE/sims"
case "$1 ${2:-}" in
  "list runtimes") echo "iOS 27.0 (27.0 - 24A1) - com.apple.CoreSimulator.SimRuntime.iOS-27-0" ;;
  "list devicetypes") echo "iPhone 17 (com.apple.CoreSimulator.SimDeviceType.iPhone-17)" ;;
  "list devices") while read -r u n; do echo "    $n ($u) (Shutdown) "; done < "$f" ;;
  create*)
    u=$(printf '00000000-0000-0000-0000-%012d' "$$")
    echo "$u $2" >> "$f"; echo "$2" >> "$FAKE/created"; echo "$u" ;;
  delete*) grep -v "^$2 " "$f" > "$f.tmp"; mv "$f.tmp" "$f" ;;
esac
"#;

const XCODEBUILD: &str = r#"#!/bin/sh
[ "$1" != -version ] || exit 0
echo "$*" > "$FAKE/test_args"
[ ! -f "$FAKE/hang" ] || { : > "$FAKE/testing"; sleep 600; }
echo "Test Case '-[MasonIOSTests.A testB]' passed (0.1 seconds)."
[ ! -f "$FAKE/red" ]
"#;

struct World {
    t: tempfile::TempDir,
}

const OWNER: &str = "11111111-0000-0000-0000-000000000000";
const LIVE: &str = "22222222-0000-0000-0000-000000000000";
const DEAD: &str = "33333333-0000-0000-0000-000000000000";

/// The pid of a process that has ended and been reaped.
fn dead_pid() -> u32 {
    let mut c = Command::new("true").spawn().unwrap();
    c.wait().unwrap();
    c.id()
}

impl World {
    fn new(xcodegen: bool) -> World {
        let t = tempfile::tempdir().unwrap();
        for (f, text) in [
            ("scripts/ios-unit.sh", SCRIPT),
            ("clients/swift/Makefile", MAKEFILE),
        ] {
            let to = t.path().join("repo").join(f);
            std::fs::create_dir_all(to.parent().unwrap()).unwrap();
            std::fs::write(to, text).unwrap();
        }
        std::fs::create_dir_all(t.path().join("repo/clients/swift/ios")).unwrap();
        let bin = t.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let mut tools = vec![("xcrun", XCRUN), ("xcodebuild", XCODEBUILD)];
        if xcodegen {
            tools.push(("xcodegen", "#!/bin/sh\nexit 0\n"));
        }
        for (name, text) in tools {
            let f = bin.join(name);
            let tmp = bin.join(format!(".{name}"));
            std::fs::write(&tmp, text).unwrap();
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).unwrap();
            std::fs::rename(&tmp, &f).unwrap();
        }
        let sims = format!(
            "{OWNER} iPhone 17\n{LIVE} mason-ios-unit-{}\n{DEAD} mason-ios-unit-{}\n",
            std::process::id(),
            dead_pid()
        );
        std::fs::write(t.path().join("sims"), sims).unwrap();
        World { t }
    }

    fn path(&self, p: &str) -> PathBuf {
        self.t.path().join(p)
    }

    fn command(&self) -> Command {
        let mut c = Command::new("/bin/bash");
        c.arg(self.path("repo/scripts/ios-unit.sh"))
            .env_clear()
            .env("HOME", self.path("home"))
            .env("FAKE", self.t.path())
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.path("bin").display()),
            )
            .stdin(Stdio::null());
        c
    }

    /// The simulators left, by udid.
    fn sims(&self) -> Vec<String> {
        std::fs::read_to_string(self.path("sims"))
            .unwrap()
            .lines()
            .map(|l| l.split(' ').next().unwrap().to_string())
            .collect()
    }

    fn runs(&self) -> Vec<String> {
        let Ok(dir) = std::fs::read_dir(self.path("home/.cache/mason-ios-unit")) else {
            return vec![];
        };
        dir.map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect()
    }
}

#[test]
fn a_run_has_its_own_simulator_and_removes_only_dead_leftovers() {
    let w = World::new(true);
    let cache = w.path("home/.cache/mason-ios-unit");
    let live = format!("run.{}", std::process::id());
    std::fs::create_dir_all(cache.join(&live)).unwrap();
    std::fs::create_dir_all(cache.join(format!("run.{}", dead_pid()))).unwrap();
    let out = w.command().output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{text}");
    assert!(
        text.contains("Test Case '-[MasonIOSTests.A testB]' passed"),
        "{text}"
    );
    assert_eq!(w.sims(), [OWNER, LIVE]);
    assert_eq!(w.runs(), [live]);
    let created = std::fs::read_to_string(w.path("created")).unwrap();
    assert!(created.starts_with("mason-ios-unit-"), "{created}");
    let args = std::fs::read_to_string(w.path("test_args")).unwrap();
    assert!(args.contains("-parallel-testing-enabled NO"), "{args}");
    assert!(args.contains("id=00000000-"), "{args}");
}

#[test]
fn a_red_run_fails_and_leaves_no_simulator() {
    let w = World::new(true);
    std::fs::write(w.path("red"), "").unwrap();
    assert!(!w.command().output().unwrap().status.success());
    assert_eq!(w.sims(), [OWNER, LIVE]);
    assert_eq!(w.runs(), Vec::<String>::new());
}

#[test]
fn a_stopped_run_removes_its_simulator() {
    let w = World::new(true);
    std::fs::write(w.path("hang"), "").unwrap();
    let mut child = w
        .command()
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .unwrap();
    while !w.path("testing").exists() {
        assert!(child.try_wait().unwrap().is_none(), "ended before testing");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(w.sims().len(), 3, "owner, the live run and this one");
    // What the step host does to a run it stops.
    let group = nix::unistd::Pid::from_raw(child.id() as i32);
    nix::sys::signal::killpg(group, nix::sys::signal::Signal::SIGTERM).unwrap();
    assert!(!child.wait().unwrap().success());
    assert_eq!(w.sims(), [OWNER, LIVE]);
    assert_eq!(w.runs(), Vec::<String>::new());
}

#[test]
fn a_mac_without_xcodegen_is_an_environment_problem() {
    let w = World::new(false);
    let out = w.command().output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(69), "{text}");
    let marker = mason_daemon::node_exec::missing_marker_line(&text);
    assert!(
        marker.is_some_and(|l| l.starts_with("IOS-XCODEGEN-MISSING")),
        "{text}"
    );
    assert!(!w.path("created").exists(), "no simulator was made");
}
