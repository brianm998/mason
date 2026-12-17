#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2406 exit test: node pairing proves both certificates, and mDNS cannot replace a known
# node's fingerprint. A relay that advertises the node's id gets nothing and the code is spent;
# a plain add by target still pairs; a spoofed record leaves a paired node's fingerprint alone.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -p mason-daemon --test nodes pairing_binds_certificates
cargo test -p mason-daemon --lib node_pake
cargo test -p mason-daemon --lib nodes::tests
cargo test -p mason-store --test nodes
echo "s2406 ok"
