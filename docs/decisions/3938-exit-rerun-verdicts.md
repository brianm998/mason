<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 3938: a test step keeps its exit-script rerun verdicts across a restart (#4146)

- A verdict (pass or fail) counts only for the same pass of the step's reruns, the same tree and
  the same script text. A script that did not run has no verdict.
- The pass is part of the rule because a flaky check counts repeats: a verdict of one pass never
  stands for another, so the number of real runs a script needs is unchanged.
- The rest of the command is not part of the rule: the tree and the script decide what was tested.
- Only task steps keep verdicts. A landing batch or a debt run can be started again on the same
  tree on purpose, and must not be answered from an earlier red.
