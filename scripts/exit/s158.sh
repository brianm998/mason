#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 158 exit test: a refused push holds landing; the owner chooses the SSH key.
#  1. masond honours core.sshCommand and appends its BatchMode options.
#  2. auth_failure tells a refusal from a timeout and a non-fast-forward rejection.
#  3. A refused push holds landing (no failure), a key whose probe passes lifts it and the batch lands.
#  4. The key list marks the owner's account and passphrases; unlock never sees the passphrase.
# mason: cargo-only
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
echo "== 1. core.sshCommand"
cargo test -q -p mason-landing --test ssh_config
echo "== 2. auth_failure"
cargo test -q -p mason-landing --lib auth_tests
echo "== 3. hold and lift"
cargo test -q -p mason-daemon --test it push_auth::
echo "== 4. keys and the passphrase"
cargo test -q -p mason-daemon --test ssh_keys
echo "s158 OK"
