# 1783: Schedule commands and setup builds leave a coordinator

Status: accepted (stage 1793).

With `[nodes] coordinator_only` the Mac runs no check, but recurring commands and worktree setup
steps still ran here and can be as heavy as a build.

## Decision

- A schedule's shell command goes to a node (the base check's path) under the switch. No node in
  time is a waiting row, not a failure.
- `runs_here = true` per schedule is the explicit opt-in for a light command that needs the
  coordinator's Keychain. It is logged and shown in health. There is no global exception.
- A worktree setup step that calls cargo, swift, xcodebuild or gradle is refused under the switch.
  The test is on the command's words, because steps carry no weight; a project that hides a build
  in a script is not caught.
- One predicate, `place::coordinator_only`; with the switch off nothing changes.
