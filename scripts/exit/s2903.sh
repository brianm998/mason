#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2903 exit test: a refused landing configuration holds the queue and never fails its tasks.
set -euo pipefail
cd "$(dirname "$0")/../.."
refused=$(awk '/Err\(ConfigError::Refused\(e\)\) => \{/{f=1} f{print} f && /^    };$/{exit}' crates/daemon/src/landing.rs)
# The arm holds (with the last accepted configuration or not at all) and fails no task.
echo "$refused" | grep -q 'landing_hold' || { echo "FAIL: the Refused arm does not hold"; exit 1; }
if echo "$refused" | grep -q 'Verdict::Failed'; then echo "FAIL: the Refused arm fails tasks"; exit 1; fi
grep -q 'check_once' crates/daemon/src/update_plan.rs || { echo "FAIL: landing_hold does not refresh the check"; exit 1; }
echo "s2903 OK"
