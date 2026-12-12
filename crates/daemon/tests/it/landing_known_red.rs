// SPDX-License-Identifier: GPL-3.0-or-later

//! A landing batch red only on what is already red on develop (the ledger of the base's reds)
//! is not split, and one red on such a test and on a task's own splits on the latter alone. A
//! build failure of the machine's, naming no test, in a half of a split is run once more before
//! the search takes it for a red.

use crate::support;
use support::lw::*;
use support::*;

const TOML: &str =
    "window = \"2s\"\nmax_size = 3\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";

/// `integration`: red, naming each test, for every `red.NAME` file in the tree (only the ones
/// asked for when the rerun names some; a `nameless.*` file makes it red with no test named). With no `red.*` file in the tree, the first run anywhere
/// ends as a build of the machine's does, naming no test.
fn checks(marker: &std::path::Path) -> String {
    format!(
        r#"#!/bin/sh
shift
names=$(find . -name 'red.*' -not -path './.git/*' | sed 's|.*/red[.]||' | sort)
if [ -n "$(find . -name 'nameless.*' -not -path './.git/*')" ]; then
  echo "boom: nothing says which test"
  exit 1
fi
if [ -z "$names" ] && [ ! -f '{m}' ]; then
  touch '{m}'
  echo "CompileAssetCatalogVariant thinned something"
  echo "** TEST BUILD FAILED **"
  exit 1
fi
bad=0; i=0
for n in $names; do
  if [ $# -eq 0 ] || echo " $* " | grep -q " $n "; then
    i=$((i + 1)); echo "not ok $i - $n"; bad=1
  fi
done
if [ $bad -eq 0 ]; then echo "ok 1 - fine"; echo "1..1"; exit 0; fi
echo "1..$i"
exit 1
"#,
        m = marker.display()
    )
}

const RERUN: &str = "#!/bin/sh\nexec sh checks.sh integration \"$@\"\n";

fn known_red_world(marker: &std::path::Path, ledger: &[&str]) -> W {
    let c = checks(marker);
    let w = world_rerun(TOML, &[("checks.sh", &c), ("rerun.sh", RERUN)]);
    if !ledger.is_empty() {
        // Entries with no recorded error match by name.
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        for t in ledger {
            w.d.store
                .ledger_seen_red("integration", t, "base", "0123456789abcdef", now)
                .unwrap();
        }
    }
    w
}

#[test]
fn a_batch_red_only_on_a_test_red_on_develop_is_not_split_and_lands() {
    let dir = tempfile::tempdir().unwrap();
    let w = known_red_world(&dir.path().join("env"), &["t_base"]);
    let a = w.task("one", &[("x/red.t_base", "red on develop")]);
    let b = w.task("two", &[("x/two.txt", "2")]);
    let c = w.task("three", &[("x/three.txt", "3")]);
    wait_for("all three to land", 240, || {
        w.landed(a) && w.landed(b) && w.landed(c)
    });
    assert!(w.sent_back(a).is_none() && w.sent_back(b).is_none() && w.sent_back(c).is_none());
    assert!(w.on_main("x/two.txt") && w.on_main("x/three.txt"));
}

#[test]
fn a_batch_red_on_a_known_red_test_and_a_tasks_own_splits_on_the_latter_alone() {
    let dir = tempfile::tempdir().unwrap();
    let w = known_red_world(&dir.path().join("env"), &["t_base"]);
    let a = w.task("one", &[("x/red.t_base", "red on develop")]);
    let b = w.task("bad", &[("x/red.t_bad", "this task's own")]);
    let c = w.task("three", &[("x/three.txt", "3")]);
    wait_for("the innocent two to land", 240, || {
        w.landed(a) && w.landed(c)
    });
    wait_for("the culprit to go back", 60, || w.sent_back(b).is_some());
    let why = w.sent_back(b).unwrap();
    assert!(
        why.contains("t_bad") || why.contains("integration"),
        "{why}"
    );
    assert!(w.sent_back(a).is_none() && w.sent_back(c).is_none());
    assert!(!w.on_main("x/red.t_bad") && w.on_main("x/three.txt"));
}

#[test]
fn a_red_test_that_is_not_in_the_ledger_still_goes_back() {
    let dir = tempfile::tempdir().unwrap();
    let w = known_red_world(&dir.path().join("env"), &["t_other"]);
    let a = w.task("one", &[("x/one.txt", "1")]);
    let b = w.task("bad", &[("x/red.t_bad", "this task's own")]);
    let c = w.task("three", &[("x/three.txt", "3")]);
    wait_for("the innocent two to land", 240, || {
        w.landed(a) && w.landed(c)
    });
    wait_for("the culprit to go back", 60, || w.sent_back(b).is_some());
    assert!(!w.on_main("x/red.t_bad"));
}

#[test]
fn a_build_failure_naming_no_test_in_a_half_is_rerun_before_anyone_is_blamed() {
    let dir = tempfile::tempdir().unwrap();
    let w = known_red_world(&dir.path().join("env"), &[]);
    // Every task but `bad` is innocent: the first run of a tree holding no red test
    // ends in a build failure of the machine's. Only `bad` is red.
    let a = w.task("one", &[("x/envflaky", "1")]);
    let b = w.task("bad", &[("x/nameless.t", "this task's own")]);
    let c = w.task("three", &[("x/three.txt", "3")]);
    wait_for("the innocent two to land", 300, || {
        w.landed(a) && w.landed(c)
    });
    wait_for("the culprit to go back", 60, || w.sent_back(b).is_some());
    assert!(w.sent_back(a).is_none() && w.sent_back(c).is_none());
    assert!(!w.on_main("x/nameless.t") && w.on_main("x/envflaky"));
}
