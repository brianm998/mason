# 1978: a task's own new files do not add the smoke set

Status: accepted (task 2158).

New files under docs/stages/, docs/decisions/ and scripts/exit/ are added by every task, so they
say nothing about the code. When they are the only cargo-mapped paths, the test step runs just the
tests the static scan says read them, with no smoke set, and not at all if none does. Edits to
existing files and any crates path are unchanged. Uses the existing file-reader scan, not names.
