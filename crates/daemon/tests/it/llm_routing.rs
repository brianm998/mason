// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 2192: the routing mode. The default is `preferred-always`, a set is recorded as an owner
//! intervention and kept across restarts, and a project's `llm_routing` beats the daemon's.
//! No network, nothing timed.

use crate::support::*;
use mason_daemon::proxy::Routing;

const PROVIDERS: &str =
    "[provider.a]\nadapter = \"claude\"\nbilling = \"subscription\"\nsessions = 1\npriority = 1\n\
     [provider.b]\nadapter = \"claude\"\nbilling = \"subscription\"\nsessions = 1\npriority = 2\n";

fn scratch(extra: &str) -> Scratch {
    let s = Scratch::new("test -f hello.txt", unique_script());
    std::fs::write(s.config_dir.join("providers.toml"), PROVIDERS).unwrap();
    s.write_project("scratch", "test -f hello.txt", extra);
    s
}

#[test]
fn the_default_is_preferred_always_and_every_mode_sets_and_reads_back() {
    let s = scratch("");
    let d = s.start();
    assert_eq!(d.llm_routing(), Routing::PreferredAlways);
    for mode in Routing::ALL {
        mason_daemon::llmpolicy::set_routing(&d, "owner", mode).unwrap();
        assert_eq!(d.llm_routing(), mode);
        let kept = std::fs::read_to_string(s.data_dir.join("llm-routing")).unwrap();
        assert_eq!(kept.trim(), mode.name());
    }
    let rows = d.store.interventions(0).unwrap();
    let r = rows
        .iter()
        .rfind(|r| r.kind == "llm_routing")
        .expect("recorded");
    assert_eq!((r.detail.as_str(), r.who.as_str()), ("balanced", "owner"));
}

#[test]
fn a_project_override_beats_the_daemon_mode() {
    let s = scratch("llm_routing = \"preferred\"");
    let d = s.start();
    let t = file_task(&d, "routed");
    let project = d.world().unwrap().tasks[&t].project;
    assert_eq!(d.llm_routing(), Routing::PreferredAlways);
    assert_eq!(d.llm_routing_for(project), Routing::Preferred);
}
