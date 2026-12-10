#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2285 exit test: landing runs the monitor clients' suites (the `clients` tier) for a batch that
# touches their paths, says when it did not, and builds a file the resolver rewrote.
set -euo pipefail
cd "$(dirname "$0")/../.."
toml=.mason/landing.toml
# A [[tier]] named "clients" whose suites name both client suites.
awk '
  /^\[\[tier\]\]/ { intier = 1; name = ""; next }
  /^\[/ { intier = 0 }
  intier && /^name *=/ { name = $0 }
  intier && /^suites *=/ && name ~ /"clients"/ && /"swift-clients"/ && /"compose-clients"/ { found = 1 }
  END { exit found ? 0 : 1 }
' "$toml" || { echo "FAIL: $toml has no clients tier naming swift-clients and compose-clients"; exit 1; }
cargo test -p mason-daemon --test it -- landing_client_tier::
