// SPDX-License-Identifier: GPL-3.0-or-later

//! The Codex adapter through the same conformance kit as Claude's, driving a
//! stand-in CLI that prints `codex exec --json` events: directly, under a step
//! host, and picked up again after the controller is gone. Nothing here is the
//! real Codex (see docs/stages/s20.md).

#![cfg(unix)]
// Unix-only: the contract and step-host sockets are AF_UNIX. Windows coverage comes with the
// IPC port.

use mason_adapter_api::conformance::{progress_calls, run_all, valid_plan, Harness, Scenario};
use mason_adapter_api::contract::{ContractHandle, NoChecks};
use mason_adapter_api::{netguard, AgentAdapter, AgentEvent, Outcome, SessionSpec, StepKind};
use mason_adapters::codex::CodexAdapter;
use mason_adapters::hosted::HostLaunch;
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

mod common;

fn fixture(name: &str) -> String {
    format!("{}/fixtures/codex/{name}", env!("CARGO_MANIFEST_DIR"))
}

struct CodexHarness {
    dir: tempfile::TempDir,
    n: AtomicUsize,
    hosted: bool,
}

impl CodexHarness {
    fn new(hosted: bool) -> Self {
        netguard::enable_test_mode();
        CodexHarness {
            dir: common::short_tempdir().unwrap(),
            n: AtomicUsize::new(0),
            hosted,
        }
    }
}

impl Harness for CodexHarness {
    fn adapter(&self, _: Scenario) -> Box<dyn AgentAdapter> {
        let mut a = CodexAdapter::new(
            env!("CARGO_BIN_EXE_fake-codex"),
            env!("CARGO_BIN_EXE_mason-mcp"),
            self.dir.path().join("state"),
        );
        // Its own CLI home: without one the adapter reads the machine's `~/.codex` catalogue,
        // which settles an effort before the stand-in can refuse it.
        a.parent_env = Some(vec![
            ("PATH".into(), std::env::var("PATH").unwrap_or_default()),
            (
                "CODEX_HOME".into(),
                self.dir.path().join("codex-home").display().to_string(),
            ),
        ]);
        if self.hosted {
            a = a.with_host(HostLaunch {
                host_bin: common::step_host_bin(),
                root: self.dir.path().join("h"),
                heartbeat: Duration::from_millis(100),
                linger: Duration::from_secs(30),
            });
        }
        Box::new(a)
    }

    fn prepare(&self, c: &ContractHandle) {
        let n = self.n.fetch_add(1, Ordering::SeqCst);
        c.serve(&self.dir.path().join(format!("c{n}.sock")))
            .unwrap();
    }

    fn spec(&self, s: Scenario) -> SessionSpec {
        let turn = match s {
            Scenario::Accepted => json!([{"call": {"tool": "submit_plan", "args": valid_plan()}}]),
            Scenario::RejectedThenFixed => json!([
                {"call": {"tool": "submit_plan", "args": {"summary": ""}}},
                {"call": {"tool": "submit_plan", "args": valid_plan()}}]),
            Scenario::NoResult => json!([{"say": "I am not sure what to do"}]),
            Scenario::Timeout | Scenario::Hang => json!([{"sleep_ms": 60000}]),
            Scenario::UsageLimit => {
                // The CLI's session file for the fixture's thread says both windows are used.
                let d = self.dir.path().join("codex-home/sessions/2026/12/12");
                std::fs::create_dir_all(&d).unwrap();
                std::fs::write(
                    d.join("rollout-2026-12-12T10-00-00-0199-codex-thread-3.jsonl"),
                    r#"{"timestamp":"2026-12-12T10:00:01.000Z","type":"event_msg","payload":{"type":"token_count","rate_limits":{"primary":{"used_percent":100.0,"window_minutes":300,"resets_at":1797000000},"secondary":{"used_percent":60.0,"window_minutes":10080,"resets_at":1797600000},"rate_limit_reached_type":"primary"}}}"#,
                )
                .unwrap();
                json!([{"replay": fixture("usage_limit.jsonl")}])
            }
            Scenario::ProviderDown => json!([{"replay": fixture("provider_down.jsonl")}]),
            Scenario::Crash => json!([{"stderr": "segfault"}, {"exit": 139}]),
            // Codex declares no plan_reports (no capture of its plan updates), so
            // the Plan scenario only needs a normal accepted run.
            Scenario::Plan => json!([{"call": {"tool": "submit_plan", "args": valid_plan()}}]),
            Scenario::Progress => {
                let [a, b] = progress_calls();
                json!([
                    {"call": {"tool": "report_progress", "args": a}},
                    {"call": {"tool": "report_progress", "args": b}},
                    {"call": {"tool": "submit_plan", "args": valid_plan()}}])
            }
        };
        let n = self.n.load(Ordering::SeqCst);
        let script = self.dir.path().join(format!("script{n}.json"));
        std::fs::write(&script, json!({"turns": [turn]}).to_string()).unwrap();
        let mut spec = SessionSpec::new(StepKind::Explore, "explore this", self.dir.path());
        spec.env = vec![
            ("FAKE_CODEX_SCRIPT".into(), script.display().to_string()),
            ("OPENAI_BASE_URL".into(), "http://127.0.0.1:9".into()),
            (
                "CODEX_HOME".into(),
                self.dir.path().join("codex-home").display().to_string(),
            ),
        ];
        spec.run_key = Some(format!("k{n}"));
        spec
    }
}

