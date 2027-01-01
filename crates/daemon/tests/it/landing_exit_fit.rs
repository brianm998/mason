// SPDX-License-Identifier: GPL-3.0-or-later

//! #3553, decision 3456: the landing exit tier runs the batch's own scripts and what fits of the
//! rest; what it leaves runs after the landing. No timing assertions: the budget is counted in
//! script weights, and every wait is for a state.

use crate::support::lw::*;
use crate::support::*;
use mason_daemon::exitcov::{self, Selection};
use std::collections::BTreeMap;
use std::path::PathBuf;

fn p(id: &str) -> String {
    format!("scripts/exit/{id}.sh")
}

fn ps(ids: &[&str]) -> Vec<String> {
    ids.iter().map(|i| p(i)).collect()
}

fn selection(ids: &[&str]) -> Selection {
    let mut s = Selection::default();
    for id in ids {
        s.picked.insert(p(id), "executed".into());
    }
    s
}

fn fit(
    own: &[&str],
    red: &[&str],
    sel: Option<&Selection>,
    all: &[&str],
    weights: &[(&str, u64)],
    fails: &[(&str, u64)],
    budget: u64,
) -> exitcov::LandingFit {
    let map = |v: &[(&str, u64)]| -> BTreeMap<String, u64> {
        v.iter().map(|(k, n)| (k.to_string(), *n)).collect()
    };
    exitcov::landing_fit(
        &ps(own),
        &ps(red),
        sel,
        true,
        &ps(all),
        &|_| false,
        &map(weights),
        &map(fails),
        budget,
        budget,
    )
}

#[test]
fn the_landing_exit_list_fits_the_limit_by_weight() {
    let sel = selection(&["s1", "s2", "s3", "s4"]);
    let w = [
        ("s1", 100),
        ("s2", 100),
        ("s3", 100),
        ("s4", 100),
        ("s9", 100),
    ];
    let f = [("s3", 5), ("s4", 2)];
    let got = fit(&["s9"], &[], Some(&sel), &[], &w, &f, 300);
    assert_eq!(got.run, ps(&["s9", "s3", "s4"]));
    assert_eq!(got.left, ps(&["s1", "s2"]));
    let weights: BTreeMap<String, u64> = w.iter().map(|(k, n)| (k.to_string(), *n)).collect();
    assert!(exitcov::fits(
        got.run.iter().map(|s| exitcov::script_id(s)),
        &weights,
        300
    ));
    // Reds are fitted too, ahead of the picks.
    let got = fit(&[], &["s2", "s1"], Some(&sel), &[], &w, &f, 200);
    assert_eq!(got.run, ps(&["s1", "s2"]));
    assert_eq!(got.left, ps(&["s3", "s4"]));
}

#[test]
fn a_batchs_own_new_script_is_always_run_at_landing() {
    let sel = selection(&["s1"]);
    let got = fit(&["s9"], &[], Some(&sel), &[], &[("s9", 5000)], &[], 100);
    assert_eq!(got.run, ps(&["s9"]));
    assert_eq!(got.left, ps(&["s1"]));
    // Its own script cut is no reason to move on; another's is.
    let listed = ps(&["s9", "s1"]);
    let cut = |id: &str| format!("{id} (not run: out of time; run the check again to continue)");
    assert_eq!(exitcov::cut_only(&[cut("s9")], &listed, &ps(&["s9"])), None);
    assert_eq!(
        exitcov::cut_only(&[cut("s1")], &listed, &ps(&["s9"])),
        Some(ps(&["s1"]))
    );
    assert_eq!(
        exitcov::cut_only(&[cut("s1"), "s9".into()], &listed, &ps(&["s9"])),
        None
    );
}

#[test]
fn no_map_runs_only_the_batchs_own_scripts_at_landing() {
    let got = fit(&["s9"], &[], None, &["s1", "s2", "s9"], &[], &[], 1080);
    assert_eq!(got.run, ps(&["s9"]));
    assert_eq!(got.left, ps(&["s1", "s2"]));
    // A selection of "every script" is the same: nothing of it runs at landing.
    let mut every = selection(&["s1", "s2"]);
    every.all = Some("Cargo.lock changed".into());
    let got = fit(
        &["s9"],
        &[],
        Some(&every),
        &["s1", "s2", "s9"],
        &[],
        &[],
        1080,
    );
    assert_eq!(got.run, ps(&["s9"]));
    assert_eq!(got.left, ps(&["s1", "s2"]));
}

/// The exit runner of the scratch project: it writes `<branch> <script>` to the file named in
/// `ran.path` for each script it is given.
const RUNNER: &str = r#"#!/bin/sh
out="$(cat ran.path)"
for s in ${MASON_EXIT_ONLY:-scripts/exit/*.sh}; do
  [ -e "$s" ] || continue
  id="$(basename "$s" .sh)"
  echo "$(git rev-parse --abbrev-ref HEAD) $id" >> "$out"
  echo "PASS $id"
done
"#;

const LANDING: &str = "mode = \"direct\"\nwindow = \"1s\"\nmax_size = 1\n\
    [[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n\
    [[tier]]\nname = \"exit\"\nsuites = [\"exit-scripts-landing\"]\n\
    [[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n";

#[test]
fn scripts_left_out_at_landing_are_run_post_land() {
    let dir = tempfile::tempdir().unwrap();
    let ran: PathBuf = dir.path().join("ran");
    let ran_path = format!("{}\n", ran.display());
    let w = world_built_tweaked(
        LANDING,
        "",
        &[
            ("run-changed-exit-scripts.sh", RUNNER),
            ("ran.path", &ran_path),
            ("scripts/exit/s1.sh", "#!/bin/sh\n"),
            ("scripts/exit/s2.sh", "#!/bin/sh\n"),
        ],
        false,
        &|d| {
            d + "\n[suite.exit-scripts-landing]\ncommand = \"sh run-changed-exit-scripts.sh\"\n\
                 parser = \"regex\"\npass_regex = '^PASS (.+)$'\nfail_regex = '^FAIL (.+)$'\n\
                 min_tests = 1\nlevel = \"landing\"\n"
        },
    );
    // Level `full` ran every script at landing before (#3553).
    let t = w.task_with(
        "adds a script",
        &[("scripts/exit/s9001.sh", "#!/bin/sh\n")],
        |w, t| {
            w.d.store
                .set_task_override(t.0, "testing.level", "full", "owner", 1)
                .unwrap()
        },
    );
    wait_for("it to land", 300, || w.landed(t));
    let lines = || -> Vec<(bool, String)> {
        std::fs::read_to_string(&ran)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.split_once(' '))
            // Landing runs in an integration worktree on a branch; post-land on no branch.
            .map(|(b, id)| (b == "HEAD", id.to_string()))
            .collect()
    };
    wait_for("the post-land run of the owed scripts", 300, || {
        w.d.store.postland_pending().unwrap().is_empty()
            && lines().iter().any(|(post, id)| *post && id == "s2")
    });
    let of = |post: bool| -> Vec<String> {
        let mut v: Vec<String> = lines()
            .into_iter()
            .filter(|(p, _)| *p == post)
            .map(|(_, id)| id)
            .collect();
        v.sort();
        v.dedup();
        v
    };
    assert_eq!(of(false), ["s9001"], "{:?}", lines());
    assert_eq!(of(true), ["s1", "s2"], "{:?}", lines());
    assert!(w
        .d
        .landing()
        .post_land_hold(w.d.project_id_by_name("scratch").unwrap())
        .is_none());
}
