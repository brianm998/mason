// SPDX-License-Identifier: GPL-3.0-or-later

//! 2026-12-07: a `landing.toml` on the base branch used two keys this daemon did not know, and
//! landing stopped for everything. The file is read from the base, so a newer file reaches an
//! older daemon by design; the daemon skips what it does not know, says so, and keeps landing.

use crate::support;
use support::lw::*;
use support::*;

const NEWER: &str = "window = \"2s\"\nmax_size = 5\nkey_from_a_newer_mason = true\n\
                     [[tier]]\nname = \"batch\"\nnext_tier_setting = 1\nsuites = []\n";

#[test]
fn a_key_this_daemon_does_not_know_is_skipped_reported_and_landing_goes_on() {
    let w = world(NEWER, &[]);
    let pid = w.d.project_id_by_name("scratch").unwrap();
    let cfg = mason_daemon::landing::load_config(&w.d, pid).expect("the file is not refused");
    assert_eq!(cfg.ignored.len(), 2, "{:?}", cfg.ignored);
    assert!(
        cfg.ignored[0].contains("key_from_a_newer_mason"),
        "{:?}",
        cfg.ignored
    );
    let t = w.task("lands anyway", &[("x/n.txt", "1")]);
    wait_for("the task to land", 120, || w.landed(t));
    assert!(w.on_main("x/n.txt"));
    let alerts = w.d.landing().attention();
    assert!(
        alerts
            .iter()
            .any(|(k, _, text)| k.ends_with(":config-ignored-keys")
                && text.contains("key_from_a_newer_mason")),
        "the owner is told: {alerts:?}"
    );
}
