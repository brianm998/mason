// SPDX-License-Identifier: GPL-3.0-or-later

//! #3021: the batch size follows the recent red rate with speculation off, and the history is
//! read from the store, so a daemon restart does not forget it.

use crate::support;
use mason_daemon::views::Ctx;
use mason_daemon::Daemon;
use std::sync::Arc;
use support::lw::*;

const TOML: &str =
    "window = \"600s\"\nmax_size = 4\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";

/// Record `n` finished batches, the first `red` of them red in round 1, the rest landed clean.
fn record(d: &Arc<Daemon>, red: usize, n: usize) {
    for i in 0..n {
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
    }
}

fn mode_line(d: &Arc<Daemon>) -> String {
    let w = d.world().unwrap();
    Ctx::new(d, &w).landing("scratch").modes.join("; ")
}

#[test]
fn red_batches_shrink_the_next_batch_with_speculation_off() {
    let w = world(TOML, &[]);
    let line = mode_line(&w.d);
    assert!(line.contains("up to 4 per batch"), "{line}");
    assert!(
        !line.contains("batch size"),
        "no history, no shrink: {line}"
    );
    record(&w.d, 10, 20);
    let line = mode_line(&w.d);
    assert!(
        line.contains("batch size 2 of 4: 10 of the last 20 batches went red"),
        "{line}"
    );
}

#[test]
fn the_red_history_survives_a_daemon_restart() {
    let w = world(TOML, &[]);
    record(&w.d, 10, 20);
    let W { s, d } = w;
    drop(d);
    let d = s.start_with(|_| {});
    let line = mode_line(&d);
    assert!(
        line.contains("batch size 2 of 4: 10 of the last 20 batches went red"),
        "{line}"
    );
}
