<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 4048: a command host that uses CPU is not silent

A test program may write nothing for longer than `host_silent_ms` while its tests run, and the
silent-step restart then killed healthy runs.

Rule: a step host of this Mac also counts as alive when its command's processes used at least 1%
of a core between two looks (the threshold of `compile_idle_kill_s`) within `host_silent_ms`.
Only processes seen in both looks count. A heartbeat of the host alone still does not count
(#3148), and a command that uses no CPU is restarted as before.

Trade-off: a hung test that spins, or polls often enough to use 1% of a core, is no longer
restarted by this rule. The suite's time limit still ends it.
