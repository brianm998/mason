// SPDX-License-Identifier: GPL-3.0-or-later

//! Every adapter hands the session's contract token to the MCP bridge through the environment
//! (`MASON_CONTRACT_TOKEN`) or an owner-only file, and never in an argument list, which `ps`
//! shows to every user of the machine (task 2379).

#![cfg(unix)]

use mason_adapter_api::contract::{ContractHandle, NoChecks};
use mason_adapter_api::{netguard, SessionSpec, StepKind};
use mason_adapters::claude::{AgentCommand, ClaudeAdapter};
use mason_adapters::{antigravity::AntigravityAdapter, codex::CodexAdapter};
use mason_adapters::{copilot::CopilotAdapter, opencode::OpencodeAdapter};
use std::os::unix::fs::PermissionsExt;

mod common;

const TOKEN: &str = "r42.0123456789abcdef-the-session-token";

fn spec(dir: &std::path::Path) -> (SessionSpec, ContractHandle) {
    let c = ContractHandle::new(StepKind::Explore, Box::new(NoChecks));
    c.set_token(TOKEN.into());
    c.serve(&dir.join("c.sock")).unwrap();
    let mut s = SessionSpec::new(StepKind::Explore, "go", dir);
    s.contract = Some(c.clone());
    // A model endpoint on the loopback, which the netguard accepts in test mode.
    for k in [
        "ANTHROPIC_BASE_URL",
        "OPENAI_BASE_URL",
        "OPENCODE_BASE_URL",
        "COPILOT_PROVIDER_BASE_URL",
        "GOOGLE_GEMINI_BASE_URL",
    ] {
        s.env.push((k.into(), "http://127.0.0.1:9".into()));
    }
    (s, c)
}

fn never_in_argv(cmd: &AgentCommand) {
    for a in &cmd.args {
        assert!(!a.contains(TOKEN), "the token is in an argument: {a}");
    }
    assert!(!cmd.stdin.contains(TOKEN));
}

fn env_has_token(cmd: &AgentCommand) {
    assert!(
        cmd.env
            .iter()
            .any(|(k, v)| k == "MASON_CONTRACT_TOKEN" && v == TOKEN),
        "the agent's environment lacks the token"
    );
}

fn parent() -> Option<Vec<(String, String)>> {
    Some(vec![("PATH".into(), "/usr/bin".into())])
}

#[test]
fn every_adapter_passes_the_token_in_the_environment_and_never_in_argv() {
    netguard::enable_test_mode();
    let d = common::short_tempdir().unwrap();
    let st = d.path().join("state");
    let (spec, c) = spec(d.path());

    let mut a = ClaudeAdapter::new("claude", "mason-mcp", &st);
    a.parent_env = parent();
    let cmd = a.build_command(&spec, None).unwrap();
    never_in_argv(&cmd);
    env_has_token(&cmd);
    // The `mcp.json` the bridge reads holds the token and is the owner's alone.
    let cfg = cmd
        .args
        .iter()
        .find(|a| a.ends_with("mcp.json"))
        .expect("claude is given an mcp.json");
    assert!(std::fs::read_to_string(cfg).unwrap().contains(TOKEN));
    assert_eq!(
        std::fs::metadata(cfg).unwrap().permissions().mode() & 0o077,
        0
    );

    let mut a = CodexAdapter::new("codex", "mason-mcp", &st);
    a.parent_env = parent();
    let cmd = a.build_command(&spec, None).unwrap();
    never_in_argv(&cmd);
    env_has_token(&cmd);
    // The CLI forwards the variable by name from its own environment.
    assert!(cmd.args.iter().any(|a| a.contains("env_vars")
        && a.contains("MASON_CONTRACT_TOKEN")
        && !a.contains(TOKEN)));

    let mut a = OpencodeAdapter::new("opencode", "mason-mcp", &st);
    a.parent_env = parent();
    let cmd = a.build_command(&spec, None).unwrap();
    never_in_argv(&cmd);
    env_has_token(&cmd);
    assert!(cmd
        .env
        .iter()
        .any(|(k, v)| k == "OPENCODE_CONFIG_CONTENT" && v.contains(TOKEN)));

    let mut a = CopilotAdapter::new("copilot", "mason-mcp", &st);
    a.parent_env = parent();
    let cmd = a.build_command(&spec).unwrap();
    never_in_argv(&cmd);
    env_has_token(&cmd);
    assert!(a.mcp_config(&spec).1.contains(TOKEN));

    let mut a = AntigravityAdapter::new("agy", "mason-mcp", &st);
    a.parent_env = parent();
    let cmd = a.build_command(&spec).unwrap();
    never_in_argv(&cmd);
    env_has_token(&cmd);
    assert!(a.mcp_config(&spec).1.contains(TOKEN));
    c.shutdown();
}
