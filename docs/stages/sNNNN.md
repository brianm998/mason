# sNNNN: an answered question that waits no longer asks the owner

Summary: a task whose answer waits for another task is listed as queued and held, not as needing you, and its card shows the chosen option with a way to change it or stop waiting.

## Cause

The answer was stored and delivered correctly, but only `attention::alerts_now` and the wait sentence read it. The Needs you section, Home, the header count, the tiles, the project cards, the task graph, the badge and the card itself went on showing an open question; the owner answered it two or three times.

## Built

- `deferred::Wait` and `deferred::waits`, used by the views, badge, task graph, project health, release waiting groups, base-work "stopped" list, dead-blocker alerts and the task API.
- `DecisionCard.waiting` and `Answer.cancel_wait` in the protocol.
- Swift (desktop, iPad, iPhone) and Compose (desktop, Android) cards: the pick shown as chosen, the waited tasks linked, Stop waiting.

## Tests

`deferred_answer` (daemon), `task_graph` (core), `blockers` (daemon unit), the conformance card items, and the monitor tests of both clients, which draw offscreen.

## Not verified

- Nothing was tried against the running daemon.
