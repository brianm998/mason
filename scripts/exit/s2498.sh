#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2498 exit test (task 2381): a [self] project with no `holds` key waits for the owner, the
# approval names one head SHA, a branch that moved after the approval is not landed, and the
# self-test fails a build whose protected scripted task did not stop.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^# s2498' docs/stages/s2498.md
cargo test -q -p mason-daemon --lib a_self_section_without_holds_waits_for_the_owner
cargo test -q -p mason-daemon --test it selfguard_sha::
echo "OK s2498"
