#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2540 exit test: outside text, the plan and a failed check's output are fenced with a
# per-prompt nonce (decision 2315).
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo test -q -p mason-daemon --test it prompt_fence::
cargo test -q -p mason-daemon --lib prompts::tests::a_body_cannot_close_the_fence_in_any_builder
echo "OK s2540"
