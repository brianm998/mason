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
pub mod tool_error;
mod workflow_names;
