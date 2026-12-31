#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Read libtest output on stdin; print one `test NAME ... RESULT` line per finished test.
# libtest writes a test's name and its result separately, so a line a test process writes to
# stderr (`mason-world-wait`, crates/daemon/tests/support/mod.rs) can land between them and put
# the result alone on a later line. Such a result belongs to the last unresolved name
# (decision 4596). A result with no name waiting for it is dropped.
set -euo pipefail
exec awk '
/^test .+ \.\.\. (ok|FAILED|ignored)/ { print; pending = ""; next }
/^test .+ \.\.\. / { pending = substr($0, 1, index($0, " ... ") + 4); next }
/^(running [0-9]+ tests?$|test result:)/ { pending = ""; next }
pending != "" && /^(ok|FAILED|ignored(, .*)?)$/ { print pending $0; pending = "" }
'
