# 2989: the regression suite runs each cargo target once

Amends 2756. Context: the suite timed out at 20 min because the script ran one cargo call per line.
Decision: group lines by selector, build once with `--no-run`, run each group once with the union
of its names; the timeout returns to `20m`. Alternative rejected: keeping 60m, which hides the cost
and holds a runner for an hour on a red. Consequence: a test name that is wrong fails its group's
call, naming the first line of the group.
