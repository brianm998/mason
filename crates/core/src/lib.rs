// SPDX-License-Identifier: GPL-3.0-or-later

//! Domain types and the vocabulary of the pure state machine (no IO).
//!
//! Nothing in this crate reads the clock, touches the filesystem or the
//! network. Time arrives inside events as a [`Timestamp`].

pub mod access;
pub mod buildcount;
pub mod checks;
pub mod ci_schedule;
pub mod ci_stuck;
pub mod ci_watch;
pub mod crash;
pub mod deps;
mod entities;
mod event;
pub mod failure_cause;
pub mod full_causes;
pub mod full_test;
pub mod health;
mod ids;
pub mod intake;
pub mod introspect;
pub mod landing_eta;
pub mod landing_step;
pub mod local_time;
pub mod notify;
pub mod owner_action;
pub mod pair_request;
pub mod plan;
pub mod progress;
pub mod progress_text;
pub mod project_health;
pub mod proposal;
pub mod red_base;
pub mod redact;
pub mod release;
pub mod release_auto;
pub mod release_night;
pub mod reset_text;
pub mod restart;
pub mod rolling;
mod task;
pub mod task_badge;
pub mod task_graph;
pub mod test_groups;
pub mod testing_level;
pub mod usage_text;

pub use entities::*;
pub use event::*;
pub use ids::*;
pub use plan::*;
pub use release::*;
pub use task::*;
