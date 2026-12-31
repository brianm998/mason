// SPDX-License-Identifier: GPL-3.0-or-later

//! `masond --version` prints `mason <version> (<commit>)`, and when the build scripts of the
//! daemon and the CLI read that commit from git (#4010).

#[allow(dead_code)]
#[path = "../../../cli/build.rs"]
mod cli_build;
#[allow(dead_code)]
#[path = "../../build.rs"]
mod daemon_build;

#[test]
fn masond_version_has_the_agreed_shape() {
    let env_root = crate::support::clean::root();
    let o = crate::support::clean::command(env_root.path(), env!("CARGO_BIN_EXE_masond"))
        .arg("--version")
        .output()
        .unwrap();
    assert!(o.status.success());
    let out = String::from_utf8(o.stdout).unwrap();
    let want = format!("mason {} (", env!("CARGO_PKG_VERSION"));
    assert!(
        out.starts_with(&want) && out.trim_end().ends_with(')'),
        "{out:?}"
    );
    assert_eq!(out.lines().count(), 1);
    // A debug build does not ask git for its commit (#4010).
    if cfg!(debug_assertions) {
        let commit = option_env!("MASON_BUILD_SHA").unwrap_or("dev");
        assert_eq!(out.trim_end(), format!("{want}{commit})"));
    }
}

#[test]
fn the_build_scripts_watch_git_only_for_a_release_build() {
    for stamp in [daemon_build::stamp, cli_build::stamp] {
        assert_eq!(stamp("debug", None), ("dev".to_string(), vec![]));
        assert_eq!(
            stamp("debug", Some("  ".into())),
            ("dev".to_string(), vec![])
        );
        for profile in ["debug", "release"] {
            let given = stamp(profile, Some("abc123\n".into()));
            assert_eq!(given, ("abc123".to_string(), vec![]), "{profile}");
        }
        let (commit, watched) = stamp("release", None);
        assert!(commit != "dev" && commit != "unknown", "{commit}");
        assert!(watched.iter().any(|p| p.ends_with("HEAD")), "{watched:?}");
    }
    // What the script run for this very build told cargo to watch.
    if cfg!(debug_assertions) && option_env!("MASON_BUILD_SHA").is_none() {
        let said = include_str!(concat!(env!("OUT_DIR"), "/../output"));
        assert!(said.contains("cargo:rustc-env=MASON_COMMIT=dev"), "{said}");
        for line in said.lines().filter(|l| l.contains("rerun-if-changed=")) {
            let watched_git =
                line.ends_with("HEAD") || line.ends_with("packed-refs") || line.contains("/refs/");
            assert!(!watched_git, "{line}");
        }
    }
}
