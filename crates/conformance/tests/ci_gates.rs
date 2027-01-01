// SPDX-License-Identifier: GPL-3.0-or-later

//! The tree stays `cargo fmt` clean (the landing runs the workspace tests, not fmt, so
//! unformatted code landed on develop until this test existed), and `ci.yml` keeps the
//! rules that stop it using up the account's macOS runners (decision 0204).

#[cfg(unix)]
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// `scripts/check-fmt.sh` run on the repository at `dir`.
#[cfg(unix)]
fn check_fmt(dir: &Path) -> std::process::Output {
    Command::new("bash")
        .arg(root().join("scripts/check-fmt.sh"))
        .current_dir(dir)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .output()
        .expect("check-fmt.sh runs")
}

#[test]
fn workspace_is_fmt_clean() {
    let out = Command::new("cargo")
        .args(["fmt", "--all", "--check"])
        .current_dir(root())
        .output()
        .expect("cargo fmt runs");
    assert!(
        out.status.success(),
        "run `cargo fmt --all`:\n{}",
        String::from_utf8_lossy(&out.stdout)
    );
}

#[cfg(unix)]
#[test]
fn a_file_only_a_macro_names_is_checked() {
    let tmp = tempfile::tempdir().unwrap();
    let dir: &Path = tmp.path();
    let write = |name: &str, text: &str| std::fs::write(dir.join(name), text).unwrap();
    write("Cargo.toml", "[workspace.package]\nedition = \"2021\"\n");
    // As in the daemon: the `mod` line is inside a macro, so rustfmt does not follow it.
    write(
        "lib.rs",
        "macro_rules! mods {\n    () => {\n        mod hidden;\n    };\n}\nmods!();\n",
    );
    write("hidden.rs", "pub fn  f( ) {}\n");
    for args in [["init", "-q"], ["add", "."]] {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .output()
            .expect("git runs");
        assert!(out.status.success(), "{out:?}");
    }
    let out = check_fmt(dir);
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(text.contains("hidden.rs"), "{out:?}");
    assert!(!text.contains("lib.rs"), "{out:?}");
}

fn ci() -> String {
    std::fs::read_to_string(root().join(".github/workflows/ci.yml")).unwrap()
}

/// The text of one top-level job (from `  name:` to the next job).
fn job(text: &str, name: &str) -> String {
    let head = format!("\n  {name}:\n");
    let start = text.find(&head).unwrap_or_else(|| panic!("no job {name}"));
    let rest = &text[start + head.len()..];
    let end = rest
        .lines()
        .scan(0usize, |pos, l| {
            let at = *pos;
            *pos += l.len() + 1;
            Some((at, l))
        })
        .find(|(_, l)| l.starts_with("  ") && !l.starts_with("   ") && l.trim_end().ends_with(':'))
        .map(|(at, _)| at)
        .unwrap_or(rest.len());
    rest[..end].to_string()
}

#[test]
fn ci_cancels_superseded_runs() {
    let t = ci();
    let c = t
        .find("\nconcurrency:")
        .expect("top-level concurrency group");
    let block: String = t[c..]
        .lines()
        .skip(1)
        .take(3)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(block.contains("group: ci-${{ github.ref }}"), "{block}");
    // Superseded runs are cancelled on every ref except develop, which queues
    // so the base-branch CI watch always has a finished run to read.
    assert!(
        block.contains("cancel-in-progress: ${{ github.ref != 'refs/heads/develop' }}"),
        "{block}"
    );
    // The full run must not share a group with pushes.
    assert!(
        block.contains("github.event_name == 'workflow_dispatch' && 'full' || 'push'"),
        "{block}"
    );
}

