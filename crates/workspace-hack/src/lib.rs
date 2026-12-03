// SPDX-License-Identifier: GPL-3.0-or-later
//! Holds no code. Its dependencies list the union of the features that the workspace asks of
//! shared crates, so `cargo test -p a` and `cargo test -p b` resolve the same features and share
//! one build (decision 1568). Regenerate the list with `scripts/lib/workspace-hack.py`.
