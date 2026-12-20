#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Install the pinned cargo-nextest (#3347, decision 3137) from nexte.st's prebuilt release into
# $CARGO_HOME/bin (default ~/.cargo/bin). Used by the GitHub workflow, by nodes (docs/nodes.md)
# and by hand. Nothing happens when the pinned version is already there.
set -euo pipefail
version="0.9.100"
bin="${CARGO_HOME:-$HOME/.cargo}/bin"
if "$bin/cargo-nextest" nextest --version 2>/dev/null | grep -q "cargo-nextest $version\b"; then
    echo "cargo-nextest $version is installed"
    exit 0
fi
case "$(uname -s)" in
Linux) platform=linux ;;
Darwin) platform=mac ;;
*) echo "install-nextest: no prebuilt cargo-nextest for $(uname -s); use cargo install --locked cargo-nextest --version $version" >&2; exit 1 ;;
esac
mkdir -p "$bin"
curl --proto '=https' --tlsv1.2 -fsSL "https://get.nexte.st/$version/$platform" | tar -xzf - -C "$bin"
"$bin/cargo-nextest" nextest --version