#[test]
fn push_trigger_ignores_readme_only_commits() {
    let t = ci();
    let on = &t[t.find("\non:").expect("on:")..t.find("\nconcurrency:").unwrap()];
    let push = &on[on.find("\n  push:").expect("push trigger")..];
    let push = &push[..push[1..]
        .find("\n  pull_request")
        .map_or(push.len(), |i| i + 1)];
    assert!(push.contains("paths-ignore: [\"README.md\"]"), "{push}");
    let pr = &on[on.find("\n  pull_request:").unwrap()..];
    assert!(
        !pr.contains("paths-ignore"),
        "pull_request must not ignore paths"
    );
}

#[test]
fn push_triggered_matrices_have_no_macos_for_exit_scripts_or_compose() {
    let t = ci();
    for name in ["exit-scripts", "monitor-compose"] {
        let j = job(&t, name);
        let os = j
            .lines()
            .find(|l| l.trim_start().starts_with("os:"))
            .unwrap();
        assert!(!os.contains("macos"), "{name} lists macOS: {os}");
    }
}

#[test]
fn the_test_step_has_a_fast_fmt_suite_that_holds_no_slot() {
    // s691: an unformatted change goes back from its own test step, even when the owner
    // skipped `cargo-workspace`, because `fmt` is a suite of its own.
    let text = std::fs::read_to_string(root().join(".mason/mason.toml")).unwrap();
    let step = text.split("[step.test]").nth(1).unwrap();
    let step = step.split("\n[suite.").next().unwrap();
    assert!(step.contains("\"fmt\""), "step.test lists the fmt suite");
    let suite = text.split("[suite.fmt]").nth(1).expect("a fmt suite");
    let suite = suite.split("\n[").next().unwrap();
    assert!(suite.contains("cargo fmt --all -- --check"));
    assert!(suite.contains("level = \"unit\"") && suite.contains("uses = {}"));
    assert!(!suite.contains("build ="), "no build step");
    // The crates line must select both suites; other suites (clippy) may sit beside them.
    let line = text
        .lines()
        .find(|l| l.starts_with("\"crates/**\" ="))
        .expect("a crates impact line");
    assert!(
        line.contains("\"cargo-workspace\"") && line.contains("\"fmt\""),
        "{line}"
    );
}

#[test]
fn the_test_step_runs_the_client_conformance_check_and_features_toml_selects_it() {
    // #2346: a `[feature.*]` table without a `platform_reason` is caught in the task's own test
    // step, and no cargo test reads clients/features.toml, so it does not select the cargo suite.
    let text = std::fs::read_to_string(root().join(".mason/mason.toml")).unwrap();
    let step = text.split("[step.test]").nth(1).unwrap();
    let step = step.split("\n[suite.").next().unwrap();
    assert!(
        step.contains("\"client-conformance\""),
        "step.test lists it"
    );
    let suite = text
        .split("[suite.client-conformance]")
        .nth(1)
        .expect("a client-conformance suite");
    let suite = suite.split("\n[").next().unwrap();
    assert!(suite.contains("mason-conformance -- features clients/features.toml"));
    assert!(suite.contains("mason-conformance -- tokens --check"));
    assert!(suite.contains("mason-conformance -- mascot --check"));
    assert!(suite.contains("level = \"unit\""));
    let impact = |path: &str| {
        text.lines()
            .find(|l| l.starts_with(&format!("\"{path}\" =")))
            .unwrap_or_else(|| panic!("an impact line for {path}"))
            .to_string()
    };
    let features = impact("clients/features.toml");
    assert!(features.contains("\"client-conformance\""), "{features}");
    assert!(!features.contains("\"cargo-workspace\""), "{features}");
    for path in ["clients/tokens.toml", "clients/mascot.toml"] {
        let line = impact(path);
        assert!(line.contains("\"client-conformance\""), "{line}");
    }
    assert!(impact("crates/conformance/**").contains("\"client-conformance\""));
}

