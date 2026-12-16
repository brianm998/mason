#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2909 exit test (#2939): a strong reviewing model judges protected changes before the owner is
# asked. The trust_review integration tests pass, and the gate calls the reviewer before it waits
# for the owner.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -p mason-daemon --test it -- trust_review
f=crates/daemon/src/selfguard.rs
gate=$(grep -n '^fn gate_with' "$f" | cut -d: -f1)
review=$(grep -n 'agent_review(c, &cfg' "$f" | head -1 | cut -d: -f1)
wait=$(awk -v s="$review" 'NR>s && /return wait_for_owner\(c, head, &why, &hash, coverable\)/ {print NR; exit}' "$f")
[ -n "$gate" ] && [ -n "$review" ] && [ -n "$wait" ]
[ "$gate" -lt "$review" ] && [ "$review" -lt "$wait" ]
grep -q 'crate::trustreview::review' "$f"
echo "s2909 OK"
