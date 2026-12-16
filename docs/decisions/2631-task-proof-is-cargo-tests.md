# 2631: A task proves its work with cargo tests; an exit script is the exception

Supersedes the "every task adds an exit script" requirement of the earlier task-format decisions.

A task names the cargo tests that prove it (package, target, `--exact` names) in **Tests**, and
its **Exit test** is the `run_check` `tests: [...]` call that runs them. A `scripts/exit/sNNNN.sh`
is added only for what a cargo test cannot do (driving several real binaries, building the
clients), and the stage note says why. The footer lives in `.mason/task-footer.md`; the refine and
develop prompts and the review block state the rule, and the reviewer treats a cargo-wrapper
script as a finding.

Why: about two thirds of the scripts from s2400 up only wrap cargo; each adds a census row and
conflicts with batch-mates, and the landing tiers already run a task's new cargo tests.

Not done: existing scripts are neither deleted nor converted (E2-E5). Not verified: how agents
follow the new prompts in practice.
