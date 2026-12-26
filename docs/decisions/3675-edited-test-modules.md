# 3675: what an edited test module brings with it

Applies to a task's checks and test step only. The landing pick is unchanged, so pending, stale
and never-measured tests still run before the change lands.

A directory target (`tests/it/`) that only edits of its own existing modules reach runs:

- each edited module (`<module>::`) and whatever the coverage map picks for the change;
- the modules that use an edited one through `crate::<module>`, `super::<module>` or a
  `crate::{..}` group, followed transitively;
- not the binary's pending, stale and never-measured tests (amends 2627 and #2858).

Anything else that reaches the target keeps the earlier rule: `main.rs`, the shared `support`
module, a new or deleted module, product code of the package or its dependencies, or a binary the
tests start. A documentation file counts only for a binary whose tests the map saw open it.

The use scan reads words, so a comment naming a module adds a module; that only runs more. A
module reached some other way (a glob re-export) is left to the landing pick.