#[test]
fn the_codex_adapter_passes_the_conformance_kit_against_the_standin_cli() {
    run_all(&CodexHarness::new(false)).unwrap_or_else(|f| panic!("{}", f.join("\n")));
}

#[test]
fn the_codex_adapter_passes_the_conformance_kit_with_the_cli_under_a_step_host() {
    let h = CodexHarness::new(true);
    run_all(&h).unwrap_or_else(|f| panic!("{}", f.join("\n")));
    let hosts = std::fs::read_dir(h.dir.path().join("h"))
        .expect("hosts were really used")
        .count();
    assert!(hosts >= 8, "one host per scenario, got {hosts} entries");
}

#[test]
fn a_provider_endpoint_off_loopback_is_refused() {
    let h = CodexHarness::new(false);
    let mut spec = h.spec(Scenario::Accepted);
    spec.env = vec![(
        "OPENAI_BASE_URL".into(),
        "https://api.example.com/v1".into(),
    )];
    assert!(h.adapter(Scenario::Accepted).start(spec).is_err());
}

#[test]
fn a_restarted_controller_picks_the_codex_session_up_again() {
    let h = CodexHarness::new(true);
    let script = h.dir.path().join("slow.json");
    std::fs::write(
        &script,
        json!({"turns": [[
            {"say": "working"}, {"sleep_ms": 1200},
            {"call": {"tool": "submit_plan", "args": valid_plan()}}]]})
        .to_string(),
    )
    .unwrap();
    let mut spec = SessionSpec::new(StepKind::Explore, "explore this", h.dir.path());
    spec.env = vec![
        ("FAKE_CODEX_SCRIPT".into(), script.display().to_string()),
        ("OPENAI_BASE_URL".into(), "http://127.0.0.1:9".into()),
    ];
    spec.run_key = Some("restart".into());
    let sock = h.dir.path().join("c.sock");
    let adapter = h.adapter(Scenario::Accepted);

    let c1 = ContractHandle::new(StepKind::Explore, Box::new(NoChecks));
    c1.serve(&sock).unwrap();
    let mut s1 = spec.clone();
    s1.contract = Some(c1.clone());
    s1.accepted = c1.flag();
    drop(adapter.start(s1).unwrap());
    c1.shutdown();
    drop(c1);

    std::thread::sleep(Duration::from_millis(300));
    let c2 = ContractHandle::new(StepKind::Explore, Box::new(NoChecks));
    c2.serve(&sock).unwrap();
    let mut s2 = spec.clone();
    s2.contract = Some(c2.clone());
    s2.accepted = c2.flag();
    let mut again = adapter
        .reattach("restart", s2)
        .unwrap()
        .expect("a session to reattach to");
    let mut saw_text = false;
    let outcome = loop {
        match again.next_event().unwrap() {
            AgentEvent::Text(t) if t == "working" => saw_text = true,
            AgentEvent::Finished(o) => break o,
            _ => {}
        }
    };
    assert!(saw_text, "the journal is replayed from the start");
    assert_eq!(outcome, Outcome::Accepted);
    assert!(c2.flag().is_set());
    assert!(adapter.reattach("never-started", spec).unwrap().is_none());
}

