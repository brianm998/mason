// SPDX-License-Identifier: GPL-3.0-or-later

//! #3459: the post-land selection answers "which open debts belong to this range" with a constant
//! number of git calls, and gives the answer a per-row `merge-base` would. Real git, the real
//! coordinator, as in `postland_narrow.rs`; spawns are counted, nothing is timed.

use crate::support;
use mason_core::*;
use mason_daemon::landing::post_land_selection;
use mason_landing::git;
use support::lw::*;
use support::*;

fn toml() -> String {
    "mode = \"direct\"\nwindow = \"1s\"\nmax_size = 5\nverify = \"before\"\n\
     [[tier]]\nname = \"batch\"\nsuites = [\"integration\", \"beta\"]\n\
     [[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n"
        .to_string()
}

fn tweak(d: String) -> String {
    d.replacen(
        "\"a/**\" = [\"alpha\"]",
        "\"a/**\" = [\"alpha\", \"integration\"]\n\"docs/**\" = []",
        1,
    )
}

fn pid(w: &W) -> ProjectId {
    w.d.project_id_by_name("scratch").unwrap()
}

fn project(w: &W) -> mason_daemon::config::ProjectCfg {
    w.d.project(pid(w)).unwrap().clone()
}

fn rev(w: &W, r: &str) -> String {
    git::run(&project(w).path, &["rev-parse", r])
        .unwrap()
        .trim()
        .to_string()
}

fn tip(w: &W) -> String {
    let p = project(w);
    let _ = git::run(&p.path, &["fetch", "-q", "origin"]);
    rev(w, &p.base_ref())
}

fn pick(w: &W, range: &[(u64, String)]) -> (Vec<String>, Vec<u64>) {
    let id = pid(w);
    let cfg = mason_daemon::landing::load_config(&w.d, id).unwrap();
    post_land_selection(&w.d, &project(w), id, &cfg, &w.d.current_def(id), range)
}

fn add(w: &W, task: u64, landed: &str) -> u64 {
    let id =
        w.d.store
            .add_debt(task, "scratch", "suite:beta", "x", "o", false, 0)
            .unwrap();
    if !landed.is_empty() {
        w.d.store.set_debt_landed(id, landed).unwrap();
    }
    id
}

#[test]
fn selection_matches_the_per_row_answer_for_many_debts() {
    let w = world_built_tweaked(&toml(), "", &[], false, &tweak);
    let p = project(&w);
    let t1 = w.task("code", &[("a/x.txt", "1")]);
    wait_for("it to land", 300, || w.landed(t1));
    let in_tip = tip(&w);
    let before = rev(&w, &format!("{in_tip}^1"));
    let t2 = w.task("docs", &[("docs/n.md", "t\n")]);
    wait_for("it to land", 300, || w.landed(t2));
    let after = tip(&w);
    let mut ids = vec![];
    for i in 0..50u64 {
        let (task, landed) = match i % 5 {
            0 => (100 + i, in_tip.clone()),
            1 => (100 + i, before.clone()),
            2 => (100 + i, after.clone()),
            3 => (t1.0, String::new()),
            _ => (9000 + i, String::new()),
        };
        ids.push((add(&w, task, &landed), task, landed));
    }
    let (_, owed) = pick(&w, &[(1, in_tip.clone())]);
    let anc = |a: &str, b: &str| git::run(&p.path, &["merge-base", "--is-ancestor", a, b]).is_ok();
    let mut want = vec![];
    for (id, task, landed) in &ids {
        let c = if landed.is_empty() {
            git::run(&p.path, &["rev-parse", &p.branch(*task)])
                .map(|s| s.trim().to_string())
                .unwrap_or_default()
        } else {
            landed.clone()
        };
        if !c.is_empty() && anc(&c, &in_tip) && !anc(&c, &before) {
            want.push(*id);
        }
    }
    assert!(!want.is_empty());
    assert_eq!(owed, want);
}

#[test]
fn git_calls_do_not_grow_with_the_number_of_open_debts() {
    let w = world_built_tweaked(&toml(), "", &[], false, &tweak);
    let t1 = w.task("code", &[("a/x.txt", "1")]);
    wait_for("it to land", 300, || w.landed(t1));
    let in_tip = tip(&w);
    let range = [(1u64, in_tip.clone())];
    // Only the git calls made from `post_land_selection` itself count: the world's own daemon
    // spawns git too. Other tests may run the function as well, which can only add, so the
    // least of several runs is taken.
    let src = include_str!("../../src/landing.rs");
    let start = src
        .lines()
        .position(|l| l.starts_with("pub fn post_land_selection("))
        .unwrap()
        + 1;
    let end = start
        + src
            .lines()
            .skip(start)
            .position(|l| l == "}")
            .unwrap();
    let here = || -> usize {
        git::spawns_per_minute()
            .into_iter()
            .filter(|(site, _)| {
                site.contains("landing.rs:")
                    && site
                        .rsplit(':')
                        .next()
                        .and_then(|l| l.parse::<usize>().ok())
                        .is_some_and(|l| l >= start && l <= end + 1)
            })
            .map(|(_, n)| n)
            .sum()
    };
    let measure = || {
        (0..5)
            .map(|_| {
                let a = here();
                let _ = pick(&w, &range);
                here().saturating_sub(a)
            })
            .min()
            .unwrap()
    };
    for i in 0..10u64 {
        add(&w, 100 + i, if i % 2 == 0 { &in_tip } else { "" });
    }
    let few = measure();
    for i in 10..200u64 {
        add(&w, 100 + i, if i % 2 == 0 { &in_tip } else { "" });
    }
    let many = measure();
    assert!(few > 0, "the selection's own git calls were not seen");
    assert_eq!(few, many, "git spawns per selection");
}
