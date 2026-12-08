#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2128 exit test: failures carry a typed cause and every outside cause is retried (decision 1903).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2128.md
cargo test -q -p mason-daemon --test it fail_cause::
cargo test -q -p mason-core fail_class_tests
echo "OK s2128"
