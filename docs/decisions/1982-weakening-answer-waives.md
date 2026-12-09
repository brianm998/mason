# 1982: An owner's "Waive" answer waives the weakening finding

Status: accepted (task 2165)

## Decision

When the owner answers a card with key `weakening` by picking the option labelled exactly "Waive" (case-insensitive), the daemon records the waiver for the branch's current diff hash, as `mason task waive-weakening` does. Any other label, any other actor (triage, the clock) and any other identity records nothing.

## Why

About 40 owner answers of "Waive" on #2154 changed nothing, because only the route and the CLI wrote the waiver. The same task was also blocked by a false broadened-skip on `keep_on_skip = true`, fixed in `protect.rs`.

## Consequences

An answer is stored whether or not the waiver could be recorded (no finding, no self rules); the failure is logged. A later commit changes the hash and needs a new waiver.
