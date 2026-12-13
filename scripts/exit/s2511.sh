#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2511 exit test: a deferred answer to a failed task's card (`mason task answer N --after M`)
# is stored with the card still open and the retry held, applies the option when the blocker
# lands, and ends with an owner alert (no retry, no recovery) when the card was replaced, the
# blocker was canceled or the option was refused. Real daemon, fake agent.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --test it deferred_answer::
cargo test -q -p mason-store --test migration_lock
echo "s2511: ok"
