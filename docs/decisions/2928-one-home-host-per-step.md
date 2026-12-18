# 2928: a task's checks and suites keep one home host

Summary: placement picks a home (a node with room, else GitHub) at a task's first check or suite and keeps later runs there, moving it only for a reason that is recorded.

## Decision

`step_home::decide` (pure) runs first in `place::place_of_at`. A task's first placement picks the
home: the best node with room, else GitHub (`prefer = "github"` keeps GitHub first where it can
run the suite). Later checks and suites go to the home. They leave it only when:

- the home cannot run that suite (the suite is off GitHub, a node does not cover it, `remote =
  false`, a device, `exclusive`, `github_only`): that run goes where the usual rules put it and the
  home stays;
- the home is unusable (a lost node, a project whose GitHub setup failed);
- the home node has had no free unit for longer than `[nodes] home_wait` (default 300 s).

The last two move the home for the rest of the step and are recorded with their reason. A check
queued on GitHub that no runner has picked up gets `queued_move` like a test step's run
(`nodes::queued_check_move`); when it moves, the home moves with it, once. The rule and
`warm_place` apply on a coordinator-only Mac (which is never a target). Switches show in
`mason task show` (`step_home`) and `mason report` (`host_switches`); `where_ran` never says
"this Mac" under `coordinator_only`.

The rule applies in `remote` mode and under `coordinator_only`; the balancing modes keep deciding per
run.

## Why

161 host switches in 12 h across 74 develop steps, each paying a cold checkout and build.

## Not decided

R9's earliest-finish estimate (#3143) is meant to choose the first home, "marmot if it has room or
will within `home_wait`"; until it lands, the first pick looks at room now only. A home stands for
30 min without use (`step_home::IDLE_MS`); a "step" is read as a task's run of placements, not
tracked to the step's own start and end. The record is in memory and does not survive a restart.
