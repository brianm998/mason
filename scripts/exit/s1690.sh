#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1690 exit test (decision 1680): the submit gate. A fake-agent run: the first submit fails the
# fmt suite, the agent gets the note and fixes it, the second submit passes, and the test step's
# notes show the gate's suite reused on the same tree. Three reds let the next submit through;
# a new commit after the gate makes the test step run everything. Outcomes only.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --test it submit_gate::
cargo test -q -p mason-daemon --lib greenreuse::tests::only_a_gate_green
echo "s1690 passed"
