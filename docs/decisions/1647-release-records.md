# 1647: Release records in the event log

Status: accepted (task 1684). Builds on 1644 (the releases design record).

## Decision

A build of a train is a record folded from events, like a task. Twelve new `EventKind`s
(`ReleaseBuildCreated`, step started/done/failed/skipped, provider run attached, artifact
recorded, notes drafted/edited, outcome recorded, cancelled, visibility changed) name a build
by `(project, train, build)`. The reducer gives the record an id (`ReleaseId`, from 1) when
`ReleaseBuildCreated` is applied and keeps the records in `World::releases`. A `releases` table
(a migration appended to `STEPS`) is the projection; `Store::verify` compares it.

A build number must be strictly greater than every earlier number of the same project and
train, else the event is refused (`BuildNumberTaken`). The number is part of the first event, so
it is durable before anything else happens and replay never hands it out again.
`World::next_build_number` is the highest plus one (1 when the train has none).

Other rules: an event on an unknown build is `UnknownRelease`; after an outcome or a cancel no
step, run or artifact is added (`ReleaseFinished`); a step starts once and ends once
(`StepOrder`); visibility and notes always apply. Visibility is recorded as given: that an
owner action beats a derived value is left to the task that writes visibility changes.

Read side: `GET /releases`, `/releases/last`, `/releases/{id}` (404 for an unknown project,
train or id) and `mason release list|show` (`crates/cli/src/release.rs`, one match arm per
subcommand so later tasks add theirs).

## Consequences

The record type is `BuildRecord`, not `Release` (`crash.rs` has one). Lists in the table are
escaped text. The routes read the in-memory world; the table is for inspection and `verify`.

## Not verified

The table is not read by the daemon, so a divergence is caught only by `verify`. Nothing in the
daemon writes release events yet (later tasks). The monitors do not show releases.
