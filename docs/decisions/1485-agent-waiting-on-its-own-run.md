# 1485: an agent waiting on its own `mason run` is not silent and holds no session

Status: accepted (the owner asked for it on 2026-11-30).

## Context
Agents queued builds with `mason run --needs compile` as background commands and ended their turn. The silence watch counted only their output: they held `llm:claude` slots, raised "silent" alerts and, at `agent_idle_stop_s`, were stopped, which closed the queued command and lost its place.

## Decision
1. **Not silent.** While a `mason run` of the task is queued or running (`Broker::task_runs`), the idle watcher counts no silence: no alert, no stop. Both limits count afresh once the command is gone. A hung command is left to the command's own stall rules and the step's deadline.
2. **No session meanwhile.** After `agent_run_park_after` of quiet (60 s; `masond --agent-run-park-ms`) the step gives its slot back and is marked parked, as on a `run_check` (decision 0749). `sessions_free` and the `limit + park_extra` cap are unchanged.
3. **How the slot comes back.** The `mason run` client releases its resource units first, so no compile slot is held while waiting for a session. The release answer names the task (`resume_task`), the daemon queues for the session at the step's rank (the wait is added to the step's deadline), and the client does not exit until `GET /agent-resume/{task}` says the session is held. The agent therefore wakes with a slot. This happens when any one of its commands ends.
4. **Waking another way.** If the agent prints while its slot is away (another background tool, polling its own command, or the Bash tool killing the `mason run` client during step 3), the daemon queues for a slot at once. The agent cannot be paused, so it works without one until the grant. A `run_check`, a restart of the session and the step's end take over or withdraw that request.
5. **Steering: foreground.** The develop prompt tells the agent to run `mason run` in the foreground and not to end its turn on a background command. Foreground was chosen over `run_check` because `run_check` runs only the project's declared tests, not an arbitrary build; tests still go through it. The line is added in `jobs.rs`, so a project's prompt pack gets it too. The Bash tool's own timeout limit is not raised; a background command is handled by 1 to 3.
6. **What is shown.** The task's `wait` (`mason task show`, the task page) names the command and its place in line, or how long it has run. In the active list the agent is `waiting_slot` with the resource "`compile` (its own command)", so older monitors show it without change.
7. **A stop that happens.** The timeout note, the silent-stop note and the note that continues a lost host say how long the command had waited.
8. **Place in line.** When a lost host is restarted within the same step run, its waiting requests are closed and their ranks kept. A new request of the same task with the same label (the command) and the same resources takes the kept rank, once, until the step ends. Nobody gains a place they did not already have.

## Two attempts
In a round with two develop attempts (decision 1410) both sessions are excused from the silence limits, but neither gives its slot back and no place in line is kept: the two run commands under one task and cannot be told apart.

## Not done
- A daemon restart still drops queued `mason run` requests: the broker keeps no queue on disk, and the client exits when the daemon goes. Their places are not kept.
- A step that fails and runs again starts at the back of the line.
- The quiet period is a daemon flag, not a project setting.

## Consequences
- Working sessions stay within the account limit, except for the window in 4.
- `crates/daemon/src/sched.rs` gains `task_runs`, `lease_task`, `keep_places` and the kept-rank step in `lease_set_task`. No limit, gate or ordering rule changes. `attention.rs` and `prompts.rs` are unchanged.
