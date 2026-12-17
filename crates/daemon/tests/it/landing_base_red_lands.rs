// SPDX-License-Identifier: GPL-3.0-or-later

//! #3020: a batch whose every red is also red on the base alone records the base red (known-red
//! entry or freeze, base-fix task) and lands without those checks; a red the base does not show
//! still goes down the ladder; over `known_red_max` the batch waits under the freeze.

use crate::support;
use mason_core::TaskId;
use support::lw::*;
use support::*;

/// A batch that forms when it holds exactly `size` tasks, with a lint tier.
fn tiers(size: usize, extra: &str) -> String {
    format!(
        "window = \"60s\"\nmax_size = {size}\n{extra}[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n[[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n"
    )
}

/// The project's lint suite as MASON's own was: judged by a pass pattern that a clean run, which
/// prints `lint clean`, never matches. (The pattern cannot be `^$`: a definition whose
/// `pass_regex` matches a blank line is invalid, so no task could be pinned to it.) The landing lint tier judges by exit status;
/// run again as a suite, a clean lint read "proved nothing" and was red.
const DEFINITION: &str = r#"schema = 1
start = "develop"

[step.develop]
type = "agent"
category = "developing"
next = "land"

[step.land]
type = "landing"
category = "landing"
on_red = "develop"
max_rounds = 3

[suite.alpha]
command = "sh checks.sh alpha"
parser = "tap"
min_tests = 1
level = "unit"

[suite.lint]
command = "sh lintcheck.sh"
parser = "regex"
pass_regex = '^lint passed$'
fail_regex = '^error'
min_tests = 1
level = "landing"
"#;

