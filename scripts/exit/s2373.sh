#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2373 exit test: the iPhone and iPad deliberate differences are recorded in clients/features.toml.
# The parity gate itself runs in the conformance tests and the existing parity exit script.
set -euo pipefail
cd "$(dirname "$0")/../.."
for f in phone-tab-layout pad-split-layout phone-landscape-split phone-compact-pages \
  phone-chats-screen phone-task-page pad-keyboard-pointer pad-release-actions; do
  grep -q "^\[feature\.$f\]" clients/features.toml || { echo "missing feature.$f" >&2; exit 1; }
done
for t in ipad.tab-layout ipad.landscape-split ipad.compact-pages ipad.chats-screen ipad.task-page \
  phone.split-layout phone.keyboard-pointer phone.release-actions; do
  grep -q "^\[$t\]" clients/features.toml || { echo "missing [$t]" >&2; exit 1; }
done
echo "s2373 OK"
