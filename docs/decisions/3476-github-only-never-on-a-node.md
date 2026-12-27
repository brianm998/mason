# 3476: a `github_only` suite is never sent to a node, and a base run ignores the task's edit

Decision (#3737):

- A `github_only` run of a task with an unapproved workflow edit is placed on a wait for the
  approval. The wait names no node and holds no node's unit.
- `node_exec` refuses any `github_only` suite, whatever placed it. The refusal is an outage, so the
  caller places the run again later and nothing falls back to this Mac.
- The base check's run of a suite is placed without the task's workflow restriction: the base
  holds no edit of the task.
- A base profile of a `github_only` suite from anywhere but GitHub is not stored. Once, at start,
  the stored profiles of `github_only` suites that are not green are dropped.

The ticket asks to drop the rows "made on a node". A row does not record its host, so every row
that is not green goes. A green cannot come from a node (the command refuses it), and a dropped
real red only costs one more base run.

Rejected: blocking inside the node executor until the approval arrives. An agent's check would
then wait for an approval that cannot come before the change is submitted.

The trust rule of decision 2164 is unchanged.
