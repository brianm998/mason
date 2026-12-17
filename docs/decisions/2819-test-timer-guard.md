# 2819: test worlds may not keep production timers silently

Status: accepted (task #2890, testing audit 2026-12-14 item F2d).

Decision: the daemon `it` binary has a test that compares a test world's config with the
production config and requires a reason for every timer of 5 s or more left at its production
value, a test that requires every `DaemonConfig` timer field to be classified, and a test that
requires a reason for every test file with a landing window over 5 s.

Why: waits of 5-60 s per test came from production values leaking into test worlds.

Consequence: a new timer field fails `every_daemon_timer_field_is_classified` until it is added
to `TIMERS` and either lowered in `Scratch::config` or listed with a reason. The lists were not
all verified against a run of every test (see docs/stages/s3066.md).
