// SPDX-License-Identifier: GPL-3.0-or-later

//! The quick landing lane under `verify = "after"`: a quick group runs beside a full batch, a
//! full batch beside a quick group, a task that shares only a file (not a function) with what
//! the base moved still lands quickly, and a quick landing that folded in a moved base is judged
//! and reverted against the base it was pushed onto.
//!
//! Real git, real suites, the real coordinator; no timing is asserted.

use crate::support;
use mason_core::*;
use support::lw::*;
use support::*;

const TOML: &str = "mode = \"direct\"\nwindow = \"1s\"\nmax_size = 5\nparallel = 1\n\
    verify = \"after\"\n\
    [[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n\
    [[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n\
    [on_red]\npost_land_revert = true\n";

/// Sixty lines, so two edits far apart merge cleanly.
fn big(first: &str, middle: &str, last: &str) -> String {
    let mut lines: Vec<String> = (0..60).map(|i| format!("line {i}")).collect();
    lines[0] = first.into();
    lines[30] = middle.into();
    lines[59] = last.into();
    lines.join("\n") + "\n"
}

/// Two functions far enough apart that edits to each merge cleanly.
fn rust(one: &str, two_head: &str, two_tail: &str) -> String {
    let filler: String = (0..12).map(|i| format!("    let _f{i} = {i};\n")).collect();
    format!(
        "pub fn one() {{\n    {one}\n}}\n\npub fn two() {{\n    {two_head}\n{filler}    {two_tail}\n}}\n"
    )
}

fn alone_tasks(w: &W) -> Vec<String> {
    w.d.store
        .batches(Some("scratch"), 50)
        .unwrap()
        .into_iter()
        .filter(|b| b.note.contains(mason_daemon::landing::LANDED_ALONE))
        .flat_map(|b| b.tasks.split(',').map(str::to_string).collect::<Vec<_>>())
        .collect()
}

fn queued(w: &W, t: TaskId) -> bool {
    let pid = w.d.project_id_by_name("scratch").unwrap();
    w.d.landing().queued(pid).contains(&t)
}

/// Push to the base and fetch, so that the daemon reads the new tip when it next looks and not
/// whenever its own fetch is next due.
fn base_moves(w: &W, files: &[(&str, &str)], message: &str) {
    w.s.push_files(files, message);
    sh(&w.s.repo, &["fetch", "-q", "origin"]);
}

/// A task that cannot land quickly (the base moves in a file it changes, and it is not Rust, so
/// which part moved cannot be told), whose batch waits in `integration` while `gate` exists.
fn full_task(w: &W, gate: &std::path::Path) -> TaskId {
    std::fs::write(gate, "").unwrap();
    let mine = big("line 0", "line 30", "the full task");
    let gate_path = gate.display().to_string();
    let t = w.task_with(
        "full route",
        &[
            ("big.txt", mine.as_str()),
            ("c/gate.integration", gate_path.as_str()),
        ],
        |w, _| {
            base_moves(
                w,
                &[("big.txt", &big("base moved", "line 30", "line 59"))],
                "base moves",
            );
        },
    );
    let entered = format!("{gate_path}.entered");
    wait_for("the full batch to be in its suite", 240, || {
        std::path::Path::new(&entered).exists()
    });
    t
}

fn quick_world() -> W {
    // More than one compile slot: a batch whose build hangs does not stop the other's.
    world_built_tweaked(
        TOML,
        "",
        &[("big.txt", &big("line 0", "line 30", "line 59"))],
        false,
        &|d| {
            d.replacen(
                "[resource.compile]\ncount = 1",
                "[resource.compile]\ncount = 4",
                1,
            )
        },
    )
}

#[test]
fn a_quick_group_lands_beside_a_running_full_batch() {
    let w = quick_world();
    let gate = outside_path("quick-beside-full");
    let full = full_task(&w, &gate);
    // A path the impact map does not place, so the full batch cannot pass over it.
    let quick = w.task("quick", &[("d/two.txt", "2")]);
    wait_for("the quick task to land beside the batch", 240, || {
        w.landed(quick)
    });
    assert!(!w.landed(full), "the full batch is still in its suite");
    assert_eq!(alone_tasks(&w), vec![quick.0.to_string()]);
    std::fs::remove_file(&gate).unwrap();
    wait_for("the full batch to land", 300, || w.landed(full));
    assert!(w.on_main("d/two.txt") && w.on_main("c/gate.integration"));
    // It folded the quick landing in without running its suites again.
    let debts = w.d.store.debts(Some(full.0), false).unwrap();
    assert!(
        debts
            .iter()
            .any(|r| mason_daemon::suites::is_moved_base_debt(&r.reason)),
        "{debts:?}"
    );
}

