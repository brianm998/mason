// SPDX-License-Identifier: GPL-3.0-or-later

//! #3026: the stacking window is rebuilt from the stored batch history, so a daemon restart
//! after a run of reds does not reset it to its start of 2.

use crate::support;
use mason_daemon::views::Ctx;
use mason_daemon::Daemon;
use std::sync::Arc;
use support::lw::*;

const TOML: &str = "window = \"1s\"\nmax_size = 4\nspeculate = 4\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";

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
fn the_window_after_reds_survives_a_restart() {
    let w = world(TOML, &[]);
    let line = mode_line(&w.d);
    assert!(
        line.contains("stacking window 2 of 4"),
        "no history: {line}"
    );
    let W { s, d } = w;
    // Two reds in a row halve the window from 2 to 1 and keep it there.
    record(&d, 3, 3);
    drop(d);
    let d = s.start_with(|_| {});
    let line = mode_line(&d);
    assert!(line.contains("stacking window 1 of 4"), "{line}");
}
