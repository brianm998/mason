// SPDX-License-Identifier: GPL-3.0-or-later

//! #3134: one red in twenty keeps the full batch size, and a red taken back as the base's own
//! does not count toward the rate.

use crate::support;
use mason_daemon::views::Ctx;
use mason_daemon::Daemon;
use std::sync::Arc;
use support::lw::*;

const TOML: &str =
    "window = \"600s\"\nmax_size = 4\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";

/// Record `n` landed batches; the first `red` went red. Returns the ids.
fn record(d: &Arc<Daemon>, red: usize, n: usize) -> Vec<u64> {
    (0..n)
        .map(|i| {
            let id = d
                .store
                .add_batch("scratch", &format!("{}", i + 1), 1)
                .unwrap();
            if i < red {
                d.store.set_batch_went_red(id).unwrap();
            }
            d.store
                .set_batch(id, "landed", "", "", "", "", true, 2)
                .unwrap();
            id
        })
        .collect()
}

fn mode_line(d: &Arc<Daemon>) -> String {
    let w = d.world().unwrap();
    Ctx::new(d, &w).landing("scratch").modes.join("; ")
}

#[test]
fn one_red_in_twenty_keeps_the_full_size() {
    let w = world(TOML, &[]);
    record(&w.d, 1, 20);
    let line = mode_line(&w.d);
    assert!(
        !line.contains("batch size"),
        "no shrink for 1 of 20: {line}"
    );
    assert!(line.contains("up to 4 per batch"), "{line}");
}

#[test]
fn a_base_excused_red_does_not_count() {
    let w = world(TOML, &[]);
    let ids = record(&w.d, 10, 20);
    assert!(mode_line(&w.d).contains("batch size 2 of 4"));
    for id in &ids[..10] {
        w.d.store.clear_batch_went_red(*id).unwrap();
    }
    let line = mode_line(&w.d);
    assert!(!line.contains("batch size"), "{line}");
}
