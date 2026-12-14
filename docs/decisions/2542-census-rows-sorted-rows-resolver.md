<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2542: census rows merge with a known resolver

Status: accepted

A known resolver (`sorted_rows`) merges `census.tsv` instead of regenerating it with
`exit-census.py` at merge time: it needs no Python at the fold, is pure, and keeps a regenerated
row (the task's) when both sides touch one key. Deferral is bounded by `[resolve] max_deferrals`
because a task waiting behind a new conflicting mate every batch never lands. Both change how
work is merged (`.mason/landing.toml`, `crates/landing`, `landing.rs` are protected): owner approval.
