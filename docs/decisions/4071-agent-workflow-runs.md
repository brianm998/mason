<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# 4071: a develop agent may start a listed CI workflow on its own head

## Decision

- The list is `[ci.agent_runs."<file>"]` in the base branch's `.mason/mason.toml`, with fixed
  `inputs` and `max_per_task` (default 3). No list: nothing changes. Task and runtime overrides
  cannot name it. The list in force is the one in the task's pinned definition.
- The agent gives only the workflow's file name. MASON pushes the committed head to
  `mason/agent-run/<project>/t<task>-<n>`, dispatches there, and deletes the ref afterwards.
- Refused: an unlisted workflow, a dirty tree, outside trust, the count used up, and a branch
  that changes `.github/workflows/**` or `.mason/**` unless a person approved those files as they
  are now (`mason task approve-protected`, or the approval of a hold). A model's approval does
  not count.
- The result is a diagnostic. Nothing records a green from it.
- An `ask` card with a `gh workflow run` step for a listed workflow is rejected (not rewritten)
  only while `run_workflow` would accept it, so the owner can still be asked when it would not.

## Why

A dispatched workflow can read the repository's secrets, so which workflows run is the owner's
choice. The pushed commit is the agent's, so whatever a listed workflow executes from the
repository (scripts, build scripts) runs with those secrets: list only workflows where that is
acceptable.

Amended by decision 4328: the owner can grant one other workflow to one task from its card.
