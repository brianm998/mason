// SPDX-License-Identifier: GPL-3.0-or-later

//! #2821: a compile error in the lint is blamed on the task that changed the struct, not the
//! one that edits the file the error shows in; a blame the next round disproves is dropped.

use crate::support;
use support::lw::*;
use support::*;

fn tiers(size: usize) -> String {
    format!("window = \"60s\"\nmax_size = {size}\n[[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n")
}

/// A `checks.sh` whose lint prints a rustc E0063 when `x/def.rs` has the new field and
/// `x/use.rs` (a literal that lacks it) exists, and a plain error at `x/b.rs` when
/// `x/red.lint` exists.
fn script() -> String {
    "#!/bin/sh\nn=\"$1\"\necho \"1..1\"\n\
if [ \"$n\" = lint ] && [ -f x/def.rs ] && [ -f x/use.rs ]; then\n\
  echo \"error[E0063]: missing field \\`extra\\` in initializer of \\`T\\`\"\n\
  echo \" --> x/use.rs:1:1\"\n  echo \"not ok 1 - $n\"; exit 1\nfi\n\
if [ \"$n\" = lint ] && [ -f x/red.lint ]; then\n\
  echo \"error[E0425]: cannot find value \\`zzz\\` in this scope\"\n\
  echo \" --> x/b.rs:1:1\"\n  echo \"not ok 1 - $n\"; exit 1\nfi\n\
echo \"ok 1 - $n\"\n"
        .to_string()
}

#[test]
fn the_task_that_added_the_field_is_sent_back_not_the_one_editing_the_file() {
    let w = world(&tiers(3), &[("checks.sh", &script())]);
    let t1 = w.task("other", &[("x/other.txt", "1")]);
    let a = w.task(
        "adds the field",
        &[(
            "x/def.rs",
            "pub struct T {\n    pub id: u64,\n    pub extra: String,\n}\n",
        )],
    );
    let b = w.task(
        "uses the struct",
        &[("x/use.rs", "fn f() { T { id: 1 }; }\n")],
    );
    wait_for("the innocent tasks to land", 240, || {
        w.landed(t1) && w.landed(b)
    });
    wait_for("the cause to go back", 60, || w.sent_back(a).is_some());
    assert!(w.sent_back(b).is_none());
}

#[test]
fn a_blame_the_next_round_disproves_is_dropped() {
    let w = world(&tiers(3), &[("checks.sh", &script())]);
    let t1 = w.task("one", &[("x/one.txt", "1")]);
    // Edits the file the error shows in, but causes nothing.
    let b = w.task("edits b", &[("x/b.rs", "// edit\n")]);
    let c = w.task("bad", &[("x/red.lint", "boom")]);
    wait_for("every task to be settled", 240, || {
        (w.landed(t1) || w.sent_back(t1).is_some())
            && (w.landed(b) || w.sent_back(b).is_some())
            && (w.landed(c) || w.sent_back(c).is_some())
    });
    let notes: Vec<String> =
        w.d.store
            .batches(Some("scratch"), 10)
            .unwrap()
            .iter()
            .map(|x| x.note.clone())
            .collect();
    let state = format!(
        "t1 landed {} back {:?}; b landed {} back {:?}; c landed {} back {:?}",
        w.landed(t1),
        w.sent_back(t1),
        w.landed(b),
        w.sent_back(b),
        w.landed(c),
        w.sent_back(c)
    );
    assert!(w.landed(t1) && w.landed(b), "{state} {notes:?}");
    assert!(
        w.sent_back(c).is_some() && w.sent_back(b).is_none(),
        "{notes:?}"
    );
}
