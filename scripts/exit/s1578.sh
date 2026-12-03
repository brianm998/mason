#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1578 exit test: every `-p` group of a narrowed run resolves the same features (decision 1568),
# so mason-daemon and the shared crates are compiled once per run, not once per group.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1578.md
# Every workspace crate depends on the hack crate.
for f in crates/*/Cargo.toml; do
    [ "$f" = crates/workspace-hack/Cargo.toml ] && continue
    grep -q '^mason-workspace-hack = ' "$f" || { echo "FAIL: $f lacks mason-workspace-hack"; exit 1; }
done
# No shared crate resolves different features for different packages.
python3 -I scripts/lib/workspace-hack.py --check

# A group built after another compiles no external crate again.
tgt=$(mktemp -d)
trap 'rm -rf "$tgt"' EXIT
export CARGO_TARGET_DIR="$tgt"
cargo build --offline --tests -p mason-store --lib >/dev/null 2>&1
cargo build --offline --tests -p mason-core --lib >/dev/null 2>&1
first=$(cargo build --offline --tests -p mason-step-host --lib 2>&1 | grep -a '^ *Compiling' | grep -av 'mason-' || true)
if [ -n "$first" ]; then
    echo "FAIL: a later group recompiled external crates:"; echo "$first"; exit 1
fi
echo "OK s1578"
