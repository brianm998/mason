#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2117 exit test (#2089): a red batch is killed with its daemon in the middle of its split; the
# restarted daemon reopens it (it is not abandoned), no subset that had a verdict runs again,
# and the culprit goes back while the other task lands, as without the restart. The test copies
# no binary of its own: it starts the built masond (already signed by the build).
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -p mason-daemon --test it batch_reopen_split::
cargo test -p mason-store --test abandon the_split_state
cargo test -p mason-daemon --lib reopen::
echo "s2117: ok"
