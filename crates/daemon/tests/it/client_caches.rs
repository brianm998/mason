// SPDX-License-Identifier: GPL-3.0-or-later

//! The client suites reuse builds (#2896, decision 2670): a SwiftPM cache on GitHub, a scratch path
//! and Gradle caches on a node, Gradle run once, and the iOS Release build only nightly and on
//! release paths. Reads the repository's own files; nothing is timed.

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
fn run_workflow_restores_swiftpm_cache_keyed_by_resolved_and_sources() {
    let t = read(".github/workflows/mason-run.yml");
    assert!(t.contains("actions/cache/restore@"));
    assert!(t.contains("path: clients/swift/.build"));
    assert!(t.contains("hashFiles('clients/swift/Package.resolved')"));
    assert!(t.contains("hashFiles('clients/swift/Package.swift', 'clients/swift/Sources/**', 'clients/swift/Tests/**')"));
    assert!(t.contains("restore-keys:"));
}

#[test]
fn cache_workflow_saves_swiftpm_build_from_warm_swift_job() {
    let t = read(".github/workflows/mason-cache.yml");
    let at = t.find("  warm-swift:").expect("a warm-swift job");
    assert!(
        t.find("  warm:").unwrap() < at,
        "warm-swift goes after warm"
    );
    let job = &t[at..];
    assert!(job.contains("runs-on: macos-latest"));
    assert!(job.contains("swift build --build-tests"));
    assert!(job.contains("actions/cache/save@"));
    assert!(job.contains("path: clients/swift/.build"));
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
    assert!(t.contains("schedule:"));
    let at = t.find("make ios-release").expect("the release step");
    let before = &t[..at];
    let step_if = before.rsplit("- if:").next().unwrap();
    assert!(step_if.contains("github.event_name == 'schedule'"));
    assert!(step_if.contains("steps.paths.outputs.release == 'true'"));
    assert!(t.contains("scripts/ios-release-paths.sh"));
}
