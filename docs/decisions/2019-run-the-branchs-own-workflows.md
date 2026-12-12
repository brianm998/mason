# 2019: an approved submitted branch runs the workflows it changed

Context: a remote run's snapshot replaces every workflow file with the base branch's copy, so a branch that fixes a workflow could never be proven by its own CI before it landed; sessions pushed such fixes to the base by hand instead.

Decision: for a task made by `mason task submit`, once the owner has approved its protected changes, the snapshot keeps the workflow files the branch changed since its merge base and uses the base's copy of all others. Before the approval the test step does not run at all (`selfguard::gate_submitted` waits). A kept workflow that runs on `mason/run/**` is refused, as a base one is.

Why: the owner approving a `.github/workflows/**` diff is the same trust as approving any gate change; running it only after that approval, and only for the files it changed, keeps secrets away from unreviewed workflow code, while a workflow fix can be proven by its own run.

Consequence: CI proves a workflow change by that change for approved submitted tasks only; every other task still runs the base's workflows. Landing is unchanged.

Amended 2026-12-11 (owner): the submit gate follows the project's `[self] holds` (a project without `[self]` judges as `holds = "review"`), so a submitted branch that touches a protected path waits for the owner only under `holds = "owner"`. A hold that `review` let through is approved by `review`, not by a person, and does not keep the branch's workflows: such a branch's checks run the base's workflows. Only a person's approval (`mason task approve`, or `approve-protected` in advance) lets the branch's own workflows run.
