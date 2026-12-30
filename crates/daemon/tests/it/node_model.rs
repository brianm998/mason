// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 1636: a `claude` account that names a node instead of an endpoint is resolved through the
//! coordinator's node list. A node that is not paired holds the account as an outage (the task
//! waits, and the hold's words say why); and the node's model section is read from daemon.toml.

use crate::support::*;

fn node_account(s: &Scratch) {
    std::fs::write(
        s.config_dir.join("providers.toml"),
        "[provider.hosted]\nadapter = \"claude\"\nbilling = \"free\"\nnode = \"studio\"\nco_author = \"Qwen3-Coder <noreply@qwen.ai>\"\n",
    )
    .unwrap();
    std::fs::write(
        s.config_dir.join("daemon.toml"),
        "[nodes.studio.llm]\nserver = \"ollama\"\nport = 11434\nmodel = \"qwen3-coder:30b\"\n\
         memory_gb = 19\njobs_while_loaded = 1\n",
    )
    .unwrap();
    s.write_project("scratch", "test -f hello.txt", "account = \"hosted\"");
}

#[test]
fn an_account_on_a_node_that_is_not_paired_waits_as_an_outage() {
    let s = Scratch::new("test -f hello.txt", happy_script());
    node_account(&s);
    let d = s.start();
    let t = file_task(&d, "Wait for the node's model");
    wait_for("an outage hold on the node-hosted account", 60, || {
        mason_daemon::holds::hold_of(&d, "hosted")
            .is_some_and(|h| h.kind == "outage" && h.why.contains("not paired"))
    });
    assert_ne!(
        d.world().unwrap().tasks[&t].state,
        mason_core::State::Landed
    );
}
