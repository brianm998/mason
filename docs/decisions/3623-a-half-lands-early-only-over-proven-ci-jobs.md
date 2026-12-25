# 3623: a half of a split CI red lands without its own CI run only when every other job is proven

Status: accepted (#3919; `landing.rs` is protected, so it waits for the owner).

## Context
A sub-batch that was green on the red CI jobs was finished with lint and the build floor whenever
the red had come from CI jobs alone, on the assumption that CI's other jobs were green. A red run
is cut short once a red job answers, so they often never finished. On 2026-12-23 star batch #2252
landed a half whose Linux job had been cancelled, and develop stopped compiling on Linux.

## Decision
- The jobs of the red round's run are read right after its verdict. A job is proven when it ended
  `success` or `neutral`, or `skipped` in a run where no job failed or was cancelled. A job the
  project requires must have succeeded. A run that did not finish proves nothing about jobs it may
  never have listed, so it counts as unproven by itself.
- The red jobs need no proof from that run: the half's probe runs them.
- Anything else unproven, or jobs that cannot be read, makes the half's finish a full CI run of
  its own tree. The batch note names what was not proven.
- The probes of the search are unchanged: judged by the red jobs and cut short.
- A kept verdict carries the unproven jobs. A record without them proves nothing.

## Trade-offs
- GitHub does not say why a job was skipped. Beside a failed job a skip may only mean that a job
  it needs failed, so it is not trusted, even when the workflow's own condition skipped it. The
  cost is one CI run per early half.
- A command CI proves jobs only if its red answer lists them (`passed:` and `unproven:` lines).
  Jenkins, plugin and generic CI cannot say, so their halves always run CI again.
