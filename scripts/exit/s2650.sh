#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2650 exit test (#2616): a batch reopened after a restart keeps what it already has for the same
# head. A real daemon on a `direct-ci` project with a command CI: the daemon is killed after the
# batch's CI run finished green; the restarted daemon reopens the batch and it lands with no new
# suite run and no new CI dispatch, and its note names the CI run it reused. Another test has a
# batch with a deferred member reopened: the note says what it deferred.
# The test copies no binary of its own: it starts the built masond (already signed by the build).
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -p mason-daemon --test it batch_reopen_ci::
cargo test -p mason-store --test batch_reopen_records
cargo test -p mason-daemon --lib landing::tests::the_batch_note_lists
echo "s2650: ok"
