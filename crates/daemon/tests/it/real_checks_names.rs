// SPDX-License-Identifier: GPL-3.0-or-later

//! docs/real-checks.md names no `scripts/exit/s<N>-real.sh` that does not exist (s3892).

use std::path::Path;

#[test]
fn every_real_script_the_checklist_names_exists() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let page = std::fs::read_to_string(root.join("docs/real-checks.md")).unwrap();
    let missing: Vec<&str> = page
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '.'))
        .map(|word| word.trim_end_matches('.'))
        .filter(|word| {
            word.strip_prefix('s')
                .and_then(|rest| rest.strip_suffix("-real.sh"))
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        })
        .filter(|name| !root.join("scripts/exit").join(name).is_file())
        .collect();
    assert!(
        missing.is_empty(),
        "docs/real-checks.md names scripts that do not exist: {missing:?}"
    );
}
