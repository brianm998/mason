// SPDX-License-Identifier: GPL-3.0-or-later

//! The regression set (decision 2756, amending 2811): a batch of tasks that are all immune to
//! testing (a testing pause) runs the `regression` suite after lint and the build floor, a red
//! there parks the batch, a green settles no `tests:all` debt, and every other batch runs it too
//! (decision 3472).
//! Over the real tree, every line of `.mason/regression-tests.txt` names a package and a target
//! that exist. The test step's pick for C0 and C3 changes is tested in `scope.rs`.

use crate::support;
use mason_core::TaskId;
use std::path::Path;
use support::lw::*;
use support::*;

/// Every test here queues two tasks: the batch is full, and forms, when the second arrives.
fn tiers() -> String {
    "window = \"60s\"\nmax_size = 2\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n[[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n"
        .to_string()
}

/// The definition of `lw::def` with a `regression` suite that no step lists and the impact map
/// does not name, as `.mason/mason.toml` has it.
fn definition() -> String {
    let mut s = String::from(
        "schema = 1\nstart = \"develop\"\n\n[step.develop]\ntype = \"agent\"\ncategory = \"developing\"\nnext = \"land\"\n\n[step.land]\ntype = \"landing\"\ncategory = \"landing\"\non_red = \"develop\"\nmax_rounds = 3\n\n[impact]\n\"c/**\" = [\"alpha\"]\n",
    );
    for n in ["alpha", "lint", "regression"] {
        s.push_str(&format!(
            "\n[suite.{n}]\ncommand = \"sh checks.sh {n}\"\nparser = \"tap\"\nmin_tests = 1\nlevel = \"unit\"\n"
        ));
    }
    s.push_str("keep_on_skip = true\n");
    s
}

/// Appends each suite's name to `log`; a suite is red while `x/red.NAME` is in the tree.
fn script(log: &Path) -> String {
    format!(
        "#!/bin/sh\nn=\"$1\"\necho \"$n\" >> {}\necho \"1..1\"\nif [ -f \"x/red.$n\" ]; then\n  echo \"not ok 1 - $n\"; exit 1\nfi\necho \"ok 1 - $n\"\n",
        log.display()
    )
}

fn fast_track(w: &W, t: TaskId) {
    w.d.store
        .add_debt(
            t.0,
            "scratch",
            mason_daemon::suites::ALL_TESTS,
            "owner skipped",
            "brian",
            false,
            0,
        )
        .unwrap();
}

fn ran(log: &Path) -> Vec<String> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(String::from)
        .collect()
}

fn world_of(log: &Path) -> W {
    let checks = script(log);
    let def = definition();
    world(
        &tiers(),
        &[("checks.sh", &checks), (".mason/mason.toml", &def)],
    )
}

fn debt_open(w: &W, t: TaskId) -> bool {
    w.d.store
        .open_debt_scopes()
        .unwrap()
        .iter()
        .any(|x| x.1 == t.0 && x.2 == mason_daemon::suites::ALL_TESTS)
}

#[test]
fn an_immune_batch_runs_the_regression_suite_and_its_green_settles_no_debt() {
    let probe = tempfile::tempdir().unwrap();
    let log = probe.path().join("calls");
    let w = world_of(&log);
    let mk = |title: &str, f: &str| w.task_with(title, &[(f, "1")], fast_track);
    let a = mk("one", "x/one.txt");
    let b = mk("two", "c/two.txt");
    wait_for("both to land", 240, || w.landed(a) && w.landed(b));
    let calls = ran(&log);
    assert!(calls.iter().any(|c| c == "regression"), "{calls:?}");
    // The tests:all skip still covers the batch tier's suite.
    assert!(!calls.iter().any(|c| c == "alpha"), "{calls:?}");
    // Evidence of `regression` is not evidence of anything a debt asks for.
    assert!(debt_open(&w, a) && debt_open(&w, b));
}

#[test]
fn a_red_regression_test_parks_an_immune_batch_naming_the_task() {
    let probe = tempfile::tempdir().unwrap();
    let log = probe.path().join("calls");
    let w = world_of(&log);
    let mk = |title: &str, f: &str| w.task_with(title, &[(f, "1")], fast_track);
    let good = mk("good", "x/good.txt");
    let bad = mk("bad", "x/red.regression");
    wait_for("the culprit to go back", 240, || w.sent_back(bad).is_some());
    wait_for("the innocent task to land", 240, || w.landed(good));
    assert!(!w.on_main("x/red.regression"));
}

/// Amended by decision 3472: the regression set is part of the minimum of every batch.
#[test]
fn a_batch_that_is_not_immune_runs_the_regression_suite_beside_its_tier() {
    let probe = tempfile::tempdir().unwrap();
    let log = probe.path().join("calls");
    let w = world_of(&log);
    let a = w.task("one", &[("c/one.txt", "1")]);
    let b = w.task("two", &[("c/two.txt", "2")]);
    wait_for("both to land", 240, || w.landed(a) && w.landed(b));
    let calls = ran(&log);
    assert!(calls.iter().any(|c| c == "alpha"), "{calls:?}");
    assert!(calls.iter().any(|c| c == "regression"), "{calls:?}");
}

