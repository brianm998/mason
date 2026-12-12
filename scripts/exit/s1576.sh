#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1576 exit test (decision 1566): the daemon `it` tests that reject a push with a hook no longer
# wait out the production network backoff (10 + 30 + 90 s). The harness sets a short
# `network_backoff`, every listed module builds its daemon from the harness, and the production
# default is unchanged.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
h=crates/daemon/tests/support/mod.rs
grep -q 'c.network_backoff = vec!\[Duration::from_millis(TEST_NETWORK_BACKOFF_MS); 3\];' "$h" \
  || { echo "the harness does not shorten network_backoff" >&2; exit 1; }
grep -q 'network_backoff: \[10, 30, 90\]' crates/daemon/src/config.rs \
  || { echo "the production backoff changed" >&2; exit 1; }
for m in diagnose_cause diagnose_retry auto_retry retry_outside recovery agent_bin; do
  f=crates/daemon/tests/it/$m.rs
  grep -q 'pre-receive' "$f" || { echo "$f no longer rejects pushes" >&2; exit 1; }
  grep -q 'Scratch::new' "$f" || { echo "$f does not use the harness" >&2; exit 1; }
  if grep -q 'network_backoff' "$f"; then echo "$f sets its own network_backoff" >&2; exit 1; fi
done
echo "s1576 passed"
