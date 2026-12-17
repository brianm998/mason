#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# Stage 3028 exit test: the crash tests wait on gate files, not on fixed sleeps.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --test it -- --exact crash_gates::the_gated_develop_script_waits_on_a_gate_and_has_no_fixed_sleep