/// s800: a push to develop runs only the fast jobs; the full matrix is `workflow_dispatch`
/// (and pull requests), started by MASON's full-test schedule; there is no GitHub cron.
#[test]
fn push_runs_only_the_fast_jobs_and_the_full_matrix_is_dispatched() {
    let t = ci();
    assert!(!t.contains("\n  schedule:"), "no GitHub cron");
    assert!(!t.contains("cron:"), "no GitHub cron");
    let on = &t[t.find("\non:").expect("on:")..t.find("\nconcurrency:").unwrap()];
    assert!(on.contains("\n  workflow_dispatch:"), "{on}");
    assert!(on.contains("\n      macos:"), "an input for the macOS legs");
    assert!(
        on.contains("\n      max_runners:"),
        "an input capping the full run's runners"
    );
    assert!(
        t.matches("max-parallel: ${{ fromJSON(inputs.max_runners")
            .count()
            >= 2
    );
    assert!(t.contains("run-name:") && t.contains("'CI: full'"));
    for name in ["lint", "windows", "dco"] {
        assert!(
            !job(&t, name).contains("event_name != 'push'"),
            "{name} is a fast job"
        );
    }
    for name in [
        "test",
        "exit-scripts",
        "monitor-swift",
        "monitor-compose",
        "device-sample-ios",
        "device-sample-android",
    ] {
        assert!(
            job(&t, name).contains("github.event_name != 'push'"),
            "{name} must not run on push"
        );
    }
    for name in ["exit-scripts-macos", "monitor-compose-macos"] {
        assert!(
            job(&t, name).contains("if: github.event_name == 'workflow_dispatch' && inputs.macos"),
            "{name} runs only on a full run with macOS"
        );
    }
}

/// With `macos = false` no job of a dispatched full run waits for a macOS runner: MASON runs
/// those checks on its own Mac. A pull request still runs `monitor-swift` and the iOS sample.
#[test]
fn a_dispatch_without_macos_needs_no_macos_runner() {
    let t = ci();
    // As below: a remote run's snapshot holds the base branch's `ci.yml`.
    let gate = "(github.event_name != 'workflow_dispatch' || inputs.macos)";
    if root().join(".mason/run.json").exists() && !t.contains(gate) {
        eprintln!("ci.yml is the base branch's copy (trust overlay): real file not checked");
        return;
    }
    let jobs = &t[t.find("\njobs:").expect("jobs:")..];
    let mut macos = vec![];
    for l in jobs.lines() {
        let Some(name) = l.strip_prefix("  ").and_then(|l| l.strip_suffix(':')) else {
            continue;
        };
        if name.starts_with([' ', '#']) {
            continue;
        }
        let body = job(&t, name);
        if !body.contains("macos-latest") {
            continue;
        }
        let cond = body
            .lines()
            .find(|l| l.starts_with("    if:"))
            .unwrap_or_default();
        // `exit-plan` names macOS shards but runs on Linux.
        if body.contains("runs-on: ubuntu-latest") {
            continue;
        }
        macos.push(name.to_string());
        assert!(
            cond.contains(gate)
                || cond.contains("github.event_name == 'workflow_dispatch' && inputs.macos"),
            "{name} needs a macOS runner even with macos=false: {cond}"
        );
    }
    for name in [
        "test-macos",
        "monitor-swift",
        "exit-scripts-macos",
        "monitor-compose-macos",
        "device-sample-ios",
    ] {
        assert!(macos.iter().any(|m| m == name), "{name}: {macos:?}");
    }
}

/// A remote run of #4721 gets the base branch's mason.toml (the trust overlay), which still runs
/// the iOS unit suite by a bare path.
fn base_copy_with_the_bare_ios_path(text: &str) -> bool {
    root().join(".mason/run.json").exists()
        && text.contains("command = \"bash scripts/ios-unit.sh\"")
}

