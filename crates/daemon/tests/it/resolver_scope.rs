// SPDX-License-Identifier: GPL-3.0-or-later

//! A conflict resolution is held to the conflicted files and inspected (task 2393). Two tasks
//! conflict in `shared.txt` (or `src/t.rs`) and the batch's resolver settles it. A resolver that
//! also writes an unrelated file lands neither edit and the task is set aside with a note naming
//! the file; a resolution that touches only the conflicted file but adds an ignore attribute there is
//! held for the owner. Fake suite commands, real git, the real coordinator; no timing is asserted.

use crate::support;
use support::lw::*;
use support::*;

const TIERS: &str = "[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n";

const LANDING: &str = "window = \"20m\"\nmax_size = 2\nresolver = \"sh resolve.sh\"\n";

fn landing() -> String {
    format!("{LANDING}{TIERS}")
}

fn notes(w: &W) -> Vec<String> {
    w.d.store
        .batches(Some("scratch"), 20)
        .unwrap()
        .iter()
        .map(|b| b.note.clone())
        .collect()
}

#[test]
fn a_resolver_that_also_writes_an_unrelated_file_lands_neither_edit() {
    let resolve =
        "#!/bin/sh\nfor f in $MASON_CONFLICT_FILES; do printf 'merged\\n' > \"$f\"; done\n\
                   mkdir -p lib && printf 'x\\n' > lib/extra.rs\n";
    let w = world(
        &landing(),
        &[
            ("checks.sh", CHECKS),
            ("resolve.sh", resolve),
            ("shared.txt", "base\n"),
        ],
    );
    let one = w.task("one", &[("shared.txt", "from one\n")]);
    let two = w.task("two", &[("shared.txt", "from two\n")]);
    wait_for("the first task to land", 300, || w.landed(one));
    wait_for("the second task to be set aside", 300, || {
        notes(&w).iter().any(|n| n.contains("lib/extra.rs"))
    });
    assert!(!w.on_main("lib/extra.rs"));
    assert!(!w.landed(two));
    let on_main = mason_landing::git::run(&w.s.origin, &["show", "main:shared.txt"]).unwrap();
    assert_eq!(on_main, "from one");
    assert!(
        notes(&w)
            .iter()
            .any(|n| n.contains("edited files outside the conflict")),
        "{:?}",
        notes(&w)
    );
}

#[test]
fn a_resolution_that_adds_an_ignore_in_the_conflicted_file_is_held_for_the_owner() {
    let attr = format!("#[{}]", "ign".to_string() + "ore");
    let resolve = format!(
        "#!/bin/sh\nfor f in $MASON_CONFLICT_FILES; do printf '{attr}\\nfn t() {{}}\\n' > \"$f\"; done\n"
    );
    let resolve = resolve.as_str();
    let w = world(
        &landing(),
        &[
            ("checks.sh", CHECKS),
            ("resolve.sh", resolve),
            ("src/t.rs", "fn t() {}\n"),
        ],
    );
    let one = w.task("one", &[("src/t.rs", "fn t() { one(); }\n")]);
    let two = w.task("two", &[("src/t.rs", "fn t() { two(); }\n")]);
    wait_for("the second task to be held", 300, || {
        w.d.store.hold(two.0).ok().flatten().is_some()
    });
    let hold = w.d.store.hold(two.0).unwrap().unwrap();
    assert!(
        hold.reasons.starts_with("conflict resolution: "),
        "{}",
        hold.reasons
    );
    assert!(hold.approved_by.is_none());
    assert!(!w.landed(two));
    let main = mason_landing::git::run(&w.s.origin, &["show", "main:src/t.rs"]).unwrap_or_default();
    assert!(!main.contains(&attr), "{main}");
    let _ = one;
}
