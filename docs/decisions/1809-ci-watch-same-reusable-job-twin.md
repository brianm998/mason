# 1809: CI watch attaches signature-less reds of one reusable job at one commit

Status: accepted (stage 1819).

## Decision

- A red with no signature attaches to an open CI-watch ticket whose commit is the same, whose key ends in the same job name, and which has no `Failing:` signature.
- Only job names containing ` / ` (caller / reusable) qualify; plain names keep the old same-run rule, so unrelated failures of identically named jobs are not merged.
