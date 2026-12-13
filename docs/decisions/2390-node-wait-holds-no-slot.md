# 2390: A run waiting for a node holds no slot of this Mac

Status: accepted (owner approval needed for the sched.rs part).

On 2026-12-12 a test step held `gradle 1/1` for hours while it waited for a node with a
toolchain none had. `with_units` removed only `compile`, `test-suite` and `test-small` when a
run was placed off this machine, so any other declared slot stayed held. It now keeps only
`llm:`, `device:`, node and runner-pool names: a slot guarding work on this Mac is not taken
for work that runs elsewhere. No limit changes.

A suite that waits with no node having what it needs (the node wait loop is reached only by
runs with no GitHub route) raises a needs-you alert, true while the wait lasts. The step is not
failed: a node that reports the toolchain ends the wait, the alert goes and the run starts.
`mason resources` and wait sentences mark a holder that only waits for a node.
