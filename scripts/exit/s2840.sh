#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2840 exit test: an owner step whose dir its own run creates, or that runs `mason run` on a
# coordinator-only Mac, is refused with a reason; the corrected step on a node is accepted.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^# s2840' docs/stages/s2840.md
cargo test -q -p mason-adapter-api --lib step_env_refusals
echo "OK s2840"
