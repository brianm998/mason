# 1981: One end-to-end test for the New Project wizard

Status: accepted (task 2120)

## Decision

The whole wizard flow is covered by one daemon integration test with the agent and the host faked, in its own module, plus a short fully-local case. It waits on states only.

## Why

Per-part tests do not catch a change to one part that breaks the hand-off to the next. The Add Project and owner-chat series ended the same way.

## Consequences

The test is a fake-host test: a path remote has no GitHub host section, so that part of the overlay is not covered here (see s2206). The module reuses `FakeGithub` from `newproject.rs`.
