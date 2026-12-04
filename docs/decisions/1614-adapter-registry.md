# 1614: one registry of agent adapters

Status: accepted (task 1630).

Decision: `Provider` becomes a newtype over a registered name, with `Claude` and `Codex` kept as associated constants so existing code and tests read the same. Everything adapter-specific lives in one `AdapterDesc` in `ADAPTERS`. The constructor takes a `Build` struct, so the daemon (with step host, sandbox, egress) and `mason prompts` (none of them) share it.

Why not an enum with more variants: each new adapter would again edit every match, and the batch's adapter tasks would conflict.

Consequence: the doctor still does not probe login; each entry gives a note saying what a logged-out step does.
