# 2886: validate the merged definition at landing

Status: accepted (task 3099).

Decision: the landing job parses and validates `.mason/mason.toml` from the assembled batch tree with the same function the reload uses, before any suite runs, in every project and whatever the lint or testing state. An invalid merge parks the tasks whose branches touch the file. A task's own invalid definition is sent back at submit.

Why: each branch parsed alone, so no per-branch check could see the merge; the landing lint tier checks code, not `.mason/`. A refusal after the push only reports, and the daemon runs the older definition meanwhile.

Alternatives: validating inside `lint_checks` was rejected because the lint tier is optional and its red path fixes before it blames; a separate early gate blames by the file's diff and needs no ladder.

Consequence: the startup fallback is labelled "last good project definition", not "built-in".
