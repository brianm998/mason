#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2057 exit test: taking an intake candidate files its task, dismissing one hides and counts it,
# and the GitHub adapter posts the label.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --test it -- intake::
cargo test -q -p mason-adapters --test github -- taking_an_issue_posts_the_label
echo "s2057 passed"