/// The macOS suites run on this Mac only, and nothing but a run that names them starts them.
#[test]
fn the_macos_suites_stay_on_this_mac_and_are_bound_to_no_step() {
    let text = std::fs::read_to_string(root().join(".mason/mason.toml")).unwrap();
    // As above: the trust overlay gives a remote run the base branch's definition.
    if root().join(".mason/run.json").exists() && !text.contains("[suite.monitors-macos]") {
        eprintln!("mason.toml is the base branch's copy (trust overlay): not checked");
        return;
    }
    let step = text.split("[step.test]").nth(1).unwrap();
    let step = step.split("\n[suite.").next().unwrap();
    for name in ["exit-scripts-macos", "monitors-macos", "ios-macos"] {
        let suite = text
            .split(&format!("[suite.{name}]"))
            .nth(1)
            .unwrap_or_else(|| panic!("no suite {name}"));
        let suite = suite.split("\n[").next().unwrap();
        assert!(suite.contains("remote = false"), "{name}");
        assert!(suite.contains("level = \"nightly\""), "{name}");
        assert!(suite.contains("MASON_NO_GUI=1"), "{name}");
        assert!(!step.contains(&format!("\"{name}\"")), "{name}");
    }
    assert!(text.contains(r#"bash "$PWD/scripts/ios-nightly.sh""#));
    assert!(!text.contains("[binding.nightly]"));
}

/// Mirrors scripts/exit/s2500.sh, so that the regression set holds it: no suite command runs a
/// gate script by a bare `scripts/` path.
#[test]
fn no_suite_command_runs_a_script_by_a_bare_path() {
    let text = std::fs::read_to_string(root().join(".mason/mason.toml")).unwrap();
    if base_copy_with_the_bare_ios_path(&text) {
        eprintln!("mason.toml is the base branch's copy (trust overlay): not checked");
        return;
    }
    let keys = [
        "command = ",
        "dev_command = ",
        "shard_command = ",
        "dev_shard_command = ",
    ];
    let bare: Vec<&str> = text
        .lines()
        .filter(|l| keys.iter().any(|k| l.starts_with(k)))
        .filter(|l| l.contains("bash scripts/") || l.contains("python3 -I scripts/"))
        .collect();
    assert!(bare.is_empty(), "{bare:#?}");
}

/// #1655: what keeps a workflow text from capping every macOS matrix job by
/// `max_macos_runners`; empty when every such job is capped.
fn macos_cap_problems(t: &str) -> Vec<String> {
    let mut out = Vec::new();
    if !t.contains("\n      max_macos_runners:") {
        out.push("no max_macos_runners input capping the macOS legs".to_string());
    }
    let mut seen = 0;
    for l in t
        .lines()
        .filter(|l| l.starts_with("  ") && !l.starts_with("   "))
    {
        let Some(name) = l.trim().strip_suffix(':') else {
            continue;
        };
        if !t.contains(&format!("\n  {name}:\n")) {
            continue;
        }
        let body = job(t, name);
        let macos = body.contains("runs-on: macos-latest")
            || body.contains("- macos-latest")
            || body.contains("os: [macos-latest");
        if macos && body.contains("matrix:") {
            seen += 1;
            if !body.contains("max-parallel: ${{ fromJSON(inputs.max_macos_runners") {
                out.push(format!(
                    "{name}: a macOS matrix job needs max-parallel from inputs.max_macos_runners"
                ));
            }
        }
    }
    if seen < 2 {
        out.push(format!("test-macos and exit-scripts-macos: saw {seen}"));
    }
    out
}

/// #1655: a matrix job on a macOS runner is capped by `max_macos_runners`, not by the
/// per-matrix `max_runners`, so one full run cannot take every macOS runner the account has.
///
/// `.github/workflows/**` is protected: a remote run's snapshot (it carries `.mason/run.json`)
/// holds the base branch's `ci.yml` until the owner lands the edit (the trust overlay, as in
/// s903 and s1110). Only then is the real file left out; the rule itself is always checked
/// against an uncapped and a capped workflow.
#[test]
fn every_macos_matrix_job_is_capped_by_max_macos_runners() {
    let uncapped = "on:\n  workflow_dispatch:\n    inputs:\n      max_runners:\n        default: '6'\njobs:\n  test-macos:\n    runs-on: macos-latest\n    strategy:\n      max-parallel: ${{ fromJSON(inputs.max_runners || '256') }}\n      matrix:\n        crate: [a, b]\n  exit-scripts-macos:\n    runs-on: macos-latest\n    strategy:\n      matrix:\n        shard: [1, 2]\n";
    let p = macos_cap_problems(uncapped);
    assert!(
        p.iter().any(|l| l.contains("no max_macos_runners input"))
            && p.iter().any(|l| l.starts_with("test-macos:"))
            && p.iter().any(|l| l.starts_with("exit-scripts-macos:")),
        "{p:?}"
    );
    let capped = uncapped
        .replace(
            "      max_runners:\n",
            "      max_runners:\n        default: '6'\n      max_macos_runners:\n",
        )
        .replace(
            "inputs.max_runners || '256'",
            "inputs.max_macos_runners || '256'",
        )
        .replace(
            "    strategy:\n      matrix:\n        shard",
            "    strategy:\n      max-parallel: ${{ fromJSON(inputs.max_macos_runners || '256') }}\n      matrix:\n        shard",
        );
    assert_eq!(macos_cap_problems(&capped), Vec::<String>::new());

    let t = ci();
    if root().join(".mason/run.json").exists() && !t.contains("max_macos_runners") {
        eprintln!("ci.yml is the base branch's copy (trust overlay): real file not checked");
        return;
    }
    assert_eq!(macos_cap_problems(&t), Vec::<String>::new());
}

fn check_workflows(files: &[&std::path::Path]) -> std::process::Output {
    Command::new("bash")
        .arg(root().join("scripts/check-workflows.sh"))
        .args(files)
        .current_dir(root())
        .output()
        .expect("check-workflows.sh runs")
}

/// A workflow GitHub cannot parse fails instantly on every push (s808): every workflow and
/// template parses, and the checker rejects the unquoted `run-name` that broke `ci.yml`.
#[test]
fn every_workflow_parses() {
    let out = check_workflows(&[]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(ci()
        .lines()
        .any(|l| l.starts_with("run-name: \"") && l.contains("CI: full")));
}

#[test]
fn workflow_check_rejects_unquoted_colon_scalar() {
    let dir = tempfile::tempdir().unwrap();
    let bad = dir.path().join("bad.yml");
    let good = dir.path().join("good.yml");
    std::fs::write(&bad, "name: x\nrun-name: ${{ 'a: b' }}\non: push\n").unwrap();
    std::fs::write(&good, "name: x\nrun-name: \"${{ 'a: b' }}\"\non: push\n").unwrap();
    assert!(!check_workflows(&[&bad]).status.success());
    assert!(check_workflows(&[&good]).status.success());
}

fn impact_line(text: &str, path: &str) -> String {
    text.lines()
        .find(|l| l.starts_with(&format!("\"{path}\" =")))
        .unwrap_or_else(|| panic!("an impact line for {path}"))
        .to_string()
}

#[test]
fn features_toml_selects_only_client_conformance() {
    // #2865: no Swift or Kotlin build or test reads clients/features.toml, so a change to it
    // does not pay for the client test suites.
    let text = std::fs::read_to_string(root().join(".mason/mason.toml")).unwrap();
    let line = impact_line(&text, "clients/features.toml");
    let rhs = line.split_once('=').unwrap().1.trim();
    // `repo-scan` is on every line (decision 4051) and builds nothing.
    assert_eq!(rhs, "[\"client-conformance\", \"repo-scan\"]", "{line}");
}

#[test]
fn landing_compiles_the_android_module() {
    // #4804: :android is in no Gradle build without -Pmason.android=true, so the compose suites
    // do not compile it. The clients tier runs the suite, and its `build` puts it in the floor.
    let landing = std::fs::read_to_string(root().join(".mason/landing.toml")).unwrap();
    let tier = landing
        .split("[[tier]]")
        .find(|t| t.lines().any(|l| l.trim() == r#"name   = "clients""#))
        .expect("a clients tier");
    let suites = tier.lines().find(|l| l.starts_with("suites =")).unwrap();
    assert!(suites.contains("\"android-unit\""), "{suites}");
    let text = std::fs::read_to_string(root().join(".mason/mason.toml")).unwrap();
    let android = text.split("[suite.android-unit]").nth(1).unwrap();
    let android = android.split("\n[").next().unwrap();
    let build = android.lines().find(|l| l.starts_with("build =")).unwrap();
    assert!(
        build.contains("-Pmason.android=true")
            && build.contains(":android:compileDebugUnitTestKotlin"),
        "{build}"
    );
}

#[test]
fn the_client_unit_suites_are_selected_by_their_paths() {
    let text = std::fs::read_to_string(root().join(".mason/mason.toml")).unwrap();
    for path in [
        "clients/compose/android/**",
        "clients/compose/core/**",
        "clients/compose/*.kts",
        "schemas/**",
    ] {
        assert!(
            impact_line(&text, path).contains("\"android-unit\""),
            "{path}"
        );
    }
    for path in ["clients/swift/ios/**", "clients/swift/Sources/**"] {
        assert!(impact_line(&text, path).contains("\"ios-unit\""), "{path}");
    }
    let features = impact_line(&text, "clients/features.toml");
    assert!(!features.contains("android-unit") && !features.contains("ios-unit"));
    let step = text.split("[step.test]").nth(1).unwrap();
    let step = step.split("\n[suite.").next().unwrap();
    assert!(step.contains("\"android-unit\"") && step.contains("\"ios-unit\""));
    let android = text.split("[suite.android-unit]").nth(1).unwrap();
    let android = android.split("\n[").next().unwrap();
    assert!(android.contains("testDebugUnitTest") && android.contains("parser = \"junit\""));
    let ios = text.split("[suite.ios-unit]").nth(1).unwrap();
    let ios = ios.split("\n[").next().unwrap();
    assert!(
        ios.contains(r#"bash "$PWD/scripts/ios-unit.sh""#)
            || base_copy_with_the_bare_ios_path(&text)
    );
    assert!(ios.contains("parser = \"xctest\""));
    assert!(ios.contains("remote = false") && !ios.contains("runs_on"));
    let script = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/ios-unit.sh"
    ))
    .unwrap();
    assert!(script.contains("ios-test"));
}

/// s4984: the shard script runs its first lists before the other tests, under both engines.
#[cfg(unix)]
#[test]
fn the_first_list_of_a_cargo_run_runs_before_the_other_tests() {
    let out = Command::new("python3")
        .args(["-I", "scripts/tests/test_shard_first.py"])
        .current_dir(root())
        .output()
        .expect("python3 runs");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// s4843: the names the exit-scripts job reads keep a test whose result a stderr line split from
/// its name, and both `names` steps of `ci.yml` take them that way.
#[cfg(unix)]
#[test]
fn test_names_survive_a_line_written_between_name_and_result() {
    let out = Command::new("python3")
        .args(["-I", "scripts/tests/test_test_names.py"])
        .current_dir(root())
        .output()
        .expect("python3 runs");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let t = ci();
    // As below: a remote run's snapshot holds the base branch's `ci.yml`.
    if root().join(".mason/run.json").exists() && !t.contains("test-names.sh") {
        eprintln!("ci.yml is the base branch's copy (trust overlay): real file not checked");
        return;
    }
    for name in ["test", "test-macos"] {
        assert!(
            job(&t, name).contains("bash scripts/test-names.sh"),
            "{name} writes its names another way"
        );
    }
}
