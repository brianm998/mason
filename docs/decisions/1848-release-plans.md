# 1848: release plans

Status: accepted (#1700).

A plan holds a train's member tasks, an optional version, an action (`start` or `ask`) and an optional CI-override reason. Its progress is derived from the tasks' states, never stored.

Plans are event-sourced (`ReleasePlan*` events, `World::plans`) rather than a store table: they are small, rebuilt by replay, and no projection or migration is needed.

The progress call sits next to `suites::after_landing` in `jobs.rs`, and a 5-second loop covers members that are cancelled, fail or are deferred; `suites.rs` and `attention.rs` (protected) are not touched. Plan cards are landing alerts, not decision cards, because a decision card needs a task.

A build is started only through `releases::commands::start`, with the same gates. A refusal becomes a card. `ReleasePlanStarting` is written first, under one mutex, so a plan starts at most one build.

One open plan per (project, train). Members that are cancelled, fail or are deferred raise one card each: drop it, wait, or build without it ("build" drops the members that have not landed and starts).

Not verified: a real provider build from a plan; the production CI judgement (still unknown, so the owner gives `--ci-override`).
