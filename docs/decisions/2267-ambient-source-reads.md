# 2267: Source files most tests open are ambient

Status: accepted.

A Rust file opened by more than half of a binary's tests (at least 10 tests) is treated as opened
by shared setup. Its reads pick no tests; the file is still covered by changed-function, residue
and unplaced-file rules. Non-Rust files keep their read-based picks, since no function rule
covers them. Chosen over recording setup reads separately because it needs no new map format and
no re-measure. Risk: a test that depends on such a file's text but not its functions is not
picked; not measured against a replay.
