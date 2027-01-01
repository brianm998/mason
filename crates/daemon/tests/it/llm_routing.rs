// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 2192: the routing mode. The default is `preferred-always`, a set is recorded as an owner
//! intervention and kept across restarts, and a project's `llm_routing` beats the daemon's.
//! No network, nothing timed.

use crate::support::*;
use mason_daemon::proxy::Routing;
use mason_store::AccountHold;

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

#[test]
fn a_local_model_account_takes_only_what_the_hosted_accounts_cannot() {
    let s = Scratch::new("test -f hello.txt", unique_script());
    // The local account is on the preferred adapter, so the walk reaches it before codex.
    std::fs::write(
        s.config_dir.join("providers.toml"),
        "[provider.claude]\nadapter = \"claude\"\nbilling = \"subscription\"\npriority = 1\n\
         [provider.codex]\nadapter = \"codex\"\nbilling = \"subscription\"\npriority = 2\n\
         [provider.local]\nadapter = \"claude\"\nbilling = \"free\"\nserver = \"ollama\"\n\
         endpoint = \"http://127.0.0.1:1\"\nmodel = \"m\"\nco_author = \"M <noreply@example.com>\"\n\
         priority = 9\n",
    )
    .unwrap();
    // The stand-in keeps codex startable whether or not the machine has one installed.
    // `codex_bin` is set: with no `codex` on PATH the daemon leaves that adapter out.
    // Unnamed, `codex` is looked up on this process's PATH, which other tests change: a machine
    // without one then routes past the codex account.
    s.write_project(
        "scratch",
        "test -f hello.txt",
        &format!(
            "codex_bin = \"{}\"\nagents = [\"claude\", \"codex\"]\n\
             agents_ack = [\"codex-without-guard-hook\"]\nllm_routing = \"preferred-normally\"",
            bin("mason-adapters", "fake-codex").display()
        ),
    );
    let d = s.start();
    let hold = |account: &str| {
        d.store
            .put_account_hold(AccountHold {
                account: account.into(),
                kind: "limit".into(),
                why: "usage limit".into(),
                since_ms: 0,
                until_ms: Some(u64::MAX / 2),
                backoff_ms: 0,
                probe_ms: u64::MAX / 2,
                by: "test".into(),
            })
            .unwrap();
    };
    // No task is admitted while the choices are read.
    d.with_admission_held(|| {
        let t = file_task(&d, "routed past the local model");
        let choose = || {
            let w = d.world().unwrap();
            d.proxy_choice(&w, &w.tasks[&t])
        };
        hold("claude");
        assert_eq!(choose().account(), Some("codex"));
        hold("codex");
        assert_eq!(choose().account(), Some("local"));
    });
}