/// The lint command. Red, naming its first error, in this order: a tree with `base.red` (the
/// base's own red, whatever a member adds); a member's `x/bad/http.rs` (a module found twice);
/// `x/one.red`, `x/two.red`; and, where `base.alone` is in the tree, a tree with no `x/` at all
/// (the base with no member): another error of the base's.
const LINT: &str = r#"#!/bin/sh
has() { [ -n "$(find . -name "$1" -not -path "./.git/*")" ]; }
if has base.red; then echo "error: the base is red"; exit 1; fi
if has http.rs; then echo "error: file for module found at both x/bad/http.rs and x/bad/http/mod.rs"; exit 1; fi
if has one.red; then echo "error: one is red"; exit 1; fi
if has two.red; then echo "error: two is red"; exit 1; fi
if has base.alone && [ ! -d x ]; then echo "error: the base alone is red another way"; exit 1; fi
echo "lint clean"
"#;

fn project(size: usize, extra: &str, base: &[(&str, &str)]) -> W {
    let mut files: Vec<(&str, &str)> =
        vec![(".mason/mason.toml", DEFINITION), ("lintcheck.sh", LINT)];
    files.extend_from_slice(base);
    world(&tiers(size, extra), &files)
}

fn notes(w: &W) -> Vec<String> {
    w.d.store
        .batches(Some("scratch"), 20)
        .unwrap()
        .iter()
        .map(|b| b.note.clone())
        .collect()
}

/// What a stuck wait shows: the batches' notes and splits, and each task's runs and logs.
fn stuck(w: &W, tasks: &[TaskId]) -> String {
    let mut out = format!("notes: {:#?}\n", notes(w));
    for b in w.d.store.batches(Some("scratch"), 20).unwrap() {
        out.push_str(&format!(
            "batch {} phase {:?}: {:?}\n",
            b.id,
            b.phase,
            w.d.store.batch_splits(b.id).unwrap()
        ));
    }
    for t in tasks {
        out.push_str(&describe_task(&w.d, *t));
        out.push('\n');
    }
    out
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

#[test]
fn a_batch_red_only_where_the_base_is_red_lands_and_files_the_base_fix() {
    std::env::set_var("MASON_TEST_MIN_WAIT_S", "100"); // TMPDIAG
    // Every member is red alone and the base alone is red with the same error.
    let w = project(2, "known_red_max = 10\n", &[("base.red", "1")]);
    let t1 = w.task("one", &[("x/one.txt", "1")]);
    let t2 = w.task("two", &[("x/two.txt", "2")]);
    wait_for_reporting(
        "both to land",
        240,
        || w.landed(t1) && w.landed(t2),
        || stuck(&w, &[t1, t2]),
    );
    assert!(w.sent_back(t1).is_none() && w.sent_back(t2).is_none());
    assert!(w.on_main("x/one.txt") && w.on_main("x/two.txt"));
    // The base fix is filed all the same.
    let filed = w
        .d
        .world()
        .unwrap()
        .tasks
        .values()
        .any(|t| t.title.contains("base"));
    assert!(filed, "{}", stuck(&w, &[t1, t2]));
    assert!(
        notes(&w)
            .iter()
            .any(|n| n.contains("excused as the base's own") && n.contains("lint")),
        "{:?}",
        notes(&w)
    );
}

#[test]
fn a_second_red_the_base_does_not_show_still_goes_down_the_ladder() {
    std::env::set_var("MASON_TEST_MIN_WAIT_S", "100"); // TMPDIAG
    // Each member is red with an error of its own; the base alone is red with a third.
    let w = project(2, "known_red_max = 10\n", &[("base.alone", "1")]);
    let one = w.task("one", &[("x/one.red", "1")]);
    let two = w.task("two", &[("x/two.red", "2")]);
    { // TMPDIAG
        let d = w.d.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(150));
            use std::io::Write;
            let mut out = String::new();
            for b in d.store.batches(Some("scratch"), 20).unwrap() {
                out.push_str(&format!("batch {} phase {:?} note {:?}\n", b.id, b.phase, b.note));
            }
            let pid = d.project_id_by_name("scratch").unwrap();
            let say = |m: String| { let _ = writeln!(std::io::stderr(), "TMPDIAG {m}"); };
            say("start".into());
            say(format!("queued {:?}", d.landing().queued(pid)));
            say(format!("collecting {:?}", d.landing().collecting(pid)));
            say(format!("attention {:?}", d.landing().attention()));
            say(format!("idle {}", d.landing().idle_ms(pid)));
            say(format!("draining {} offline {}", d.landing().draining(), d.landing().offline(pid)));
            say(format!("holds {}", d.landing().holds_batch_work(pid)));
            say(format!("running {}", d.landing().running_batches(pid)));
            say(format!("freezes {:?}", d.store.freezes()));
            for t in [one, two] { out.push_str(&describe_task(&d, t)); }
            let _ = writeln!(std::io::stderr(), "TMPDIAG\n{out}");
            std::process::exit(3);
        });
    }
    wait_for_reporting(
        "both to go back",
        240,
        || w.sent_back(one).is_some() && w.sent_back(two).is_some(),
        || stuck(&w, &[one, two]),
    );
    assert!(!w.landed(one) && !w.landed(two));
    assert!(!notes(&w).iter().any(|n| n.contains("excused as the base's own")));
}

#[test]
fn over_the_known_red_cap_the_batch_waits_under_the_freeze() {
    std::env::set_var("MASON_TEST_MIN_WAIT_S", "100"); // TMPDIAG
    let w = project(2, "known_red_max = 1\n", &[("base.red", "1")]);
    let n = now_ms();
    w.d.store
        .ledger_seen_red_with(
            "alpha",
            "t_other",
            "base",
            "0123456789abcdef",
            n,
            "e1",
            "scratch",
            n + mason_store::KNOWN_RED_TTL_MS,
        )
        .unwrap();
    let t1 = w.task("one", &[("x/one.txt", "1")]);
    let t2 = w.task("two", &[("x/two.txt", "2")]);
    wait_for_reporting(
        "the freeze",
        240,
        || {
            mason_daemon::attention::known_red_ceiling_pass(&w.d, now_ms());
            !w.d.store.freezes().unwrap().is_empty()
        },
        || stuck(&w, &[t1, t2]),
    );
    assert!(!w.landed(t1) && !w.landed(t2), "{}", stuck(&w, &[t1, t2]));
}
