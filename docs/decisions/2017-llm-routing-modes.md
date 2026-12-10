# 2017: LLM routing modes

Context: accounts were used strictly in priority order, so the preferred account took every
task until it was full.

Decision: `[llm] routing` / `llm_routing` / `mason llm routing` pick one of four modes; default
`preferred-always` changes nothing. A window presses on an account only when its projected
run-out (task 2186) comes before its reset. The shifting modes send a share of new tasks to the
next accounts, rising linearly from `critical_at` (`preferred-normally`) or `warn_at`
(`preferred`) to the limit; the share is applied by counting the last 20 starts, no randomness.
Accounts that cost nothing extra come before ones that do in the three non-default modes.
`balanced` takes the account with the lowest load: its worst used fraction, a window that
resets before it fills counting half (my choice for "adjusted by time to reset").

Why: spreads work before a limit holds an account, never adds charges under fiscal restraint.

Consequence: an account with no usage trend never presses, so its high-but-flat window does not
shift work. The extra-billing alert is raised through `notices::alerts`, not `attention.rs`.
