#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2948 exit test (#2949): the owner can abandon a running landing batch. The route's tests run by
# name, and the CLI help lists `landing abandon` (a cargo test cannot see the built binary's help).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

cargo test -p mason-daemon --test it -- landing_abandon::
cargo test -p mason-core -- access::

cargo build -q --workspace --bins
bin=target/debug/mason
help=$("$bin" --help 2>&1 || true)
echo "$help" | grep -q 'mason landing abandon <batch> --reason R' \
  || { echo "mason help does not list 'landing abandon'" >&2; exit 1; }
echo "s2948 OK"
