#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s3065 exit test (#2892): a sharded run builds the tests once; shards run them with --prebuilt.
# The Python half drives test-shard.py over a fake cargo; the cargo half reads the workflow.
set -euo pipefail
cd "$(dirname "$0")/../.."

echo "== test-shard.py --emit-manifest / --prebuilt"
out=$(python3 -I scripts/tests/test_shard_prebuilt.py 2>&1) || { echo "$out" >&2; exit 1; }
echo "$out" | tail -3
echo "$out" | grep -q '^OK' || { echo "FAILED: no OK line from test_shard_prebuilt.py" >&2; exit 1; }

echo "== the workflow builds once"
out=$(cargo test -q -p mason-daemon --test it -- --exact \
    shard_build_once::the_run_job_needs_the_build_job \
    shard_build_once::the_run_job_downloads_the_artifact_the_build_job_uploads \
    shard_build_once::the_build_job_emits_the_manifest_only_for_a_sharded_run 2>&1) \
    || { echo "$out" >&2; exit 1; }
echo "$out" | grep -q '3 passed' || { echo "$out" >&2; echo "FAILED: not all 3 tests passed" >&2; exit 1; }
echo "s3065 OK"