/// Run one scripted explore session at `effort`; the report and the argv log of the stand-in.
fn effort_run(effort: &str, supported: &[&str]) -> (mason_adapters::runner::StepReport, String) {
    use mason_adapters::runner::{RunnerConfig, StepRunner};
    let h = CodexHarness::new(false);
    let adapter = h.adapter(Scenario::Accepted);
    let turn = json!([
        {"supported_efforts": supported},
        {"call": {"tool": "submit_plan", "args": valid_plan()}}
    ]);
    let script = h.dir.path().join("effort.json");
    std::fs::write(&script, json!({"turns": [turn.clone(), turn]}).to_string()).unwrap();
    let c = ContractHandle::new(StepKind::Explore, Box::new(NoChecks));
    c.serve(&h.dir.path().join("e.sock")).unwrap();
    let mut spec = SessionSpec::new(StepKind::Explore, "explore this", h.dir.path());
    spec.effort = Some(effort.into());
    spec.env = vec![
        ("FAKE_CODEX_SCRIPT".into(), script.display().to_string()),
        ("OPENAI_BASE_URL".into(), "http://127.0.0.1:9".into()),
    ];
    spec.run_key = Some("effort".into());
    let r = StepRunner::new(adapter.as_ref(), RunnerConfig::default()).run(spec, &c);
    let argv = std::fs::read_to_string(format!("{}.argv", script.display())).unwrap_or_default();
    (r, argv)
}

#[test]
fn a_session_with_no_named_model_reports_the_one_it_ran() {
    use mason_adapters::runner::{RunnerConfig, StepRunner};
    let h = CodexHarness::new(false);
    let home = h.dir.path().join("codex-home");
    std::fs::create_dir_all(&home).unwrap();
    // The adapter finds the CLI's home, and so the catalogue, in its parent environment.
    let run = |sock: &str| {
        let mut a = CodexAdapter::new(
            env!("CARGO_BIN_EXE_fake-codex"),
            env!("CARGO_BIN_EXE_mason-mcp"),
            h.dir.path().join("state"),
        );
        a.parent_env = Some(vec![
            ("PATH".into(), std::env::var("PATH").unwrap_or_default()),
            ("CODEX_HOME".into(), home.display().to_string()),
        ]);
        let c = ContractHandle::new(StepKind::Explore, Box::new(NoChecks));
        c.serve(&h.dir.path().join(sock)).unwrap();
        let spec = h.spec(Scenario::Accepted);
        assert_eq!(spec.model, None);
        StepRunner::new(&a, RunnerConfig::default()).run(spec, &c)
    };
    // Nothing to tell it from: the model stays unknown.
    assert_eq!(run("u.sock").model, None);
    std::fs::write(
        home.join("models_cache.json"),
        r#"{"models":[{"slug":"gpt-6.3-astra","display_name":"GPT-6.3-Astra","priority":1,"visibility":"list","supported_reasoning_levels":[{"effort":"low"}]}]}"#,
    )
    .unwrap();
    let r = run("m.sock");
    assert_eq!(r.model.as_deref(), Some("gpt-6.3-astra"), "{:?}", r.end);
}

const CURRENT: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

#[test]
fn a_refused_effort_is_retried_once_at_the_nearest_supported_one_and_is_not_a_code_failure() {
    let (r, argv) = effort_run("minimal", &CURRENT);
    assert!(
        matches!(r.end, mason_adapters::runner::StepEnd::Accepted { .. }),
        "{:?}",
        r.end
    );
    assert_eq!(r.effort_retries.len(), 1, "{:?}", r.effort_retries);
    assert_eq!(r.effort_retries[0].0, "minimal");
    assert_eq!(r.effort_retries[0].1, "low");
    let lines: Vec<&str> = argv.lines().collect();
    assert_eq!(lines.len(), 2, "{argv}");
    assert!(lines[0].contains("model_reasoning_effort=\"minimal\""));
    assert!(lines[1].contains("model_reasoning_effort=\"low\""));
}

#[test]
fn a_supported_effort_is_never_retried() {
    let (r, argv) = effort_run("high", &CURRENT);
    assert!(matches!(
        r.end,
        mason_adapters::runner::StepEnd::Accepted { .. }
    ));
    assert!(r.effort_retries.is_empty());
    assert_eq!(argv.lines().count(), 1);
}

#[test]
fn a_second_refusal_is_not_retried_again() {
    // Nothing the scale knows is supported: no nearest effort, so the 400 stays a failure.
    let (r, argv) = effort_run("minimal", &["turbo"]);
    assert!(r.effort_retries.is_empty());
    assert!(matches!(
        r.end,
        mason_adapters::runner::StepEnd::Failed(mason_adapters::runner::FailReason::Crash { .. })
    ));
    assert_eq!(argv.lines().count(), 1);
}
