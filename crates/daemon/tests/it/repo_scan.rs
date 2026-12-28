// SPDX-License-Identifier: GPL-3.0-or-later

//! #4317, decision 4051: the checks that read the whole tree run for every change and on every
//! landing batch, and a new tree-reading test or exit script that is not listed is refused.
//!
//! The repository's own definition and landing file, the real scripts/check-repo-scan.py over
//! scratch trees, and one real landing; nothing is timed.

use crate::support;
use std::path::{Path, PathBuf};
use std::process::Command;
use support::lw::*;
use support::wait_for;

const SUITE: &str = "repo-scan";

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(rel: &str) -> String {
    std::fs::read_to_string(root().join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

#[test]
fn the_suite_runs_for_a_change_that_touches_none_of_its_files() {
    let def =
        mason_definition::parse(&read(".mason/mason.toml")).unwrap_or_else(|p| panic!("{p:?}"));
    let suite = def.testing.suite(SUITE).expect("the suite");
    // No build and no slot: it runs at every testing level, and a skip of all tests keeps it.
    assert!(suite.build.is_none() && suite.uses.is_empty() && suite.keep_on_skip);
    let step = def.step("test").expect("the test step");
    assert!(step.suites.iter().any(|s| s == SUITE));
    for when in [
        mason_testing::model::When::Development,
        mason_testing::model::When::TestStep,
    ] {
        assert!(def.testing.bound(when).iter().any(|s| s.name == SUITE));
    }
    // Every line of the impact map selects it, so no path leaves it out; an unmapped path runs
    // everything.
    let impact = &def.testing.impact;
    for (glob, suites) in impact.entries.iter().chain(&impact.overrides) {
        assert!(
            suites.iter().any(|s| s == SUITE),
            "[impact] \"{glob}\" does not name {SUITE}"
        );
    }
    for path in [
        "site/index.html",
        "LICENSE",
        "docs/x.md",
        "clients/swift/a.swift",
    ] {
        match impact.select(&[path.to_string()], &step.suites) {
            mason_testing::Selection::All => {}
            mason_testing::Selection::Some(v) => {
                assert!(v.iter().any(|s| s == SUITE), "{path}: {v:?}")
            }
        }
    }
}

#[test]
fn a_batch_that_lands_before_its_tests_still_runs_it() {
    // The repository's own lint tier, which every batch runs, one that lands alone included.
    let real = mason_landing::config::parse(&read(".mason/landing.toml"))
        .unwrap_or_else(|p| panic!("{p:?}"));
    let lint = real.tier("lint").expect("the lint tier").suites.clone();
    assert!(lint.iter().any(|s| s == SUITE), "{lint:?}");
    let names: Vec<String> = lint.iter().map(|s| format!("\"{s}\"")).collect();
    let toml = format!(
        "mode = \"direct\"\nwindow = \"1s\"\nmax_size = 5\nverify = \"after\"\n\
         [[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n\
         [[tier]]\nname = \"lint\"\nsuites = [{}]\n",
        names.join(", ")
    );
    // The suite of that name here is red when the tree holds `red.scan`.
    let w = world_built_tweaked(&toml, "", &[], false, &|d| {
        format!(
            "{d}\n[suite.{SUITE}]\ncommand = \"test ! -e red.scan\"\n\
             parser = \"tap\"\nmin_tests = 1\nlevel = \"unit\"\n"
        )
    });
    let fine = w.task("fine", &[("a/x.txt", "1")]);
    wait_for("the clean task to land", 300, || w.landed(fine));
    assert!(
        w.d.store
            .batches(Some("scratch"), 50)
            .unwrap()
            .iter()
            .any(|b| b.note.contains(mason_daemon::landing::LANDED_ALONE)),
        "it landed before its tests"
    );
    let bad = w.task("breaks a whole-tree check", &[("red.scan", "1")]);
    wait_for("the other to go back", 300, || w.sent_back(bad).is_some());
    let why = w.sent_back(bad).unwrap();
    assert!(why.contains(SUITE), "{why}");
    assert!(!w.on_main("red.scan"));
}

fn write(dir: &Path, rel: &str, text: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

/// The real script over the tree at `dir`, from the rows written there.
fn scan(dir: &Path) -> (bool, String) {
    let out = Command::new("python3")
        .arg("-I")
        .arg(root().join("scripts/check-repo-scan.py"))
        .arg("--root")
        .arg(dir)
        .env_remove("MASON_GATES")
        .output()
        .expect("python3 runs");
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    )
}

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(dir)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

// Split so that this file does not read as a tree reader itself.
const WALKER: &str = concat!(
    "fn f() { std::fs::read_",
    "dir(Path::new(env!(\"CARGO_MANIFEST",
    "_DIR\")).join(\"src\")); }\n"
);
const LIST: &str = ".mason/repo-scan.txt";
const EXCEPTIONS: &str = ".mason/repo-scan-exceptions.txt";

#[test]
fn a_tree_reading_test_that_is_not_listed_is_refused_by_name() {
    let t = tempfile::tempdir().unwrap();
    let d = t.path();
    write(d, LIST, "# none\n");
    write(d, EXCEPTIONS, "# none\n");
    git(d, &["init", "-q", "-b", "develop"]);
    git(d, &["add", "-A"]);
    git(d, &["commit", "-qm", "base"]);
    let (ok, out) = scan(d);
    assert!(ok, "{out}");

    let test = "crates/x/tests/walker.rs";
    let script = "scripts/exit/s9.sh";
    write(d, test, WALKER);
    write(d, script, "grep -rn needle crates/ && exit 1\n");
    let (ok, out) = scan(d);
    assert!(!ok, "{out}");
    for name in [test, script] {
        assert!(
            out.contains(&format!("{name} reads the tree and is not listed")),
            "{out}"
        );
    }
    assert!(
        out.contains(&format!("| bash {script} | <what it reads> | {script}")),
        "{out}"
    );

    // A row that runs the script covers it, and one that names the test covers that.
    write(
        d,
        LIST,
        &format!("s9 | true {script} | crates\nwalker | true | src | {test}\n"),
    );
    let (ok, out) = scan(d);
    assert!(ok, "{out}");

    // The exception list may not gain a row.
    write(d, LIST, &format!("s9 | true {script} | crates\n"));
    write(d, EXCEPTIONS, &format!("{test}\tbecause\n"));
    let (ok, out) = scan(d);
    assert!(!ok && out.contains("the list may only shrink"), "{out}");
}

/// The checks that were cargo tests, on this tree: the cargo suite and CI's test jobs still see
/// them red. The same rows run in `repo-scan`.
#[test]
fn the_checks_moved_out_of_cargo_are_green_on_this_tree() {
    for name in [
        "standalone-targets",
        "git-spawn",
        "daemon-timers",
        "long-windows",
    ] {
        let out = Command::new("python3")
            .arg("-I")
            .arg(root().join("scripts/check-repo-scan.py"))
            .args(["--only", name])
            .current_dir(root())
            .env_remove("MASON_GATES")
            .output()
            .expect("python3 runs");
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success(), "{text}");
        assert!(
            text.contains(&format!("test repo-scan::{name} ... ok")),
            "{text}"
        );
    }
}

#[test]
fn each_moved_check_goes_red_on_the_break_it_replaces() {
    let t = tempfile::tempdir().unwrap();
    let d = t.path();
    write(
        d,
        LIST,
        "standalone-targets | builtin:standalone-targets | t\ngit-spawn | builtin:git-spawn | s\n\
         daemon-timers | builtin:daemon-timers | c\nlong-windows | builtin:long-windows | it\n",
    );
    write(d, EXCEPTIONS, "# none\n");
    let tests = "crates/daemon/tests";
    write(d, &format!("{tests}/standalone-targets.tsv"), "kept\twhy\n");
    write(d, &format!("{tests}/kept.rs"), "");
    write(d, &format!("{tests}/long-windows.tsv"), "# none\n");
    write(d, "crates/daemon/src/a.rs", "fn a() {}\n");
    write(
        d,
        "crates/landing/src/git.rs",
        "fn g() { Command::new(\"git\"); }\n",
    );
    let config = "pub struct DaemonConfig {\n    pub tick: Duration,\n}\n";
    write(d, "crates/daemon/src/config.rs", config);
    write(
        d,
        &format!("{tests}/it/test_timers.rs"),
        "const TIMERS: &[Timer] = &[\n    (\"tick\", |c| vec![c.tick]),\n];\n",
    );
    let (ok, out) = scan(d);
    assert!(ok, "{out}");

    write(d, &format!("{tests}/extra.rs"), "");
    write(
        d,
        "crates/daemon/src/a.rs",
        "fn a() { Command::new(\"git\"); }\n",
    );
    write(
        d,
        "crates/daemon/src/config.rs",
        &config.replace("}\n", "    pub late: Vec<Duration>,\n}\n"),
    );
    // Built so that this file has no such window of its own.
    let window = format!("const W: &str = \"win{} = \\\"20m\\\"\";\n", "dow");
    write(d, &format!("{tests}/it/slow.rs"), &window);
    let (ok, out) = scan(d);
    assert!(!ok, "{out}");
    for want in [
        "crates/daemon/tests/extra.rs is not listed",
        "spawn git through",
        "timer field `late` is not classified",
        "it/slow.rs has a landing window over 5 s",
    ] {
        assert!(out.contains(want), "{want}: {out}");
    }
    assert!(out.contains("4 failed"), "{out}");
}
