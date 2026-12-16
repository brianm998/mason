# 2750: The coverage job measures child processes

Tests that drive `mason` or spawn `masond` ran an uninstrumented nested build, and a killed
daemon wrote no profile. Under the coverage job only, helper binaries now come from the job's
instrumented build, a spawned daemon is stopped with SIGTERM and a bounded wait before SIGKILL,
and `execve` of a workspace binary is recorded as an `exec:<package>/<bin>` read that selection
and carry-over treat as a dependency on the package. Ordinary test runs are unchanged.
