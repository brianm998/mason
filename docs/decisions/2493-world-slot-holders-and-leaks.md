# 2493: Name world-slot holders and leaks; block forgotten Scratches and foreign kills

Status: accepted (the two rule files under `.mason/rules/` wait for owner approval).

A slot lock file now holds `pid`, `since_ms` and the thread (test) name of its holder. A
`claim` that runs out of patience prints `mason-world-timeout <ms> <test> held by: ...` and,
once per binary, `mason-world-leak <test>` when every slot is held by finished threads of the
same process. The cargo-workspace regex parser turns each leak line into a failed case
`world_slot_leak::<test>`. This makes runs red where they were only slow before; that is
intended. `mason-world-wait` and its subtraction are unchanged.

Rules: `scratch-forget` (block) and `foreign-process-kill` (warn), after bdc577c6d.

Not verified: the rules' regexes are heuristics (a Scratch under another variable name is not
seen); a leak held by a thread of another process is not reported as a leak. Nothing was run
outside MASON's `run_check`.
