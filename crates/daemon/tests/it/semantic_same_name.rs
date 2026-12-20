// SPDX-License-Identifier: GPL-3.0-or-later

//! A task that changes one struct is not refused for a site that builds another struct of the
//! same name (#3330): `project_health::Facts` against `introspect::Facts`.

use crate::support;
use mason_core::State;
use support::lw::*;
use support::*;

const HEALTH: &str = "pub struct Facts {\n    pub project: String,\n}\n";
const HEALTH_NEW: &str =
    "pub struct Facts {\n    pub project: String,\n    pub base_ref: String,\n}\n";
const INTROSPECT: &str = "use mason_core::introspect::*;\nuse mason_core::*;\n\nfn facts() -> Facts {\n    Facts {\n        landing_ready: true,\n        landing_idle_ms: 0,\n    }\n}\n";

#[test]
fn a_task_changing_one_facts_is_not_refused_for_a_site_building_another() {
    let w = world(
        "window = \"3s\"\n",
        &[
            ("crates/core/src/project_health.rs", HEALTH),
            ("crates/daemon/src/introspect.rs", INTROSPECT),
        ],
    );
    let t = w.task(
        "adds a field to Facts",
        &[("crates/core/src/project_health.rs", HEALTH_NEW)],
    );
    wait_state(&w.d, t, State::Landed, 120);
    assert!(w.sent_back(t).is_none(), "{:?}", w.sent_back(t));
}
