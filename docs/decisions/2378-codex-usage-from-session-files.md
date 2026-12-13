# 2378: Codex usage windows come from the CLI's session files

Status: accepted (task 2578). Replaces decision 1627's "no usage windows".

Decision: the Codex adapter declares `seven_day` ("Weekly") and `five_hour` ("5-hour") windows for a subscription account and reports them from the CLI's session files, `$CODEX_HOME/sessions/YYYY/MM/DD/rollout-<timestamp>-<thread_id>.jsonl` (default `~/.codex`). `codex exec --json` carries no rate-limit data; every turn of the session file has a `token_count` event with `rate_limits`. At each `turn.completed` the adapter reads the last such event of the stream's thread and emits a usage snapshot; windows are mapped by `window_minutes` (300, 10080, else `w<minutes>`), not by slot. `probe_usage` returns the newest session file's last reading with its own `observed_at`. Files are read only; the CLI is not run. A missing or unreadable file emits nothing.

Why: balanced routing could not weigh the Codex account (no windows, so overflow only). A real capture exists now (codex-cli 0.175.0, ChatGPT Plus, 2026-12-12).

Risk: the session files are the CLI's local format, not a documented interface; a CLI update may change them, which would make the reading silently absent (routing falls back to overflow-only behaviour, as before).
