# 2014: the fold re-check test gets a process of its own

Context: the test reads batch promote/beat statics shared by every world in the `it` binary
(see s2239).

Decision: run it as its own integration target rather than move the statics into `Daemon`.

Why: the move touches protected `landing.rs` and `attention.rs` and production behaviour; a
separate process removes the collision with no production change and keeps the test id.

Consequence: other in-process tests that depend on those statics can still collide.
