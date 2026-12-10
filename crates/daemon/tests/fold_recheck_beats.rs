// SPDX-License-Identifier: GPL-3.0-or-later

//! The fold re-check test in a process of its own: the batch promote/beat state it reads is
//! process-wide and keyed by batch id, so other landing tests in the `it` binary clobber it.

mod support;

#[path = "it/fold_recheck_beats.rs"]
mod fold_recheck_beats;
