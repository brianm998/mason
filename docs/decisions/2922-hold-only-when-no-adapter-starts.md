# 2922: hold a project only when none of its adapters can start

Summary: holds are per project and adapter; a project is held only when every adapter it lists is, and a missing CLI of one adapter is a quiet notice.

A project with `agents = ["claude", "codex"]` was held whole when `claude` was missing from the
PATH, although codex could run its tasks. Holds are now keyed by project and adapter. The project
is held (queue not claimed, needs-you notice) only when all its adapters are. Otherwise the
proxy request lists only the adapters that start, and each failing one raises a quiet notice.
An adapter with no `<adapter>_bin` and no bare name on the PATH borrows the binary another
project uses for it. A key a project sets itself is never replaced: that file is its own to fix.
