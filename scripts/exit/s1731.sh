#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1731: a built, proven update is not replaced by a newer commit (#1964).
set -euo pipefail
cd "$(dirname "$0")/../.."
# Decision 2799 lets an owner's request replace a waiting update (`update_replace`), so the name is
# back. What 1721 forbids is unchanged: the planner must not replace a proven build with a newer commit,
# so it never offers a replacement, and only the HTTP request does.
if grep -qE "update_replace|accept_replacement|offer_replacement" crates/daemon/src/update_plan.rs; then
  echo "the update planner replaces a waiting update"; exit 1
fi
callers=$(grep -rlE "(accept|offer)_replacement" crates/daemon/src | sort | tr '\n' ' ')
[ "$callers" = "crates/daemon/src/http/update.rs crates/daemon/src/update.rs " ] || { echo "replacement is offered from: $callers"; exit 1; }
cargo test -p mason-daemon --lib update_plan::
