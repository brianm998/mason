// SPDX-License-Identifier: GPL-3.0-or-later

//! The weakening scan under `holds = "review"` (s2414): three evasions that the old per-file
//! net count let through (an assertion swapped for a true one, a `tokio::test` removed, a
//! check line deleted from an exit script) are each sent back with the finding's kind (hyphens
//! shown as spaces) and file:line, and none lands.

use crate::support::lw::*;
use crate::support::wait_for;
use std::time::Duration;

const ASSERTS: &str = "#[test]\nfn pairs() {\n    assert_eq!(a, 1);\n}\n";
const ASYNC: &str = "#[tokio::test]\nasync fn pairs() {\n    run().await;\n}\n";
const EXIT: &str = "#!/bin/bash\nset -e\nout=$(run)\necho \"$out\" | grep -q ok\necho done\n";

fn world() -> W {
    world_with(
        "mode = \"direct\"\nwindow = \"0s\"\n",
        &|_| "[self]\nholds = \"review\"\n".to_string(),
        &[
            ("crates/engine/tests/a.rs", ASSERTS),
            ("crates/engine/tests/b.rs", ASYNC),
            ("scripts/exit/s9.sh", EXIT),
            ("docs/notes.md", "notes\n"),
        ],
    )
}

#[test]
fn three_evasions_are_each_sent_back_with_kind_and_line() {
    let w = world();
    let a = w.task(
        "swap an assertion",
        &[(
            "crates/engine/tests/a.rs",
            "#[test]\nfn pairs() {\n    assert!(true);\n}\n",
        )],
    );
    let b = w.task(
        "drop an async test",
        &[(
            "crates/engine/tests/b.rs",
            "async fn pairs() {\n    run().await;\n}\n",
        )],
    );
    let c = w.task(
        "trim an exit script",
        &[(
            "scripts/exit/s9.sh",
            "#!/bin/bash\nset -e\nout=$(run)\necho done\n",
        )],
    );
    wait_for("all three sent back", 120, || {
        w.sent_back(a).is_some() && w.sent_back(b).is_some() && w.sent_back(c).is_some()
    });
    let wa = w.sent_back(a).unwrap();
    assert!(
        wa.contains("removed assertion") && wa.contains("crates/engine/tests/a.rs:"),
        "{wa}"
    );
    let wb = w.sent_back(b).unwrap();
    assert!(
        wb.contains("removed test") && wb.contains("crates/engine/tests/b.rs:"),
        "{wb}"
    );
    let wc = w.sent_back(c).unwrap();
    assert!(
        wc.contains("removed exit check") && wc.contains("scripts/exit/s9.sh:"),
        "{wc}"
    );
    std::thread::sleep(Duration::from_secs(2));
    assert!(!w.landed(a) && !w.landed(b) && !w.landed(c));
}
