#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1738 exit test: a second health session for the same finding sees the live proposal in its
# prompt and its filing is refused (decision 1728).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1738.md
cargo test -q -p mason-daemon --test it -- a_second_session_for_the_same_finding_sees_the_live_proposal_and_is_refused
echo "OK s1738"
