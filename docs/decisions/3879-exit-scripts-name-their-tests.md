<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 3879: an exit script that counts tests names them

An exit script that wants a pass count passes the full test names with `--exact`, wants that
many passes with no failure, and wants cargo to exit 0. A module prefix with a pinned count
goes red when a test is added.

A script that names crash-boundary tests sets `MASON_CRASH_ALL=1`: a case outside the run's
sample returns early and counts as passed.
