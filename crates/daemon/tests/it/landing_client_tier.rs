// SPDX-License-Identifier: GPL-3.0-or-later

//! The `clients` landing tier (#2234). On 2026-12-09 two Swift client tasks, each green in its
//! own test step, landed a tree that did not compile, and then the conflict resolver rewrote a
//! Swift file that nothing compiled at landing: no tier named the client suites. Here `beta`
//! stands in for `swift-clients` (the impact map gives it `b/**`), and `alpha`, the batch
//! tier's suite, for `cargo-workspace` (`a/**`). Fake suite commands, real git, the real
//! coordinator; no timing is asserted.

use crate::support;
use support::lw::*;
use support::*;

const TIERS: &str = "[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n\n[[tier]]\nname = \"clients\"\nsuites = [\"beta\"]\n";

fn landing(head: &str) -> String {
    format!("{head}{TIERS}")
}

fn batch_notes(w: &W) -> Vec<String> {
    w.d.store
        .batches(Some("scratch"), 20)
        .unwrap()
        .iter()
        .map(|b| b.note.clone())
        .collect()
}

/// The names of every suite log of every batch.
fn batch_logs(w: &W) -> Vec<String> {
    let mut out = vec![];
    for b in w.d.store.batches(Some("scratch"), 20).unwrap() {
        let dir =
            w.d.cfg
                .task_dir(0)
                .parent()
                .unwrap()
                .join("batches")
                .join(b.id.to_string());
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            if n.ends_with(".log") {
                out.push(n);
            }
        }
    }
    out.sort();
    out
}

fn ran(w: &W, suite: &str) -> bool {
    batch_logs(w)
        .iter()
        .any(|n| n.ends_with(&format!("-{suite}.log")))
}

#[test]
fn a_batch_touching_the_client_paths_runs_the_clients_tier_and_a_red_goes_back() {
    let w = world(&landing("window = \"2s\"\n"), &[]);
    let bad = w.task("client does not build", &[("b/red.beta", "x")]);
    wait_for("the client task to go back", 300, || {
        w.sent_back(bad).is_some()
    });
    assert!(!w.on_main("b/red.beta"));
    let why = w.sent_back(bad).unwrap();
    assert!(why.contains("beta"), "{why}");
    assert!(ran(&w, "beta"), "{:?}", batch_logs(&w));

    // A green client change lands, proven by the same tier.
    let good = w.task("client builds", &[("b/ok.swift", "1")]);
    wait_for("the green client task to land", 300, || w.landed(good));
    assert!(w.on_main("b/ok.swift"));
    assert!(
        !batch_notes(&w)
            .iter()
            .any(|n| n.contains("beta: not selected")),
        "{:?}",
        batch_notes(&w)
    );
}

#[test]
fn a_batch_that_touches_no_client_path_does_not_run_the_clients_tier_and_says_so() {
    let w = world(&landing("window = \"2s\"\n"), &[]);
    let t = w.task("crate only", &[("a/one.txt", "1")]);
    wait_for("the crate task to land", 300, || w.landed(t));
    let logs = batch_logs(&w);
    assert!(ran(&w, "alpha"), "{logs:?}");
    assert!(!ran(&w, "beta"), "{logs:?}");
    assert!(
        batch_notes(&w)
            .iter()
            .any(|n| n.contains("beta: not selected for this batch")),
        "{:?}",
        batch_notes(&w)
    );
}

/// `beta` is red when the Swift file declares `ProviderLevel` twice: what each of two tasks
/// added alone, and what the resolver's union of both leaves.
fn checks_with_duplicate_rule() -> String {
    CHECKS.replacen(
        "n=\"$1\"\n",
        "n=\"$1\"\nif [ \"$n\" = beta ] && [ -f b/Providers.swift ] && [ \"$(grep -c 'enum ProviderLevel' b/Providers.swift)\" -gt 1 ]; then echo \"1..1\"; echo \"not ok 1 - beta (ProviderLevel declared twice)\"; exit 1; fi\n",
        1,
    )
}

/// A resolver that keeps both sides of every conflicted file: the marker lines go, every
/// other line stays. Built with regex counts so this file holds no marker line itself.
const RESOLVE: &str = r#"#!/bin/sh
for f in $MASON_CONFLICT_FILES; do
  grep -v -e '^<\{7\}' -e '^=\{7\}' -e '^>\{7\}' "$f" > "$f.resolved" && mv "$f.resolved" "$f"
done
"#;

#[test]
fn a_swift_file_the_resolver_rewrote_is_built_by_the_clients_tier_before_it_lands() {
    let checks = checks_with_duplicate_rule();
    // The batch forms when the second task is admitted (max_size), never on the timer, so both
    // are merged together and the second one's conflict goes to the resolver.
    let w = world(
        &landing("window = \"20m\"\nmax_size = 2\nresolver = \"sh resolve.sh\"\n"),
        &[
            ("checks.sh", &checks),
            ("resolve.sh", RESOLVE),
            ("b/Providers.swift", "import Foundation\n// levels\n"),
        ],
    );
    let one = w.task(
        "one",
        &[(
            "b/Providers.swift",
            "import Foundation\nenum ProviderLevel { case a }\n",
        )],
    );
    let two = w.task(
        "two",
        &[(
            "b/Providers.swift",
            "import Foundation\nenum ProviderLevel { case b }\n",
        )],
    );
    let both_on_main = || {
        let text = mason_landing::git::run(&w.s.origin, &["show", "main:b/Providers.swift"])
            .unwrap_or_default();
        text.matches("enum ProviderLevel").count() > 1
    };
    wait_for("a task to go back", 300, || {
        w.sent_back(one).is_some() || w.sent_back(two).is_some()
    });
    assert!(
        !both_on_main(),
        "the resolved tree does not build and must not land"
    );
    // The resolved tree reached the clients tier: its run is the one that went red.
    assert!(ran(&w, "beta"), "{:?}", batch_logs(&w));
    let why = w
        .sent_back(one)
        .or_else(|| w.sent_back(two))
        .unwrap_or_default();
    assert!(why.contains("beta"), "{why}");
}
