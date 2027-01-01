<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 4724: a light red-fix batch may add to the regression list and edit the failing exit script

Status: accepted (owner approved the loosening on 2026-12-31).

A batch of red fixes may run less than the full set (`redfix::light_batch`). Any protected path
ruled that out, although MASON tells every such fix to add its test to
`.mason/regression-tests.txt`. Two protected edits are now accepted:

- **The regression list**, when every line of the base stays, unchanged and in order, and each added
  line is blank, a comment, or `-p PACKAGE (--test NAME | --lib | --bins) [-- filters]` in plain
  words. An added `--exact` may not land on a group the base runs without it, and no other option is
  allowed: either would change what the existing lines run. Appending a name to an existing line is
  a changed line, so it runs the full set.
- **One exit script** `scripts/exit/sNNNN.sh`, on the base and still there, when every member that
  changes it was filed to fix it: its red marker or its list of failing tests names `sNNNN`.

The light run must include what was edited. The added groups run in the `regression` suite, so the
suite must exist and each package, target and filter part (a `fn` or `mod` of that name) must be
in the tree. The script runs in the exit tier, which always runs a batch's own scripts. Otherwise
the batch runs the full set.

Everything else under `.mason/` and every other protected path keep the full set, as does a path the
project's own `[self] protect` names. The full test stays owed for each member, and the trust review
and the weakening scan run as before.
