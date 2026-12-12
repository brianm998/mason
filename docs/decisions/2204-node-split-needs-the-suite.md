# 2204: A test step on a node splits a sharded suite the way a check does

Status: accepted (stage 2429, see decision 1819).

The split of a sharded suite between a node and GitHub was decided inside `hostedcheck::node_check`, which only a develop check reaches. A task's test step runs its suites through `suites::run_on_node`, which sent the whole command to the node as one job, so `s2044` (a test step of a four-shard suite, a node with room for one shard) saw one whole run on the node and nothing on GitHub.

## Decision

- One function, `hostedcheck::execute_on_node`, runs a job on a node: split by shard when it is the suite's own sharded command (the node takes what it has room for, GitHub the rest), else one job. `node_check` and `suites::run_on_node` both call it.
- The test step passes the suite it runs (`place`) and its task, so the decision comes from the suite and the same `node_split_plan` rules apply: more than one shard, the command is the suite's own, a shard command exists.
- Only a task's runs split (a `place` with a task). Landing batches and debts keep the whole run on one node, as before.

## Not verified

No local run. A unit test of the plan needs a daemon; the exit script `s2044.sh` covers it end to end.
