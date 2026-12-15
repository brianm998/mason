// SPDX-License-Identifier: GPL-3.0-or-later

//! s2876 (decision 2629): a lone task fills a batch of `max_size = 1`, so it forms at once and
//! does not wait out `window = "30s"`. The CI-wait modules rely on this. The limit below is a
//! hang limit only; nothing here compares elapsed time.

use crate::support;
use support::lw::*;
use support::*;

#[test]
fn a_lone_task_fills_a_max_size_one_batch_and_lands_inside_the_window() {
    let toml = "mode = \"direct-ci\"\nwindow = \"30s\"\nmax_size = 1\nmax_fold = 4\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n";
    let w = world_with(
        toml,
        &|_| {
            "[ci]\nkind = \"command\"\ntrigger = \"echo $MASON_SHA\"\nstatus = \"echo success\"\npoll_s = 1\ntimeout_s = 120\n".to_string()
        },
        &[],
    );
    let t = w.task("solo", &[("x/solo.txt", "1")]);
    wait_for("the lone task to land", 20, || w.landed(t));
    assert!(w.on_main("x/solo.txt"));
}
