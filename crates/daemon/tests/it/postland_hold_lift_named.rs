// SPDX-License-Identifier: GPL-3.0-or-later

//! The automatic base-red lift of a post-land hold that names what was red: a newer base lifts it
//! only when each name is proved there, not merely when the held suite comes out green. Real git,
//! real suites, the real lift run; no timing is asserted.
//!
//! `scripts` is an exit-script suite: its command picks the scripts itself, as the real one does.
//! What it picks and what is red come from files outside the tree:
//! `selected` (the scripts of a run that names none), `red.ID` and `cut`.

use crate::support::lw::*;
use crate::support::*;
use mason_core::*;
use mason_daemon::base_red_lift::{retesting, spawn_lift};
use mason_daemon::suites::{family_hash, GREEN_KIND};
use mason_daemon::Daemon;
use std::path::{Path, PathBuf};

const RUNNER: &str = r#"#!/bin/bash
d="$(cat state.dir)"
case "$(git rev-parse --abbrev-ref HEAD 2>/dev/null)" in mason/*) echo "PASS s1"; exit 0;; esac
if [ -n "${MASON_EXIT_ONLY:-}" ]; then
  list=""
  for f in $MASON_EXIT_ONLY; do f="${f##*/}"; list="$list ${f%.sh}"; done
  echo "$list" >> "$d/named"
  if [ -f "$d/cut" ]; then
    for s in $list; do echo "FAIL $s (not run: out of time; run the check again to continue)"; done
    exit 1
  fi
else
  list="$(cat "$d/selected")"
fi
rc=0
for s in $list; do
  if [ -f "$d/red.$s" ]; then echo "FAIL $s"; rc=1; else echo "PASS $s"; fi
done
exit $rc
"#;

const SUITE: &str = "\n[suite.scripts]\ncommand = \"bash scripts/run-changed-exit-scripts.sh\"\n\
    parser = \"regex\"\npass_regex = '^PASS (.+)$'\nfail_regex = '^FAIL (.+)$'\nmin_tests = 1\n\
    level = \"unit\"\n";

struct Says(PathBuf);

