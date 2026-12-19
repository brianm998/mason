// SPDX-License-Identifier: GPL-3.0-or-later

//! #3280: a landing conflict resolution touching a protected path is judged by the trust
//! reviewer and, when it approves, never reaches the owner. The reviewer's reply is scripted
//! ([`trustreview::script`]); state is polled, never timed.

use crate::support;
use mason_core::*;
use mason_daemon::trustreview;
use serde_json::json;
use std::path::PathBuf;
use support::lw::*;
use support::*;

const GATE: &str = "crates/testing/src/verdict.rs";
const RESOLVE: &str =
    "#!/bin/sh\nfor f in $MASON_CONFLICT_FILES; do printf 'merged\\n' > \"$f\"; done\n";

/// Leaves a reviewer that never answers when dropped, before the world stops.
struct Scripted(PathBuf);

impl Drop for Scripted {
    fn drop(&mut self) {
        trustreview::script(&self.0, Some(Box::new(|_| None)));
    }
}

#[test]
fn a_conflict_resolution_review_reaches_a_verdict_and_approves_the_hold() {
    let w = world_with(
        "window = \"20m\"\nmax_size = 2\nresolver = \"sh resolve.sh\"\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n",
        &|_| "[self]\nholds = \"owner\"\n".to_string(),
        &[
            ("checks.sh", CHECKS),
            ("resolve.sh", RESOLVE),
            (GATE, "base\n"),
        ],
    );
    let dir = w.d.cfg.config_dir.clone();
    trustreview::script(
        &dir,
        Some(Box::new(|_| {
            Some(json!({
                "verdict": "approve",
                "summary": "a plain merge",
                "concerns": [],
                "recommendation": "approve",
            }))
        })),
    );
    let _s = Scripted(dir);
    let one = w.task("one", &[(GATE, "from one\n")]);
    let two = w.task("two", &[(GATE, "from two\n")]);
    wait_for("both tasks to land", 300, || w.landed(one) && w.landed(two));
    let h = w.d.store.hold(two.0).unwrap();
    assert!(
        h.as_ref().is_none_or(|h| h
            .approved_by
            .as_deref()
            .is_some_and(|b| b.starts_with("reviewer:"))),
        "{h:?}"
    );
    let key = format!("self-hold:{}", two.0);
    assert!(
        !w.d.landing()
            .attention()
            .iter()
            .any(|a| a.0.ends_with(&format!(":{key}"))),
        "no owner card"
    );
}
