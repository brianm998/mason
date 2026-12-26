# 3396: The OS sandbox stays off by default, and the owner is told so

Status: accepted (stage s3643, task #3697; the owner's answer to the default question)

## Context

A new project's agents run with no OS sandbox and an open network while they read issue text.
Decision 2675 deferred the default flip to an owner trial. The probes (stage note s3643) did not
show that the Claude or Codex CLI works under `sandbox-exec`, `swift test` and `uv run` fail
under it, and nothing was run on Linux.

## Decision

1. The default stays `none`, for new and existing registrations. `mason init`, New Project,
   Add Project and `mason doctor` say in plain words that it is off and give the line that turns
   it on; `mason project show` reports the state.
2. A project that turns it on gets the read boundary: credential stores, MASON's data and
   configuration and other projects' checkouts are denied, with the step's own paths carved out.
   Above a carve-out, only the metadata of a denied directory is readable.
3. A missing sandbox binary refuses the step by name. It never runs unsandboxed.
4. Still not done: the throwaway `HOME` and wrapping the daemon's own checks and suites.

## Consequences

Until a project turns the sandbox on, "agents have no push credentials" stays **not yet true**
(`docs/DESIGN.md` Part 22). Turning the default on needs the unverified probe rows filled first.