#[test]
fn a_member_that_shares_a_file_with_the_running_batch_does_not_hold_back_the_others() {
    let w = quick_world();
    let gate = outside_path("quick-shares-file");
    let full = full_task(&w, &gate);
    let shares = w.task(
        "shares big.txt",
        &[("big.txt", &big("base moved", "quick", "line 59"))],
    );
    wait_for("it to be queued", 120, || queued(&w, shares));
    let apart = w.task("shares nothing", &[("b/two.txt", "2")]);
    wait_for("the other to land", 240, || w.landed(apart));
    assert!(!w.landed(full));
    assert!(!w.landed(shares) && queued(&w, shares));
    std::fs::remove_file(&gate).unwrap();
    wait_for("the rest to land", 300, || {
        w.landed(full) && w.landed(shares)
    });
}

#[test]
fn a_full_batch_starts_beside_a_running_quick_group() {
    let w = quick_world();
    let pidfile = outside_path("full-beside-quick");
    let quick = w.task(
        "quick, in its build",
        &[
            ("a/one.txt", "1"),
            ("a/hang.build.alpha", pidfile.to_str().unwrap()),
        ],
    );
    wait_for("the quick group to be building", 240, || {
        std::fs::read_to_string(&pidfile).is_ok_and(|p| !p.trim().is_empty())
    });
    let build = std::fs::read_to_string(&pidfile)
        .unwrap()
        .trim()
        .to_string();
    let kill = |signal: &str| {
        std::process::Command::new("/bin/kill")
            .args([signal, build.as_str()])
            .status()
            .is_ok_and(|s| s.success())
    };
    let mine = big("line 0", "line 30", "the full task");
    let full = w.task_with("full route", &[("big.txt", &mine)], |w, _| {
        base_moves(
            w,
            &[("big.txt", &big("base moved", "line 30", "line 59"))],
            "base moves",
        );
    });
    wait_for("the full batch to land beside it", 240, || w.landed(full));
    // The same build still hangs: the batch did not wait for it to be cut off.
    assert!(kill("-0") && !w.landed(quick));
    kill("-TERM");
}

#[test]
fn a_task_lands_quickly_when_the_base_moved_in_another_function_of_its_file() {
    let w = world_built(
        TOML,
        &[("lib/x.rs", &rust("base();", "head();", "tail();"))],
    );
    let mine = rust("base();", "head();", "mine();");
    let t = w.task_with("changes two", &[("lib/x.rs", &mine)], |w, _| {
        base_moves(
            w,
            &[("lib/x.rs", &rust("moved();", "head();", "tail();"))],
            "the base changes one",
        );
    });
    wait_for("it to land", 300, || w.landed(t));
    assert_eq!(alone_tasks(&w), vec![t.0.to_string()]);
}

#[test]
fn a_task_takes_the_batch_path_when_the_base_moved_in_the_same_function() {
    let w = world_built(
        TOML,
        &[("lib/x.rs", &rust("base();", "head();", "tail();"))],
    );
    let mine = rust("base();", "head();", "mine();");
    let t = w.task_with("changes two", &[("lib/x.rs", &mine)], |w, _| {
        base_moves(
            w,
            &[("lib/x.rs", &rust("base();", "moved();", "tail();"))],
            "the base changes two",
        );
    });
    wait_for("it to land", 300, || w.landed(t));
    assert!(alone_tasks(&w).is_empty());
}

#[test]
fn a_quick_landing_that_folded_in_a_moved_base_is_reverted_and_nothing_else() {
    let w = quick_world();
    let gate = outside_path("folded-revert");
    std::fs::write(&gate, "").unwrap();
    let gate_path = gate.display().to_string();
    // Red on `integration` after it lands; held in its lint while the base moves.
    let bad = w.task(
        "breaks integration",
        &[
            ("stale.a", "1"),
            ("stale.b", "1"),
            ("gate.lint", gate_path.as_str()),
        ],
    );
    let entered = format!("{gate_path}.entered");
    wait_for("the quick group to be in its lint", 240, || {
        std::path::Path::new(&entered).exists()
    });
    w.s.push_files(&[("other.txt", "someone else's")], "the base moves");
    std::fs::remove_file(&gate).unwrap();
    wait_for("it to land", 300, || w.landed(bad));
    wait_for("the revert", 300, || {
        w.d.store
            .read_since(0, 100_000)
            .unwrap()
            .iter()
            .any(|e| matches!(&e.event.kind, EventKind::Reopened { task, .. } if *task == bad))
    });
    assert!(!w.on_main("stale.a") && !w.on_main("stale.b"));
    assert!(w.on_main("other.txt"), "what the base had is kept");
}
