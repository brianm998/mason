<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 1988: a per-task LLM budget holds a looping task for the owner

Decision: each task has a provider-neutral budget (sessions, fresh tokens, total tokens, from
`[task_budget]` in `daemon.toml`; defaults 50, 5M, 120M, chosen from 21 days of usage with
margin over the highest legitimate task). At a limit no session starts and the owner decides:
double the limit or cancel. A running session is never killed. The owner asked for this on
2026-12-09 after #2154 used two accounts' 5-hour windows; it is a budget, so it is owner-approved.
