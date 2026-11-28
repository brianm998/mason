#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1253 exit test: a scratch daemon whose registration names an unset `env:` token shows the
# tracker banner; after the file is corrected and reloaded, banner and alert are gone with no
# restart and no `task refresh` (decision 1243).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1253.md
cargo test -q -p mason-core --lib notify::tests::every_spoken_alert_kind_has_a_declared_place
cargo test -q -p mason-daemon --test it a_stopped_tracker_is_one_action_banner
cargo test -q -p mason-daemon --test it reloading_a_changed_tracker_polls_a_stopped_poller_again
echo "OK s1253"