impl Says {
    fn new() -> Says {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("lift-says-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Says(dir)
    }

    fn set(&self, name: &str, text: &str) {
        std::fs::write(self.0.join(name), text).unwrap();
    }

    fn unset(&self, name: &str) {
        std::fs::remove_file(self.0.join(name)).unwrap();
    }

    /// The scripts each run of named scripts was asked for, one run to a line. The post-land
    /// run's reruns are among them: clear it before a lift.
    fn named(&self) -> String {
        std::fs::read_to_string(self.0.join("named")).unwrap_or_default()
    }

    fn path(&self) -> &str {
        self.0.to_str().unwrap()
    }
}

impl Drop for Says {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn pid(d: &Daemon) -> ProjectId {
    d.project_id_by_name("scratch").unwrap()
}

fn red_of(d: &Daemon) -> Option<Vec<(String, String)>> {
    d.landing().post_land_hold(pid(d)).map(|h| h.red)
}

fn named(tests: &[(&str, &str)]) -> Option<Vec<(String, String)>> {
    Some(
        tests
            .iter()
            .map(|(s, t)| (s.to_string(), t.to_string()))
            .collect(),
    )
}

/// A world held by a post-land run in which `red` scripts failed (and, with `more`, whatever
/// those files make red). The runs after it pick `s1` alone.
fn held_world(says: &Says, red: &[&str], more: &[(&str, &str)], tier: &str) -> W {
    says.set("selected", &red.join(" "));
    for s in red {
        says.set(&format!("red.{s}"), "");
    }
    let toml = format!(
        "mode = \"direct\"\nwindow = \"1s\"\nmax_size = 4\nverify = \"after\"\n\
         [[tier]]\nname = \"batch\"\nsuites = [{tier}]\n"
    );
    let w = world_built_tweaked(
        &toml,
        "",
        &[
            ("scripts/run-changed-exit-scripts.sh", RUNNER),
            ("scripts/exit/s1.sh", "true\n"),
            ("scripts/exit/s2.sh", "true\n"),
            ("scripts/exit/s183.sh", "true\n"),
        ],
        false,
        &|d| format!("{d}{SUITE}"),
    );
    let mut files = vec![("state.dir", says.path())];
    files.extend_from_slice(more);
    let t = w.task("breaks it", &files);
    wait_for("it to land", 300, || w.landed(t));
    wait_for("the hold", 300, || {
        red_of(&w.d).is_some_and(|r| !r.is_empty())
    });
    wait_for("the post-land run to be over", 300, || {
        w.d.store.postland_pending().unwrap().is_empty()
    });
    says.set("selected", "s1");
    w
}

/// Move the base by one commit that does `change`, and run the lift on it.
fn lift_on_new_base(w: &W, msg: &str, change: &dyn Fn(&Path)) {
    let tip = new_base(w, msg, change);
    spawn_lift(&w.d, pid(&w.d), &tip);
}

/// Move the base by one commit that does `change`: its new tip, fetched.
fn new_base(w: &W, msg: &str, change: &dyn Fn(&Path)) -> String {
    let pusher = w.s.repo.parent().unwrap().join("lift-pusher");
    if !pusher.exists() {
        let origin = sh(&w.s.repo, &["remote", "get-url", "origin"]);
        sh(
            w.s.repo.parent().unwrap(),
            &["clone", "-q", origin.trim(), "lift-pusher"],
        );
    }
    sh(&pusher, &["pull", "-q", "origin", "main"]);
    change(&pusher);
    std::fs::write(pusher.join("moved.txt"), msg).unwrap();
    sh(&pusher, &["add", "-A"]);
    sh(&pusher, &["commit", "-q", "-m", msg]);
    sh(&pusher, &["push", "-q", "origin", "HEAD:main"]);
    sh(&w.s.repo, &["fetch", "-q", "origin"]);
    sh(&w.s.repo, &["rev-parse", "origin/main"])
        .trim()
        .to_string()
}

/// A base commit with the files of `tree`, on top of the base branch as it is now.
fn base_of_tree(w: &W, tree: &str) -> String {
    sh(&w.s.repo, &["commit-tree", tree, "-p", "origin/main", "-m", "side"])
        .trim()
        .to_string()
}

/// Record that a run of `scripts` listed the whole of it green on `commit`'s tree, as a run of
/// the scripts its command picked does.
fn listed_green(w: &W, commit: &str) {
    let def = w.d.current_def(pid(&w.d));
    let suite = def.testing.suite("scripts").unwrap();
    let tree = sh(&w.s.repo, &["rev-parse", &format!("{commit}^{{tree}}")]);
    w.d.store
        .put_test_green_run(
            "scratch",
            &family_hash(&def, suite),
            tree.trim(),
            GREEN_KIND,
            1,
            "a run that picked s1",
            1,
        )
        .unwrap();
}

/// The lift run is judged: the hold is either gone or keeps exactly `left`.
fn wait_for_judged(w: &W, left: &[(&str, &str)]) {
    wait_for("the lift run to be judged", 300, || {
        let now = red_of(&w.d);
        now.is_none() || now == named(left)
    });
    assert_eq!(red_of(&w.d), named(left));
    assert_eq!(
        Some(w.d.store.postland_hold_red("scratch").unwrap()),
        named(left)
    );
}

fn wait_for_lift(w: &W) {
    wait_for("the hold to lift", 300, || red_of(&w.d).is_none());
    assert!(w.d.store.postland_holds().unwrap().is_empty());
}

#[test]
fn a_script_the_suite_leaves_out_is_run_by_name_before_the_hold_lifts() {
    let says = Says::new();
    let w = held_world(&says, &["s183", "s2"], &[], "\"scripts\"");
    assert_eq!(
        red_of(&w.d),
        named(&[("scripts", "s183"), ("scripts", "s2")])
    );
    // The suite's own selection (`s1`) is green. One of the two named scripts passes.
    says.unset("red.s2");
    says.set("named", "");
    let tip = new_base(&w, "s2 fixed", &|_| {});
    // A listing of the suite's own picks says nothing of the scripts it left out.
    listed_green(&w, &tip);
    spawn_lift(&w.d, pid(&w.d), &tip);
    wait_for_judged(&w, &[("scripts", "s183")]);
    assert!(says.named().contains("s183 s2"), "{}", says.named());

    says.unset("red.s183");
    says.set("named", "");
    lift_on_new_base(&w, "s183 fixed", &|_| {});
    wait_for_lift(&w);
    assert!(says.named().lines().any(|l| l.trim() == "s183"));
}

#[test]
fn a_script_the_base_no_longer_has_is_not_waited_for() {
    let says = Says::new();
    let w = held_world(&says, &["s183", "s2"], &[], "\"scripts\"");
    says.set("named", "");
    lift_on_new_base(&w, "s183 deleted", &|pusher| {
        std::fs::remove_file(pusher.join("scripts/exit/s183.sh")).unwrap();
    });
    wait_for_judged(&w, &[("scripts", "s2")]);
    assert!(!says.named().contains("s183"), "{}", says.named());
}

#[test]
fn a_named_run_cut_short_proves_no_script() {
    let says = Says::new();
    // `integration` is red beside the scripts (`stale.*` without `cure.txt`), so there is a
    // name whose dropping shows the lift run was judged.
    let w = held_world(
        &says,
        &["s183"],
        &[("stale.a", "1"), ("stale.b", "1")],
        "\"integration\", \"scripts\"",
    );
    assert_eq!(
        red_of(&w.d),
        named(&[("integration", "integration"), ("scripts", "s183")])
    );
    says.unset("red.s183");
    says.set("cut", "");
    lift_on_new_base(&w, "cured", &|pusher| {
        std::fs::write(pusher.join("cure.txt"), "1").unwrap();
    });
    wait_for_judged(&w, &[("scripts", "s183")]);

    says.unset("cut");
    // The same base again is left alone for a while; a newer one is run.
    lift_on_new_base(&w, "again", &|_| {});
    wait_for_lift(&w);
}

#[test]
fn a_green_the_tree_has_from_a_batch_stands_for_no_red_name() {
    let says = Says::new();
    // `integration` prints what `batch` says in a batch's checkout and what `post` says in a
    // post-land or lift run: the batch's run does not have the red test.
    let checks = CHECKS.replacen(
        "echo \"1..1\"\n",
        r#"if [ "$n" = integration ] && [ -f state.dir ]; then
  d="$(cat state.dir)"
  case "$(git rev-parse --abbrev-ref HEAD 2>/dev/null)" in mason/*) f="$d/batch";; *) f="$d/post";; esac
  cat "$f"; if grep -q '^not ok' "$f"; then exit 1; fi; exit 0
fi
echo "1..1"
"#,
        1,
    );
    says.set("batch", "1..1\nok 1 - other\n");
    says.set("post", "1..2\nnot ok 1 - s1336\nnot ok 2 - s7\n");
    let toml = "mode = \"direct\"\nwindow = \"1s\"\nmax_size = 4\nverify = \"after\"\n\
                [[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";
    let w = world_built(toml, &[("checks.sh", checks.as_str())]);
    let t = w.task("breaks it", &[("state.dir", says.path())]);
    wait_for("it to land", 300, || w.landed(t));
    wait_for("the hold", 300, || {
        red_of(&w.d).is_some_and(|r| r.len() == 2)
    });
    // A second landing: its batch runs `integration` green on the very tree that becomes the base.
    says.set("post", "1..2\nok 1 - s7\nnot ok 2 - s1336\n");
    let t = w.task("another", &[("one.more", "1")]);
    wait_for("it to land", 300, || w.landed(t));
    wait_for("the post-land run to be over", 300, || {
        w.d.store.postland_pending().unwrap().is_empty()
    });
    let tip = sh(&w.s.repo, &["rev-parse", "origin/main"]);
    spawn_lift(&w.d, pid(&w.d), tip.trim());
    wait_for_judged(&w, &[("integration", "s1336")]);
}

#[test]
fn a_renewed_hold_is_not_lifted_by_an_earlier_lift_runs_green() {
    let says = Says::new();
    // `integration` prints what `post` says in a post-land or lift run.
    let checks = CHECKS.replacen(
        "echo \"1..1\"\n",
        r#"if [ "$n" = integration ] && [ -f state.dir ]; then
  d="$(cat state.dir)"
  case "$(git rev-parse --abbrev-ref HEAD 2>/dev/null)" in mason/*) echo "1..1"; echo "ok 1 - other"; exit 0;; esac
  cat "$d/post"; if grep -q '^not ok' "$d/post"; then exit 1; fi; exit 0
fi
echo "1..1"
"#,
        1,
    );
    says.set("post", "1..1\nnot ok 1 - s1336\n");
    let toml = "mode = \"direct\"\nwindow = \"1s\"\nmax_size = 4\nverify = \"after\"\n\
                [[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";
    let w = world_built(toml, &[("checks.sh", checks.as_str())]);
    let land = |title: &str, file: (&str, &str)| {
        let t = w.task(title, &[file]);
        wait_for("it to land", 300, || w.landed(t));
        wait_for("the hold", 300, || red_of(&w.d).is_some());
        wait_for("the post-land run to be over", 300, || {
            w.d.store.postland_pending().unwrap().is_empty()
        });
    };
    land("breaks it", ("state.dir", says.path()));
    // Bases of one tree, each on what has landed by then (the second takes the landing back).
    let tree = sh(&w.s.repo, &["rev-parse", "origin/main^{tree}"]);
    let lift = || {
        let base = base_of_tree(&w, tree.trim());
        spawn_lift(&w.d, pid(&w.d), &base);
        wait_for("the lift run to be over", 300, || !retesting(&w.d, pid(&w.d)));
    };
    says.set("post", "1..1\nok 1 - s1336\n");
    lift();
    assert_eq!(red_of(&w.d), None);
    // Another landing is held for another name.
    says.set("post", "1..1\nnot ok 1 - s9\n");
    land("another", ("one.more", "1"));
    // Only the lifts of this test from here: the daemon's own look reads the local base branch.
    sh(&w.s.repo, &["checkout", "-q", "--detach"]);
    sh(&w.s.repo, &["branch", "-q", "-D", "main"]);
    // It is red on the lift's base too, which only a run there can show.
    lift();
    assert_eq!(red_of(&w.d), named(&[("integration", "s9")]));
}

/// A lift run on a base lifts the hold; another landing is held, for `s1`, and a base with the
/// same files is asked for: `s1` is run there. With `earlier_green`, the store already has a green of the
/// base's tree under the name the named scripts run as, as a ledger re-run leaves.
fn held_again_on_a_tree_already_run(earlier_green: bool) {
    let says = Says::new();
    let w = held_world(&says, &["s183", "s2"], &[], "\"scripts\"");
    // Bases of one tree of its own, each on what has landed by then (the second takes the
    // landing back).
    let moved = new_base(&w, "moved on", &|_| {});
    let tree = sh(&w.s.repo, &["rev-parse", &format!("{moved}^{{tree}}")]);
    let lift = || {
        let base = base_of_tree(&w, tree.trim());
        spawn_lift(&w.d, pid(&w.d), &base);
        wait_for("the lift run to be over", 300, || !retesting(&w.d, pid(&w.d)));
    };
    says.unset("red.s183");
    says.unset("red.s2");
    says.set("selected", "s183 s2");
    lift();
    assert_eq!(red_of(&w.d), None);
    says.set("red.s1", "");
    says.set("selected", "s1");
    let t = w.task("another", &[("one.more", "1")]);
    wait_for("it to land", 300, || w.landed(t));
    wait_for("the new hold", 300, || {
        red_of(&w.d) == named(&[("scripts", "s1")])
    });
    wait_for("the post-land run to be over", 300, || {
        w.d.store.postland_pending().unwrap().is_empty()
    });
    // Only the lift of this test from here: the daemon's own look reads the local base branch.
    sh(&w.s.repo, &["checkout", "-q", "--detach"]);
    sh(&w.s.repo, &["branch", "-q", "-D", "main"]);
    says.unset("red.s1");
    says.set("named", "");
    if earlier_green {
        w.d.store
            .put_evidence(tree.trim(), "scripts~ledger", 1, 1, 0, 1)
            .unwrap();
    }
    lift();
    assert_eq!(red_of(&w.d), None, "ran: {}", says.named());
    assert!(says.named().lines().any(|l| l.trim() == "s1"));
}

#[test]
fn a_hold_made_after_a_lift_runs_its_script_on_the_base_already_run() {
    held_again_on_a_tree_already_run(false);
}

#[test]
fn an_earlier_green_of_the_tree_does_not_stand_for_a_held_script() {
    held_again_on_a_tree_already_run(true);
}
