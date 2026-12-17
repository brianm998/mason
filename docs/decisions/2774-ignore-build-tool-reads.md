# 2774: ignore reads made by build tools in coverage

Decision: drop strace lines from `cargo`/`rustc` family processes and their descendants, so tests
that build a helper binary do not appear to read every source file. `git` stays counted.
Child-process code is selected through its own coverage (#2861). Replay evidence is pending.
