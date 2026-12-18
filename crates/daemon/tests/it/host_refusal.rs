// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 2550: a Codex step whose commands the CLI refused for a reason of the host ends as an
//! environment failure, whatever the agent asked afterwards. The fake codex writes the refusal
//! on stderr, then calls `ask` and `request_exploration`. Nothing here asserts a duration.

use crate::support::*;
use mason_core::*;
use serde_json::json;

#[test]
fn a_symlink_refusal_outranks_an_ask_and_an_exploration_request() {
    let ask = json!({"call": {"tool": "ask", "args": {
        "ask": "Restart with the resolved path?",
        "why": "Every command was refused.",
        "options": [{"label": "Restart", "recommended": true}, {"label": "Stop"}],
        "evidence": ["exec_command failed"],
        "key": "refused"
    }}});
    let explore =
        json!({"call": {"tool": "request_exploration", "args": {"reason": "no command runs"}}});
    let refusal = json!({"stderr": "ERROR codex_core::tools::router: error=exec_command failed: writable root /a/b contains symlink component /a; symlinked writable roots are not supported"});
    let s = Scratch::new(
        "true",
        json!({"steps": {"develop": [[refusal, ask, explore]]}}),
    );
    s.write_project(
        "scratch",
        "true",
        &format!(
            "provider = \"codex\"\nagents = [\"codex\"]\ncodex_bin = \"{}\"\nauto_retry = false\n[triage]\nanswer = true\n",
            bin("mason-adapters", "fake-codex").display()
        ),
    );
    // The project names the codex adapter, so an account must use it.
    std::fs::write(
        s.config_dir.join("providers.toml"),
        "[provider.claude]\nadapter = \"claude\"\nbilling = \"subscription\"\n\n\
         [provider.codex]\nadapter = \"codex\"\nbilling = \"subscription\"\n",
    )
    .unwrap();
    // The fake codex reads its own script variable (write_project already made the table).
    let path = s.config_dir.join("projects/scratch.toml");
    let toml = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        &path,
        format!("{toml}FAKE_CODEX_SCRIPT = \"{}\"\n", s.script.display()),
    )
    .unwrap();
    let d = s.start();
    let t = file_task_as(
        &d,
        "Refused",
        "Do the thing.",
        true,
        TrustSource::Owner,
        false,
    );
    wait_state(&d, t, State::Failed, 90);
    let task = task_of(&d, t);
    let reason = task.failure.clone().unwrap_or_default();
    assert!(reason.starts_with("environment problem"), "{reason}");
    assert!(
        reason.contains("symlinked writable roots are not supported"),
        "{reason}"
    );
    assert!(reason.contains("no symlink component"), "{reason}");
    assert_eq!(task.explore_returns, 0);
    assert!(d.store.triage_of(t.0).unwrap().is_empty());
}
