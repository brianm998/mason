# Codex fixtures

SYNTHETIC: `plain.jsonl`, `provider_down.jsonl`, `tool_run.jsonl`, `usage_limit.jsonl`. Written from the documented shape of `codex exec --json` events; none was captured from the real CLI (Codex was not installed). Treat as unverified until a live capture replaces them (docs/stages/s20.md).

REAL: `real_approval_refused.jsonl`, captured by `mason provider test --record` with codex-cli 0.175.0 on a ChatGPT Plus login, before the adapter set `mcp_servers.mason.default_tools_approval_mode = "approve"`. Three turns; every `submit_plan` call fails with "MCP tool call requires approval, but approval policy is never".

REAL: `real_explore.jsonl`, the same test after that fix (codex-cli 0.175.0, ChatGPT Plus): one turn, `submit_plan` accepted.

REAL (sanitized): `real_session_rollout.jsonl` is a session file `$CODEX_HOME/sessions/YYYY/MM/DD/rollout-<timestamp>-<thread_id>.jsonl` reduced to its `token_count` event (codex-cli 0.175.0, ChatGPT Plus, captured 2026-12-12); `real_session_stream.jsonl` is a stream whose `thread.started` names the same thread. Decision 2378.
