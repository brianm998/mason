# 2170: compose-deb-e2e removal probe

Decision: check removal with `dpkg-query -W -f='${db:Status-Abbrev}' mason-monitor` and fail
only when it prints an `ii` status. `dpkg -L` succeeds for a removed-but-known package
(run 48789035074, log lines 326-330), so it cannot tell removal from installation.

Guarded by scripts/tests/release_workflow.py and scripts/exit/s2395.sh.

Not verified: no dpkg on this Mac; the dpkg-query output and `test ! -e "$root"` need a
GitHub release dry run.
