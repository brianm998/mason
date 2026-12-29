<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# 4039: a step waits only when no suite of it works (#4272)

**Rule.** A task's wait says the step is not moving. `WaitStarted` goes out when some suite of
the step run waits and none is working; `WaitEnded` when a suite starts working or the last wait
ends. A suite works while it is in `run_suite` with no wait of its own open. A grant ends only
the wait of the request it answers.

**Consequences.**

- Queue time that a suite spends beside a working one is no longer credited to a step that runs
  out of time, and is not a capacity wait in health. It is shown as a line of the step's progress.
- The event format and the reducer are unchanged: the daemon decides which events to send.

**Not chosen.** A wait per suite in the world: it needs a new event shape and every reader of the
task's wait would have to choose among them.
