# 1644: Releases: trains, builds and public releases

Status: accepted (design record, task 1682).

## Decision

MASON models a release as a build of a train, as defined in `docs/releases.md`:
trains, builds with a per-train build number, visibility, five outcomes, eight steps
and a 15-item contract. MASON automates only the private part and never publishes.
Configuration is split: how in `.mason/release.toml`, when in the machine-local
registration. Names: `crates/releases`, `crates/daemon/src/releases/`.

## Why

Nothing models a release today. `crates/daemon/src/release.rs` (`Version`) belongs to
the update channel, and `crates/core/src/crash.rs` (`revision_candidates`) guesses a
release's commit only from tags named `<v>` or `v<v>`. Tasks worked by different agents
need shared words.

## Consequences

Later tasks (configuration, records, provider interface, templates) read this record.
Terms stay stable.

## Choices left open by the task, made here (owner may change them)

- An attempted upload counts as having left the building: `failed-after-upload`.
- `superseded` means a higher build number of the same train is public.
- `cancelled` keeps tag and draft once an upload was attempted.
- Build numbers are spent at the `version` step.
- Visibility is a separate axis from the run outcome.
