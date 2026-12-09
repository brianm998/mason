# 1961: a step's hold covers its fallback run

SPDX-License-Identifier: GPL-3.0-or-later

Decision: set `Cover.covered` when the step (or the exit-beside run) holds a lease that covers the
suite's needs, so a fallback onto this Mac runs under that hold. Rejected: timing allowances or
retries on the test, which would hide the self-wait.
