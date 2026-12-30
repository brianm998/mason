// SPDX-License-Identifier: GPL-3.0-or-later

//! Built-in adapters and the step runner.

pub mod antigravity;
pub mod bench;
pub mod ci_infra;
pub mod claude;
pub mod codex;
pub mod copilot;
pub mod devices;
pub mod egress;
pub mod fake;
pub mod fakehost;
pub mod generic;
pub mod github;
pub mod github_release;
pub mod hosted;
mod instructions;
pub mod jenkins;
pub mod opencode;
pub mod plain;
pub mod release_script;
pub mod runner;
pub mod runref;
pub mod sandbox;
pub mod scrub;
pub mod sentry;
pub mod skills;
pub mod smoke;
pub mod standin;
pub mod tool_error;
mod workflow_names;

use mason_adapter_api::credit::{instruction, Signing};

/// May this session write to the tree, and so commit?
fn may_commit(spec: &mason_adapter_api::SessionSpec) -> bool {
    match spec.access {
        Some(a) => a != mason_adapter_api::Access::ReadOnly,
        None => !spec.step.read_only(),
    }
}

/// The sentence about its commits that a session gets, when its account names a credit.
fn commit_note(signing: &Signing, spec: &mason_adapter_api::SessionSpec) -> Option<String> {
    match signing {
        Signing::As(c) if may_commit(spec) => Some(instruction(c)),
        _ => None,
    }
}

/// What leads the prompt of a CLI with no system-prompt flag: the contract's preamble, then
/// the commit instruction.
fn prompt_lead(signing: &Signing, spec: &mason_adapter_api::SessionSpec) -> String {
    let mut lead = mason_adapter_api::contract::preamble(spec.step);
    if let Some(n) = commit_note(signing, spec) {
        lead = format!("{lead}\n\n{n}");
    }
    lead
}
