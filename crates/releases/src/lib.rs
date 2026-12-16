// SPDX-License-Identifier: GPL-3.0-or-later

//! `.mason/release.toml`: how a project releases (the releases series, docs/releases.md).
//!
//! This crate has no I/O: it turns the text of the file into typed values, or into a list
//! of problems that each name a line and a field. The daemon reads the text from the base
//! commit, as it does `landing.toml`. Nothing about a project's tags, version files, build
//! numbers or workflows is known here; it all comes from the file.
//!
//! There is no publish option anywhere in the file. Destinations are private only, and
//! `parse` refuses anything that would make a build public.

pub mod accounting;
pub mod announce;
pub mod assets;
pub mod config;
pub mod downloads;
pub mod drafts;
pub mod edit;
pub mod failure;
pub mod history;
pub mod notes;
pub mod pattern;
pub mod rehearsal;
pub mod release_run;
pub mod secrets;
pub mod tags;
pub mod version;
pub mod view;
pub mod visibility;
pub mod write;

pub use config::{
    parse, validate, Assets, BranchModel, Build, BuildSource, Config, Destination, DraftsConfig,
    ExitMeaning, FileRule, FixConfig, Github, NotesStyle, PlayTrack, Problem, Provider,
    ScheduleConfig, Scheme, Scope, Script, Secret, SecretScope, Train, VersionConfig, Workflow,
};
pub use downloads::{classify_tag, platform_of, Platform, PlatformRule, ReleaseClass};
pub use history::{plan, Entry, Facts, Plan, Record, Refusal, Rule, Verdict};
pub use version::Version;
