# 1602: the ledger reads failures, not a failing test's captured output

Decision: result lines inside a libtest `---- name stdout ----` block are the test's output, not
results. The regex parser and `failing_tests` skip them, and the ledger drops repeated names before
grouping and titling. A ledger task from a GitHub run names the run so the agent can `fetch_ci` it
(decision 1450).

Why: a fake `test a::b ... FAILED` echoed by a test became four failures of one phantom test.

Trust: verdict logic (`crates/testing/**`, `suites.rs`, `red_base.rs`, `basecheck.rs`) waits for the
owner. Not verified: the live GitHub path; any ledger row for `a::b` (owner decides on removal).
