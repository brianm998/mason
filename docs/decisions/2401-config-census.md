<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2401: census config keys and MASON_* variables before deleting any

Status: accepted.

Part 1 of DESIGN.md asks for a reason for each new setting, but none is recorded. We commit a
generated census (`docs/config/census.tsv`), a completeness test that reports missing reasons
without failing on them, and a plan with a deletion target the owner confirms. The script is in
`docs/config/` because `scripts/*.py` is PROTECTED. Enforcing the rule (a failing test and a
PROTECTED entry for the census) is a separate task, #2637, needing the owner's approval. No
behaviour changes here.
