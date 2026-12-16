<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2745: choose the largest conflict-free batch

Decision: batch selection builds the conflict graph of the first task's lane and takes a large
independent set holding the first task (greedy by fewest conflicts, one swap pass), not the
rank-order greedy pick. An exact search is not needed. A task passed over 3 times goes first,
so nothing starves. `crates/landing/src/plan.rs` is protected: owner approval needed.
