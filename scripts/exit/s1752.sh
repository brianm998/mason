#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1752 exit test: an approved extension that provides `notice:<name>` raises an action banner
# while its check says `show: true`, the owner's click (`mason notice act`) runs its action,
# and the banner clears when the check says `show: false`. Real daemons with a real fixture
# extension (docs/examples/plugins/notice-demo):
#  1. the header view has the banner with `action` and `action_label`, then loses it;
#  2. an unapproved provider runs nothing and raises one approval alert; three failed checks
#     raise one alert; a finished command schedule triggers a check;
#  3. `POST /notices/<p>/<n>/act` is the owner's only, and `mason notice act <p>/<n>` makes the
#     fixture write its marker file and prints its message;
#  4. the manifest, the protocol and the conformance kit know `notice:<name>`.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1752.md
test -f docs/decisions/1742-extension-notices.md
cargo build -q --workspace --bins
cargo test -q -p mason-daemon --test it extension_notices::
cargo test -q -p mason-daemon --lib -- notices::
cargo test -q -p mason-plugins --lib -- manifest::
cargo test -q -p mason-plugins --test kit -- notice
cargo test -q -p mason-pipeline --bin mason -- notice_tests::
echo "OK s1752"
