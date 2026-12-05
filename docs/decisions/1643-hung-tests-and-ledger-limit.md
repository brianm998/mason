# 1643: a test held to the limit is `hung`, and a ledger re-run shortens it

Status: proposed (task 1675). The wiring waits for the owner (`suites.rs` is protected).

Decision: a test that ran to the per-test limit is reported as `hung: <name>` with the last 20 lines of output. A `~ledger` re-run puts a limit of the suite median times 10 (at least 60 s) on a test that hung on its previous ledger re-run.

Why: six recovery tests cost about 90 minutes per ledger re-run, each waiting out the full limit, and a hang is already known red there.

Consequence: the cause of the six hangs is not found (they pass on GitHub); a recovery session that cannot serve its socket now hands off instead of going quiet.
