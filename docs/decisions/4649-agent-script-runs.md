<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# 4649: a develop agent may run a committed script on a listed machine

## Decision

- `[agent_scripts]` in the base branch's `.mason/mason.toml`: `machines` (node names, or
  `coordinator`), `max_minutes` (default 120, at most 1440), `max_per_task` (default 3),
  `folders_read`, `folders_write`. No machine listed: `run_script` refuses. Task and runtime
  overrides cannot name it; the table in force is the one in the task's pinned definition.
- The agent gives the script's path, the machine and optionally a shorter time. It gives no
  arguments, environment or ref: anything that varies goes in the committed script.
- Refused: an unlisted machine, a script not committed, a dirty tree, outside trust, the count
  used up, and a branch that changes `.mason/**` or `.github/workflows/**` without approval.
- Folders are granted on the coordinator under the project's sandbox. Where they cannot be
  enforced (any node; a coordinator without a sandbox) a project that lists folders gets a
  refusal, not an unlimited run.
- A run holds one unit of its own resource class, `agent-script` (`[resource.agent-script]`,
  one by default), so hours of it never make landing wait for `compile` or `test-suite`.
- A run is sent once. If its result is lost the agent is told and decides whether to repeat it.
- The result is a diagnostic. Nothing records a green from it.

## What a script can reach

A script is the branch's code, like a test suite, and gets what a suite gets:

- **On a node:** the job environment (`PATH`, `HOME`, `USER`, `TMPDIR`, toolchain homes,
  `MASON_*`), plus the `env:` needs the coordinator's suites declare, which a node passes to
  every job of that coordinator. Nodes have no OS sandbox: the script can read and write
  whatever the node's user can, including the login keychain (while unlocked) and a `gh` login
  under `HOME`. The UI-test refusal shims apply.
- **On the coordinator:** the cleaned command environment (no tokens or secrets by name), under
  the project's `sandbox` when it has one. Without one it can reach whatever the daemon's user
  can, as a suite run there can.

So listing a machine says: what this user account can reach may be reached by any task of this
project that is not of outside trust. To keep a keychain or a login away from scripts, use a node
whose user does not have it.

## Not chosen

- Arguments chosen by the agent: the script is already the agent's to write.
- Ignoring folder lists on nodes: a limit that silently does nothing reads as one that holds.
- Running a lost job again: a training run or a write to a data disk may not be repeatable.
