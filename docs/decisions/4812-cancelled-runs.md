<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 4812: a run MASON cancelled is not infrastructure

A job of a run MASON itself cancelled says nothing about the change, and nothing about the runner.

- It is not judged infrastructure by `ci_infra::judge`, and is marked `by_mason`.
- `all_infra` still counts it as saying nothing about the change, and a focused CI run counts it as no pass.
- Beside a job that really failed, landing leaves it out.
- With nothing else failed, landing judges the run by the batch's earlier red of the same commit. With no such red, the batch waits and nobody is blamed; the reason names MASON's cancel, not the runner.

Rejected: treating the cancelled run as a real red, which would blame tasks with no evidence.
