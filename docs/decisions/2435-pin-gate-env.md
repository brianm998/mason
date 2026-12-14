# 2435: pin the gate-affecting variables out of a step's environment

Status: proposed (changes the step sandbox; owner approval required).

## Context
A step inherited the launcher's environment, so `MASON_TESTS_ALREADY_RAN=1` or `MASON_TASK` set outside the daemon could switch a gate off.

## Decision
The step host removes the variables in `PINNED_ENV` from the child's inherited environment, then applies the daemon's explicit `env`. Only the daemon sets them.

## Consequences
A deliberate outside value for one of the 15 names no longer reaches a step. The list was not checked against the plan of #2424, which is not in this tree.
