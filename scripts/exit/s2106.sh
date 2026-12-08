#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2106 exit test: the release settings gear. A real daemon on a scratch repository: the nightly
# trigger is turned on through the settings route (preview writes nothing, the confirmed change
# edits the registration and makes no commit, the reloaded schedule carries the new settings), and
# a destination is changed through the editor's operate and apply (the committed release.toml
# differs by the expected line, the train reloads, a moved base gives 409, public destinations
# are refused). The edit engine's own tests run first.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-releases --test edit
cargo test -q -p mason-daemon --test it -- release_settings::
grep -q 'release_set_destinations' crates/daemon/src/editor.rs
grep -q 'schedule.\*.when_drained' crates/daemon/src/projsettings.rs
echo "s2106 OK"
