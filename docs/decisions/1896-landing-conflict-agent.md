# 1896: resolve landing conflicts in a short session, gated like any resolver

Conflicts cost a full develop round. A light-tier, 20-minute session edits the conflicted files
instead; the existing marker check and dropped-line audit decide whether its result stands, and
any failure falls back to today's path. It is a trait in the landing crate (the daemon supplies
the session) so tests use a scripted agent. Off unless `agent_resolver = true`; MASON turns it
on. Trust files touched: `crates/landing/**`, `crates/daemon/src/landing.rs`, `.mason/landing.toml`
(owner approval needed). Outcomes go to `conflict-resolver-runs.jsonl`.
