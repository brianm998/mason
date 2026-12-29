#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1055 exit test (multi-machine nodes, phase 1): two daemons on loopback pair by code, the
# coordinator sees the node's switch and sends it settings, an unpaired certificate gets 403, and
# the node keeps no token and no copy of the settings. Also (§3.14): the doctor's checks, the signed
# runtime's package and verification (a fake codesign), and the local-network message.
set -euo pipefail
cd "$(dirname "$0")/../.."

test -s docs/nodes.md
grep -q 'mason node add' docs/nodes.md
grep -q 'mason node doctor' docs/nodes.md
grep -q 'export-runtime' docs/nodes.md
cargo test -q -p mason-store --test nodes
# Run the original phase-one cases. s1056 runs the full target, including remote jobs and batches.
cargo test -q -p mason-daemon --test nodes -- --exact \
    a_node_pairs_by_code_reports_its_switch_and_takes_the_coordinators_settings \
    a_client_certificate_that_was_never_paired_gets_403_and_a_wrong_server_fingerprint_is_refused \
    a_bad_setting_from_the_coordinator_is_refused_and_does_not_replace_the_good_ones \
    pairing_needs_a_node_that_serves_and_names_the_setting \
    the_owners_switch_is_a_file_that_keeps_its_comments_and_leaves_a_log \
    use_on_and_off_edits_daemon_toml_live_and_keeps_the_rest
echo "OK s1055"
