# 2025: the daemon decides a task's health badge

Context: whether a running task is stuck was shown in pieces (the amber "no output for" line, `TaskRow.slow`, the wait sentence, the repeated-red detection, the per-task budget hold), each on a different page, and a graph card showed none.

Decision: one pure function, `mason_core::task_badge::badge`, decides a single badge per task from inputs the daemon gathers (`crates/daemon/src/task_badge.rs`). Kinds in order: `needs_you`, `circling` (level `act`), `quiet`, `waiting_long`, `slow` (`warn`), `held` (`info`). All that fire are kept; the first is shown and the rest are in `also`. A deliberate hold (owner pause, project pause, a gate such as heat shed, a resource whose limit is 0) hides `quiet` and `waiting_long`. `TaskRow.badge` and `GraphNode.badge` carry it; the clients draw it and decide nothing.

Wait history: when a scheduler wait for a resource ends, `wait_history` (a new store table) records how long it lasted. The usual wait is the high end of the middle half, none under five samples; a wait is long past three times that and at least ten minutes. Gate waits are not recorded.

Why: one verdict made once cannot disagree between the two clients, and time alone can raise it, so the view tick re-evaluates every 30 s.

Consequence: a row costs a few extra reads for a running task (progress record, wait, circling, token sum). A migration step was appended. `clients/features.toml` has a `task-health-badge` feature at "todo" in all four clients; that needs the owner's approval, as it is a protected file.