#[test]
fn a_batch_runs_each_regression_test_once_and_says_so() {
    let probe = tempfile::tempdir().unwrap();
    let log = probe.path().join("calls");
    // `alpha` stands in for the cargo suite: it has a command for picked tests, which says what
    // it was told to skip.
    let checks = format!(
        "#!/bin/sh\nn=\"$1\"\necho \"$*\" >> {}\necho 'test kept ... ok'\n\
         [ \"$n\" = regression ] && echo 'test a_reg ... ok'\nexit 0\n",
        log.display()
    );
    let mut def = definition().replace("\"tap\"", "\"regex\"");
    def = def.replace(
        "min_tests = 1",
        "min_tests = 1\npass_regex = '^test (.+) \\.\\.\\. ok$'",
    );
    def = def.replace(
        "command = \"sh checks.sh alpha\"",
        "command = \"sh checks.sh alpha\"\ndev_command = \"sh checks.sh alpha {tests_for_change}\"",
    );
    // `narrow` is only allowed with a scheduled full test behind it.
    let nightly = |_: &Scratch| {
        "[schedule.nightly]\nkind = \"ci\"\nworkflow = \"full.yml\"\nrun_name = \"Full\"\n\
         when_quiet = \"24h\"\n"
            .to_string()
    };
    let w = world_with(
        "window = \"5s\"\nmax_size = 1\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n\
         narrow = true\n",
        &nightly,
        &[
            ("checks.sh", &checks),
            (".mason/mason.toml", &def),
            (".mason/regression-tests.txt", "-p a --lib -- a_reg # why\n"),
            (
                "Cargo.toml",
                "[workspace]\nresolver = \"2\"\nmembers = [\"crates/*\"]\n",
            ),
            (
                "crates/a/Cargo.toml",
                "[package]\nname = \"a\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
            ),
            (
                "crates/a/src/lib.rs",
                "#[test]\nfn a_reg() {}\n\n#[test]\nfn a_other() {}\n",
            ),
        ],
    );
    let t = w.task(
        "one",
        &[(
            "crates/a/src/lib.rs",
            "#[test]\nfn a_reg() {}\n\n#[test]\nfn a_other() {}\n\n#[test]\nfn a_new() {}\n",
        )],
    );
    wait_for("it to land", 240, || w.landed(t));
    let calls = ran(&log);
    let n: String =
        w.d.store
            .batches(Some("scratch"), 10)
            .unwrap()
            .iter()
            .map(|b| b.note.clone())
            .collect();
    assert_eq!(
        calls.iter().filter(|c| *c == "regression").count(),
        1,
        "{calls:?}"
    );
    let cargo = calls.iter().find(|c| c.starts_with("alpha")).unwrap();
    assert!(cargo.contains("--skip a_reg"), "{calls:?}\n{n}");
    assert!(
        n.contains(
            "1 regression test(s) not run again: the regression suite passed them on this tree"
        ),
        "{n}"
    );
}

/// One line of the file as (package, selector, filters).
fn parse(line: &str) -> Result<(String, String, Vec<String>), String> {
    let mut pkg = None;
    let mut sel = vec![];
    let mut filters = vec![];
    let mut it = line.split_whitespace();
    while let Some(w) = it.next() {
        match w {
            "-p" => pkg = it.next().map(String::from),
            "--lib" | "--bins" => sel.push(w.to_string()),
            "--test" => sel.push(format!(
                "--test {}",
                it.next().ok_or("--test without a name")?
            )),
            "--" => {
                filters = it.by_ref().map(String::from).collect();
                if filters.is_empty() {
                    return Err("`--` with no filter".into());
                }
            }
            other => return Err(format!("unknown word `{other}`")),
        }
    }
    match (pkg, sel.len()) {
        (Some(p), 1) => Ok((p, sel.remove(0), filters)),
        _ => Err("needs one package and one target".into()),
    }
}

#[test]
fn every_line_of_the_real_regression_file_names_a_package_and_a_target_that_exist() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let text = std::fs::read_to_string(root.join(".mason/regression-tests.txt")).unwrap();
    // package name -> crate directory
    let mut dirs = std::collections::BTreeMap::new();
    for e in std::fs::read_dir(root.join("crates")).unwrap().flatten() {
        let Ok(m) = std::fs::read_to_string(e.path().join("Cargo.toml")) else {
            continue;
        };
        if let Some(name) = m
            .lines()
            .find_map(|l| l.strip_prefix("name = \"")?.strip_suffix('"'))
        {
            dirs.insert(name.to_string(), e.path());
        }
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut lines = 0;
    for raw in text.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        lines += 1;
        let (pkg, sel, filters) = parse(line).unwrap_or_else(|e| panic!("`{line}`: {e}"));
        let dir = dirs
            .get(&pkg)
            .unwrap_or_else(|| panic!("`{line}`: no package {pkg} under crates/"));
        let exists = match sel.as_str() {
            "--lib" => dir.join("src/lib.rs").exists(),
            "--bins" => dir.join("src/main.rs").exists() || dir.join("src/bin").exists(),
            t => {
                let t = t.trim_start_matches("--test ");
                dir.join(format!("tests/{t}.rs")).exists()
                    || dir.join(format!("tests/{t}/main.rs")).exists()
            }
        };
        assert!(exists, "`{line}`: no such target in {}", dir.display());
        for f in filters {
            assert!(
                seen.insert((pkg.clone(), sel.clone(), f.clone())),
                "`{line}`: {f} is listed twice"
            );
        }
    }
    assert!(lines > 0, "the set is empty");
}
