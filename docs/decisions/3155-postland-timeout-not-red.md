# 3155: a timed-out post-land suite is not a red on the base

Status: accepted (owner approved fixing #3388 on 2026-12-20).

A suite that only ran out of time proves nothing about the landing, as the landing rule already
says for exit scripts. Treating it as red held 21 tasks and asked to revert a good landing.
Decision: such a run files nothing and holds nothing; a real red names only the real red suites;
every hold carries the base-red trailer so the lift can clear it; the owner can lift a hold by
command. `landing.rs` is protected; the owner approved the edit.
