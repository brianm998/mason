# 2272: the daemon derives who is calling

Decision: over loopback, "the owner" is no longer whatever name the caller writes. The loopback
guard derives a `Principal` (`mason_core::access`): a valid run token (`MASON_RUN_TOKEN`,
`r<run>.` + hex HMAC-SHA256 of `"mason-run" || run` under the owner secret, checked in constant
time and only while that run is open in the world) is `Agent`; otherwise the owner secret is
`OwnerLocal`; both together is `Agent`. A LAN device token is `Device` (`lan::guard`). A WebSocket
session's principal is fixed at the upgrade and every command carries it (`ws::run_command_as`).

The guard drops the caller's `x-mason-as` and `x-mason-client`, writes `x-mason-as` from the
principal (`principal::rewrite_identity`) and keeps what the caller wrote as `x-mason-display`
(a note on the intervention record only). So every existing `who_of` / `is_owner` check is now
correct. Body fields `as`, `owner`, `by` are no longer authority. `retry` takes "agent" from the
principal, `caller_of` takes `paired` from it.

`mason_core::access::ROUTES` is the route access table: one row per `(method, route)` of
`api_router` plus `/ws`, each `Read`, `OwnerOnly`, `LocalOnly`, `AgentOk` or `Open`; `authorize`
is called once per entry point (loopback guard, `lan::guard`, `ws::run_command_as`). A route with
no row is refused 403. A unit test reads `http.rs` and fails on a route without a row or a stale
row. `principal::require_local` is the one local-only guard: the `LocalOnly` routes (nodes, pairing,
the editor's op/apply, register, registration reload, onboarding apply, ssh-key) and the `command`
and `build` keys of the override routes; the Project page's `why_not` calls it too.
An agent's `POST /tasks` is filed as `OwnerAgent` (the `[self]` caps count it) and its `explored`
is not honoured.

Agent rows (`AgentOk`): `POST /tasks`, leases and their release, `/stall/event`, `retry` (as the
agent), `/check/explain|run|poll`, `POST /proposals`. Everything else that changes anything is
`OwnerOnly` or `LocalOnly`. `GET /tasks/{id}/session` is `OwnerOnly` now, so S2 only flips its method.

## What this does not do

- A process of the owner's user can still read `<data>/owner.secret`, or another step's
  `MASON_RUN_TOKEN` (`ps -E` shows same-user environments on macOS). Until the sandbox denies
  those reads (R9) this stops an agent acting as the owner by default and by accident, and makes
  the boundary explicit; it is not a wall.
- Only agent sessions started in `jobs.rs` (the step's own session) get a token. Other sessions
  that set `MASON_TASK` (critic, diagnosis, health, repair in `recovery.rs`, owner chats in
  `usersession.rs`) get none and keep using the owner secret: a chat session calls the CLI for
  owner actions on the owner's behalf, and a repair session runs after its run has finished, so a
  token would be refused. Command and suite steps (`step_env_pairs`) get none either: their
  scripts start daemons of their own, which would refuse another daemon's token.
- Recommend that `crates/core/src/access.rs`, `crates/daemon/src/principal.rs` and
  `crates/daemon/src/loopback.rs` join `PROTECTED` ("trust: who may do what").

Not verified: the whole daemon `it` suite and the exit scripts that drive `mason` with `MASON_AS`
as a non-owner (s75, s819 and others) were not all run by me; see the stage note.
