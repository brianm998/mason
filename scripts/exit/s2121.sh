#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 2121 (task 2099): the built-in landing conflict resolver. Fixture repos and a scripted
# agent only; no real model. The landing crate's tests cover: a resolvable conflict lands with
# no develop round, a resolution that drops a landed line is refused and ejected, a timed-out
# or marker-leaving session ejects, and the test-step fold uses the same session.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
echo "== 1. the resolver tests"
cargo test -q -p mason-landing --test agent
echo "== 2. the landing file turns it on"
grep -q '^agent_resolver = true' .mason/landing.toml
echo "s2121 OK"
