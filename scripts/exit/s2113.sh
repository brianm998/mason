#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2113 exit test: a reporter's comment on an issue the owner asked a question on becomes a
# `reporter` note, ends the wait and stales the brief; a restart does not repeat it.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q 'fn comments' crates/adapter-api/src/service.rs
cargo test -q -p mason-daemon --lib -- replies::tests
cargo test -q -p mason-daemon --test it replies::
echo "s2113 passed"
