# 1402: a plan critic between explore and develop

Status: proposed (touches protected paths; needs the owner's approval).

## Context
65 tasks failed in the 14 days to 2026-11-28 because develop ran out of time. The deadline grows only to about twice the budget, explore runs on the `fast` agent, and nothing looked at a plan's size before develop started.

## Decision
- The critic is a read-only session the daemon runs after an accepted plan, like the review validation (s1226), not a step of the definition. `.mason/mason.toml` and definition validation are unchanged.
- It is set per project in the registration file: `[critic] mode = "off" | "shadow" | "active"` (default `off`), `threshold_pct` (75), `max_files` (25), `max_steps` (15).
- It runs on the deep tier with a 600 s limit and answers with `submit_critique`: an estimate of develop minutes and `fits`, `split` or `explore`. No answer changes nothing.
- The daemon, not the critic, says whether a plan is over the threshold: the estimate against the develop budget, the files, the approach's steps, and criteria with no check. Nothing happens to a plan under it.
- `split` files 2 to 8 subtasks, each after the one before, with the parent's priority and task overrides. They are never the owner's own filing: trust is `OwnerAgent` (`Outside` for an outside parent), and `[proposals]` `agent_normal` / `outside_normal` says proposed (the default) or queued. Tasks that waited on the parent now also wait on the last part; the parent closes with no change, naming the parts. A part is never split again. If a part cannot be filed, those filed are cancelled and the task is developed whole.
- `explore` sends the plan back once per task. The reducer now accepts `ExplorationRequested` from exploring as well as developing.
- Shadow mode writes `critic.json` and changes nothing. In either mode each later develop run appends predicted and actual working minutes to `critic-log.jsonl` in the task's folder.
- `add_task`'s filing rules moved into `http::file_request`, which the critic calls too. A body's `explored` claim now counts only for the owner's trust.

## Consequences
- With the mode on, every explored task costs one more deep session, up to 10 minutes.
- Splitting trusts the critic's parts: their text is not checked against the parent's.
- Tasks that skip exploring (`explored`) are not checked.
- A daemon that dies between filing a part and recording it can file that part twice.
