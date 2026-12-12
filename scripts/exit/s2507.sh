#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2507 exit test (#2388): the batch tier's `whole_every` rule parses and decides; the second batch
# runs whole and its green lifts a known-red entry and adds a `batch` full test; an idle project
# gets a forced whole run on the base tip.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-landing --lib -- config::tests::whole_
cargo test -q -p mason-daemon --lib -- whole_every::
cargo test -q -p mason-daemon --test it forced_whole_batch::
echo "s2507: ok"
