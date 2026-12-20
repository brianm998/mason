# 3138: a run pays the debts of its range

Decision: a green run, or one red only on known-red ledger tests with a fix task, pays every
open debt whose owed suites it covers and whose task is in the run's commit history. Why: the
full test has not been green for a week, so 1,000+ debts stayed open though later runs had
proven their suites. Owner approved in the 2026-12-19 landing review (protected path
`crates/daemon/src/suites/**`).
