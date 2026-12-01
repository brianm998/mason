# 1447: nothing restarts a task that is making progress

Decision: `retry_task` holds every caller to one rule (`mason_core::restart::judge`, facts gathered by `crates/daemon/src/restartguard.rs`). Why: on 2026-11-29 the health session restarted three members of running batch #1020 on `stuck:*` findings; the batch's green run could not land and the rest were verified again.

- A failed or needs-attention task is retried as before, by every caller.
- Nobody, the owner included, retries or restarts a task while a running landing batch holds it (it owes the task a verdict). The refusal names the batch and its phase. No new way to pull a member out was added; cancel is the existing one.
- The owner restarts any other running step only with `restart: true` (`--restart`, or the monitors' confirm dialog). A run the caller saw (`seen`) is no longer enough on its own. A queued-to-land task counts as a running step here.
- The owner is the HTTP caller whose `x-mason-as` is an owner name and whose client is not `agent:<task>`. `mason task retry` now sends the owner's name when it is not run inside a step. A caller without a name is automated.
- Automated callers (health, recovery, auto-retry, diagnosis, repeat-red, agents) are refused, with the fact, for a task that is queued to land, is waiting for capacity or on another task, or has a live run: a run open on a node or GitHub, or an agent or command whose start, progress or host output is newer than `[health] host_silent` (30 min by default). No `stuck` finding is read. A silent host of a task queued or waiting is covered by those facts, so its silence proves nothing.
- A diagnosis card the owner applies is not the confirmation: its retry is judged as an automated one. Failed tasks, which cards are for, are unaffected.
- The health session's `release_holder` stops a task's commands, which has the effect of a restart on them, so it is held to the same rule. The owner choosing it on a card is not.
- The circling restart (decision 1332) is an automated caller and gets no exception. A circling round is usually live, so it is usually refused; the diagnosis note is then left for the next develop round, as the test step's trigger already does. It still restarts a round that has gone quiet.
