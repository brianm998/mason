#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2457 exit test: in a `holds = "owner"` project a task that edits a protected path waits for the
# owner before its test step (no test run started), approving lets the test step start, and
# landing does not ask again; the approval survives a rebase and a commit on an unprotected file,
# a changed protected hunk asks again, and a weakening finding keeps the exact-diff approval.
# Real daemon (the daemon `it` binary) with a test command that records when it starts.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2457.md
test -f docs/decisions/2232-early-owner-gate.md
cargo test -q -p mason-daemon --test it early_owner_gate::
cargo test -q -p mason-daemon --lib -- protect::tests::the_protected_hash_follows_only_the_protected_hunks
echo "OK s2457"
