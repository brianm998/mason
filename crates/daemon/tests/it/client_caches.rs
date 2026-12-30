// SPDX-License-Identifier: GPL-3.0-or-later

//! The client suites reuse builds (#2896, decision 2670): a scratch path and Gradle caches on a
//! node, Gradle run once, and the iOS Release build only nightly and on release paths. GitHub
//! keeps no SwiftPM cache and keeps run artifacts briefly (#4008). Reads the repository's own
//! files; nothing is timed.

fn read(rel: &str) -> String {
    std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(rel),
    )
    .unwrap_or_else(|e| panic!("{rel}: {e}"))
}

fn suite(name: &str) -> mason_testing::Suite {
    let def =
        mason_definition::parse(&read(".mason/mason.toml")).unwrap_or_else(|p| panic!("{p:?}"));
    def.testing
        .suite(name)
        .unwrap_or_else(|| panic!("suite {name}"))
        .clone()
}

#[test]
fn no_workflow_builds_or_restores_an_unused_swiftpm_cache() {
    // The suites build under their own `--scratch-path`, so a cached `clients/swift/.build` is
    // read by no run and only pushes the Rust and Gradle caches out (#4008).
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows");
    let mut seen = 0;
    for entry in std::fs::read_dir(&dir).unwrap() {
        let name = entry.unwrap().file_name().into_string().unwrap();
        if !name.ends_with(".yml") {
            continue;
        }
        let t = read(&format!(".github/workflows/{name}"));
        for unused in ["clients/swift/.build", "swiftpm-run-", "warm-swift:"] {
            assert!(!t.contains(unused), "{name} still has {unused}");
        }
        seen += 1;
    }
    assert!(seen > 0, "no workflows in {}", dir.display());
}

#[test]
fn run_artifacts_have_a_short_retention() {
    // Without `retention-days` GitHub keeps an artifact for 90 days (#4008).
    let t = read(".github/workflows/mason-run.yml");
    let uploads: Vec<&str> = t
        .split("actions/upload-artifact@")
        .skip(1)
        .map(|s| s.split("\n      - ").next().unwrap())
        .collect();
    assert_eq!(
        uploads.len(),
        2,
        "the built tests, and the results and logs"
    );
    for step in uploads {
        let days = if step.contains("name: mason-prebuilt") {
            "retention-days: 1"
        } else {
            "retention-days: 7"
        };
        assert!(step.lines().any(|l| l.trim() == days), "{days} in {step}");
    }
}

#[test]
fn swift_suites_use_a_scratch_path() {
    for name in ["swift-clients", "swift-build", "swift-unit"] {
        let s = suite(name);
        assert!(s.command.contains("--scratch-path"), "{name} command");
        if let Some(b) = &s.build {
            assert!(b.contains("--scratch-path"), "{name} build");
        }
    }
}

#[test]
fn gradle_caches_are_on() {
    let p = read("clients/compose/gradle.properties");
    assert!(p.lines().any(|l| l.trim() == "org.gradle.caching=true"));
    assert!(p
        .lines()
        .any(|l| l.trim() == "org.gradle.configuration-cache=true"));
}

#[test]
fn compose_clients_runs_gradle_once() {
    let s = suite("compose-clients");
    assert!(s.build.is_none(), "compose-clients has no build step");
    assert_eq!(s.command.matches("gradle test").count(), 1);
    assert_eq!(
        s.command.matches("gradle ").count(),
        1,
        "one gradle invocation"
    );
    assert!(!s.command.contains("cleanTest"));
    assert!(
        s.command.contains("TEST-*.xml"),
        "the results file is still built from the XML"
    );
    assert_eq!(s.uses.get("compile"), Some(&1));
    assert_eq!(s.uses.get("test-suite"), Some(&1));
}

#[test]
fn ios_release_runs_only_nightly_or_on_release_paths() {
    let t = read(".github/workflows/ios.yml");
    // The nightly run is on masond's Mac, not a schedule of this workflow.
    assert!(!t.contains("schedule"));
    let nightly = read("scripts/ios-nightly.sh");
    // The unit bundle is run by the script the `ios-unit` suite runs too.
    for target in ["make ios\n", "ios-unit.sh\"\n", "make ios-release\n"] {
        assert!(nightly.contains(target), "{target}");
    }
    assert!(read("scripts/ios-unit.sh").contains("make -C \"$run/swift\" ios-test "));
    let at = t.find("make ios-release").expect("the release step");
    let before = &t[..at];
    let step_if = before.rsplit("- if:").next().unwrap();
    assert!(step_if.contains("steps.paths.outputs.release == 'true'"));
    assert!(t.contains("scripts/ios-release-paths.sh"));
}
