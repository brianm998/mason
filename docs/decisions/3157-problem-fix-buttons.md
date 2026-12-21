# 3157: the Swift monitor's project card puts the diagnosis's next step beside each red line

Status: accepted (owner, 2026-12-19, in the task).

A project card showed one red line and nothing to act on. Each problem now carries a control that
mirrors `fix_state`: Fix, Diagnosing…, Make fixes, Fixing: #N. The client holds no model or
provider names: the daemon's card carries `route_models` (added to the DIAGNOSIS view's card for
project problems) and the agent's `route_hint`/`route_why`.

The Fix press is optimistic (the row reads Diagnosing… at once) because the next view can be
seconds away; a refusal or any pushed row that is no longer `none` ends it, so the daemon stays the
truth. All answers, including task-anchored problems, use the problems answer route, whose daemon
side already hands a task key to that task's card answer.
