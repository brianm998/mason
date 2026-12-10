# 2027: Projects may list more than one agent adapter

Status: accepted (owner answered the guard-hook question on 2026-12-10); task 2195.

## Decision

`agents = ["claude", "codex"]` in a project file lists the adapters its steps may run on. A lone `provider = "x"` stays valid and means a list of one. The first entry is the project's **preferred adapter**; `AgentCfg.provider` is that entry. `Request.adapters` carries the set and `structural_skip` accepts an account on any listed adapter (the single-agent skip text is unchanged).

Config load refuses: an unknown or repeated adapter, an empty list, `provider` that disagrees with the first entry, `account` (a pin) together with a list of two or more, a listed adapter that has no account in providers.toml (or in the project's `accounts`), and any non-preferred adapter without MASON's command guard hook unless the project holds `agents_ack = ["<adapter>-without-guard-hook"]` (owner's choice: Codex has `guard_hook: false`, a Claude step runs under the hook, a Codex step only under the codex sandbox).

## What differs per adapter for a step

A step's account is chosen once per task and the task keeps it (the resume rule), so a task never changes adapter. `Ctx::provider()` is the chosen account's adapter, and the step uses it for: the adapter built (so each adapter's own binary key `claude_bin`, `codex_bin`, ..., MCP setup, prompt files, read-only and resume support), the tier-to-model/effort mapping (`tiermap::effective` for that provider), the endpoint variable of an account, the claude-only telemetry, and the capability-driven prompt blocks. The project's `ladder` and `escalate_model` name the preferred adapter's models, so a step on another adapter uses neither. Not handled: a model named outright in a step or project (`model`, a step's `model`) applies to whichever adapter runs, so name such a model only in a project whose adapters share it.

Which steps may choose again: none today. The choice is recorded per task, so every step, including later fresh sessions, stays on the first account. A per-step adapter preference (develop on claude, review on codex) would need the choice moved to fresh-session steps; it is not small (the account is billed, held and counted per task) and is left for a follow-up.

## Usage figures (gap 1)

`AccountState.no_usage` is set from the adapter's usage model (no windows). Outside `preferred-always` such an account is never chosen by pressure: it is used only when every account that reports figures is skipped, full, held or past its mode threshold. The skip text says "no usage figures, so it takes only overflow". If every usable account has none, the normal order applies. Whether the installed codex-cli (an npm wrapper at `/usr/local/bin/codex` around a native binary) exposes its rate-limit status was not explored beyond finding it; no capture with `mason provider test --record` was made and no probe is built on guesswork (decision 1627). A follow-up would read the capture's rate-limit event into `limit_snapshot`/`usage_model` in `crates/adapters/src/codex.rs`.

## Protections (gap 2)

`mason project show NAME` (new, read locally) and `mason doctor` print one line per adapter with its protections: command guard hook or not (and the acknowledgement), read-only mode, OS sandbox, egress allowlist.

## Steps outside the task flow (gap 3)

All of them read `p.agent().provider`, which is now the preferred adapter, and they stay on it: `review.rs` (both sites), `diagnose.rs`, `conflictagent.rs`, `releases/notes.rs`, `usersession.rs` (no chosen account), `jobs.rs` (the bare capabilities site now reads `Ctx::provider()` because it is a task step). `usersession.rs` where the owner chose an account already takes that account's adapter. None is routed through the proxy: they have no task flow to hold the choice, and the preferred adapter's account is what they used before.

## Not verified

No compile, test or real Codex session ran in the authoring session.
