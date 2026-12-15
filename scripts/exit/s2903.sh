#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2903 exit test: a refused landing configuration holds MASON's own queue and never fails
# its tasks; the failure is delivered only for other projects, and the tests say so.
set -euo pipefail
cd "$(dirname "$0")/../.."
refused=$(awk '/Err\(ConfigError::Refused\(e\)\) => \{/{f=1} f{print} /return \(0, None\);/{if(f)exit}' crates/daemon/src/landing.rs)
# The hold comes before the only Verdict::Failed of the arm, which is for other projects.
echo "$refused" | grep -q 'landing_hold' || { echo "FAIL: the Refused arm does not hold"; exit 1; }
hold_line=$(echo "$refused" | grep -n 'landing_hold' | head -1 | cut -d: -f1)
fail_line=$(echo "$refused" | grep -n 'Verdict::Failed' | head -1 | cut -d: -f1)
[ "$hold_line" -lt "$fail_line" ] || { echo "FAIL: failure before the hold"; exit 1; }
grep -q 'return Some(format!' crates/daemon/src/update_plan.rs || { echo "FAIL: landing_hold has no fallback"; exit 1; }
cargo test -q -p mason-daemon --test it -- landing_config_hold
echo "s2903 OK"
