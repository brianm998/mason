#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s3029 exit test: the Android Home redesign (stages first, Needs you button, landing preview, host cards).
set -euo pipefail
cd "$(dirname "$0")/../.."

f=clients/compose/android/src/main/kotlin/mason/android/ui/PhoneScreens.kt
for t in 'home:needs-you' 'home:open-landing' 'hosts:card:'; do
  grep -q "$t" "$f" || { echo "FAIL s3029: $t missing"; exit 1; }
done
if grep -q 'Active models' "$f"; then echo "FAIL s3029: Active models still there"; exit 1; fi
sed -n '/private fun UsagePage/,/^}/p' "$f" | grep -q 'SessionStepper(' || { echo "FAIL s3029: UsagePage lacks the stepper"; exit 1; }
for t in home-needs-you-button home-landing-preview home-hosts; do
  sed -n "/^\[feature.$t\]/,/^\$/p" clients/features.toml | grep -q '^android = "done"' || { echo "FAIL s3029: $t not done"; exit 1; }
done
grep -q '^Summary: ' docs/stages/s3029.md
echo "OK s3029"
