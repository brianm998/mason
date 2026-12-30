#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: alone
# s2714 exit test: node shard-cache and replay regressions, plus Compose core tests.
set -euo pipefail

if [ -n "${MASON_SKIP_COMPOSE:-}" ]; then
    echo "s2714 skipped: MASON_SKIP_COMPOSE is set"
    exit 0
fi
if ! command -v gradle >/dev/null; then
    echo "s2714 skipped: gradle is missing"
    exit 0
fi

cd "$(dirname "$0")/../.."
for test in \
    a_rerun_off_this_mac_skips_the_passes_the_coordinator_kept \
    a_replay_takes_the_kept_results_of_a_split_run
do
    echo "== $test"
    if output=$(cargo test --offline -p mason-daemon --test nodes -- --exact "$test" 2>&1); then
        echo "$output"
        if ! grep -Fqx "test $test ... ok" <<< "$output"; then
            echo "s2714 failed: $test did not run and pass" >&2
            exit 1
        fi
    else
        echo "$output" >&2
        exit 1
    fi
done

echo "== Compose core tests"
(cd clients/compose && gradle --offline --console=plain :core:test)
echo "s2714 OK"
