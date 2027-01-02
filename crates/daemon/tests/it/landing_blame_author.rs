// SPDX-License-Identifier: GPL-3.0-or-later

//! The `blame-by-author` rung: a red whose failing test one member added goes back to that
//! member at once, with no split; one that edits a test the base has goes back after one run
//! without it proves it; a test the base has that nobody edits, or a file two members touch, is
//! left to the next rung. Nothing here asserts a duration.

use crate::support::lw::*;
use crate::support::*;

/// `alpha` is red, naming a test, when a file adds `added_test` to `src/newtests.rs` or
/// `src/shared.rs`, or when `red.old` is in the tree (the test `old::old_test` the base has).
const CHECKS: &str = r##"#!/bin/sh
echo "1..1"
if [ "$1" = alpha ]; then
  if [ -f src/newtests.rs ] && grep -q 'fn added_test' src/newtests.rs; then
    echo "not ok 1 - newtests::added_test"; echo "# panicked at src/newtests.rs:3: the new test fails"; exit 1
  fi
  if [ -f src/shared.rs ] && grep -q 'fn added_test' src/shared.rs; then
    echo "not ok 1 - shared::added_test"; exit 1
  fi
  if [ -f red.old ]; then echo "not ok 1 - old::old_test"; exit 1; fi
fi
echo "ok 1 - $1"
"##;

const SHARED: &str = "// top\nfn one() {}\n\n\n\n\n\n\n\n// bottom\n";

fn ladder() -> &'static str {
    "window = \"2s\"\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n[on_red]\nladder = [\"blame-by-author\", \"bisect\"]\n"
}

fn world_of() -> W {
    world(
        ladder(),
        &[
            ("checks.sh", CHECKS),
            ("src/old.rs", "fn old_test() {}\n"),
            ("src/shared.rs", SHARED),
        ],
    )
}

fn splits(w: &W) -> usize {
    w.d.store
        .batches(Some("scratch"), 20)
        .unwrap()
        .iter()
        .map(|b| w.d.store.batch_splits(b.id).unwrap().len())
        .sum()
}

#[test]
fn the_member_that_added_the_failing_test_goes_back_with_no_split() {
    let w = world_of();
    let bad = w.task(
        "adds a test",
        &[("src/newtests.rs", "#[test]\nfn added_test() {}\n")],
    );
    let fine = w.task("fine", &[("b/ok.txt", "1")]);
    wait_for("the author to be sent back", 120, || {
        w.sent_back(bad).is_some()
    });
    wait_for("the other member to land", 120, || w.landed(fine));
    let why = w.sent_back(bad).unwrap();
    assert!(why.contains("newtests::added_test"), "{why}");
    assert_eq!(splits(&w), 0, "no search was run");
    assert!(w.on_main("b/ok.txt") && !w.on_main("src/newtests.rs"));
}

#[test]
fn a_failing_test_the_base_has_goes_to_the_next_rung() {
    let w = world_of();
    let bad = w.task("breaks an old test", &[("red.old", "x")]);
    let fine = w.task("fine", &[("b/ok.txt", "1")]);
    wait_for("the culprit to be sent back", 120, || {
        w.sent_back(bad).is_some()
    });
    wait_for("the other member to land", 120, || w.landed(fine));
    assert!(splits(&w) > 0, "the bisect found it");
    assert!(!w.sent_back(bad).unwrap().contains("own new test"));
}

#[test]
fn two_members_touching_the_file_go_to_the_next_rung() {
    let w = world_of();
    let top = SHARED.replacen("// top\n", "// top\n#[test]\nfn added_test() {}\n", 1);
    let bottom = format!("{SHARED}fn other() {{}}\n");
    let bad = w.task("adds a test", &[("src/shared.rs", &top)]);
    let other = w.task("touches the same file", &[("src/shared.rs", &bottom)]);
    wait_for("the culprit to be sent back", 120, || {
        w.sent_back(bad).is_some()
    });
    wait_for("the other member to land", 120, || w.landed(other));
    assert!(splits(&w) > 0, "the bisect found it");
    assert!(!w.sent_back(bad).unwrap().contains("own new test"));
}

/// `integration` is red on `old::old_test` when the base's test was made stricter, or when
/// `red.old` is in the tree.
const EDITED: &str = r##"#!/bin/sh
echo "1..1"
if [ "$1" = integration ] && { grep -q 'limit: 1$' src/old.rs || [ -f red.old ]; }; then
  echo "not ok 1 - old::old_test"; exit 1
fi
if [ "$1" = integration ]; then echo "ok 1 - old::old_test"; else echo "ok 1 - $1"; fi
"##;

const OLD_TEST: &str = "#[test]\nfn old_test() {\n    // limit: 10\n}\n";

