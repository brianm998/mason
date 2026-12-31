// SPDX-License-Identifier: GPL-3.0-or-later

//! Pipeline definitions: the typed, versioned graph in `.mason/mason.toml`
//! (Part 5), and everything that can be said about one without running it.
//!
//! * [`parse`] reads it (every mistake is reported, with the key it is about),
//!   and [`edit`] writes it with `toml_edit` so comments and ordering survive.
//! * [`validate`] checks the rules: every path reaches a terminal state, every
//!   loop has a bound, fan-out and joins behave, every reference exists.
//! * [`layers`] merges the five configuration layers, remembering where each
//!   value came from.
//! * [`editor`] is the graphical editor's engine: operations, refusal, layout.
//! * [`dryrun`] walks scripted tasks through a graph, through the real reducer,
//!   with no model and no network.
//! * [`clarity`] and [`filing`] decide whether a task may skip exploring.

pub mod builtin;
pub mod clarity;
pub mod code_tiers;
pub mod definition_change;
pub mod dryrun;
pub mod edit;
pub mod editor;
pub mod filing;
pub mod graph;
pub mod layers;
pub mod model;
pub mod parse;
mod testing_parse;
pub mod tiers;
pub mod validate;
mod watch;

pub use model::{
    AgentProfile, AgentRun, AgentScripts, Definition, Join, Problem, RepeatMode, Step, StepType,
};
pub use parse::{parse, parse_with, Plugins};
/// Every key a `[suite.*]` table accepts (the unused-keys test reads it).
pub use testing_parse::SUITE_KEYS;
pub use validate::{validate, Capabilities};