fn edited_world() -> W {
    world_rerun_windowed(
        "window = \"2s\"\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n[on_red]\nladder = [\"blame-by-author\", \"bisect\"]\n",
        &[("checks.sh", EDITED), ("src/old.rs", OLD_TEST)],
    )
}

#[test]
fn the_member_that_edited_the_failing_test_goes_back_after_one_run_without_it() {
    let w = edited_world();
    let stricter = OLD_TEST.replace("limit: 10", "limit: 1");
    let bad = w.task("makes a test stricter", &[("src/old.rs", &stricter)]);
    let fine = w.task("fine", &[("b/ok.txt", "1")]);
    wait_for("the editor to be sent back", 120, || {
        w.sent_back(bad).is_some()
    });
    wait_for("the other member to land", 120, || w.landed(fine));
    let why = w.sent_back(bad).unwrap();
    assert!(why.contains("it changed"), "{why}");
    assert_eq!(splits(&w), 0, "no search was run");
    assert!(w.on_main("b/ok.txt"));
}

#[test]
fn a_suspect_whose_absence_does_not_cure_the_red_is_not_blamed() {
    let w = edited_world();
    let commented = OLD_TEST.replace("limit: 10", "limit: 10, as before");
    let editor = w.task("edits the test", &[("src/old.rs", &commented)]);
    let bad = w.task("breaks what it checks", &[("red.old", "x")]);
    wait_for("the culprit to be sent back", 120, || {
        w.sent_back(bad).is_some()
    });
    wait_for("the editor to land", 120, || w.landed(editor));
    assert!(splits(&w) > 0, "the bisect found it");
    assert!(!w.sent_back(bad).unwrap().contains("it changed"));
}

/// A CI job red on a warning gate's list, which names line 2 of `src/warn.rs`, on any tree that
/// holds `t/warn.marker`; green on any other.
fn warned_world() -> (W, crate::ci_fetch::Fake) {
    let f = crate::ci_fetch::Fake::start();
    let toml = "mode = \"direct-ci\"\nwindow = \"5s\"\nmax_size = 2\nmax_fold = 4\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n[on_red]\nladder = [\"blame-by-author\", \"bisect\"]\n";
    let w = world_with(
        toml,
        &|_| f.ci_section(),
        &[("src/warn.rs", "// top\nfn base() {}\n")],
    );
    for (run, end) in [(7, "failure"), (8, "success")] {
        f.put(&format!("run-{run}.json"), format!("{{\"id\": {run}}}"));
        f.put(
            &format!("jobs-{run}.json"),
            format!(
                "[{{\"id\": {run}0, \"name\": \"linux\", \"status\": \"completed\", \"conclusion\": \"{end}\"}}]"
            ),
        );
        f.put(&format!("artifacts-{run}.json"), "[]");
    }
    f.put(
        "log-70.txt",
        "2027-01-01T20:36:00.0Z 1 new compiler warning(s) in the code. Fix them:\n\
         2027-01-01T20:36:00.1Z   src/warn.rs:2: unused variable `x`\n\
         2027-01-01T20:36:00.2Z ##[error]Process completed with exit code 1.\n",
    );
    f.put("issues.json", "[]");
    f.put("origin-path", w.s.origin.display().to_string());
    f.put(
        "ci-red.json",
        "{\"marker\": \"t/warn.marker\", \"red\": 7, \"green\": 8}",
    );
    (w, f)
}

#[test]
fn the_warned_line_author_goes_back_with_no_split() {
    let (w, _f) = warned_world();
    let bad = w.task(
        "warns",
        &[
            ("src/warn.rs", "// top\nfn base() { let x = 1; }\n"),
            ("t/warn.marker", "1"),
        ],
    );
    let fine = w.task("fine", &[("b/ok.txt", "1")]);
    wait_for("the author to be sent back", 180, || {
        w.sent_back(bad).is_some()
    });
    wait_for("the other member to land", 120, || w.landed(fine));
    let why = w.sent_back(bad).unwrap();
    assert!(why.contains("src/warn.rs:2: unused variable"), "{why}");
    assert!(w.sent_back(fine).is_none());
    assert_eq!(splits(&w), 0, "no search was run");
}

#[test]
fn a_warning_on_a_line_no_member_wrote_goes_to_the_next_rung() {
    let (w, _f) = warned_world();
    let bad = w.task("reddens CI", &[("t/warn.marker", "1")]);
    let fine = w.task("fine", &[("b/ok.txt", "1")]);
    wait_for("the culprit to be sent back", 180, || {
        w.sent_back(bad).is_some()
    });
    wait_for("the other member to land", 120, || w.landed(fine));
    assert!(splits(&w) > 0, "the bisect found it");
    let why = w.sent_back(bad).unwrap();
    assert!(!why.contains("your change wrote"), "{why}");
}
