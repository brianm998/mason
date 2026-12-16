#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2180 exit test: a New Project session whose agent proposes two setup steps (a file: check and a
# host_token: check against a fake host); ticking the first before the token file is private fails
# with the chmod hint, ticking both after chmod 600 passes, and no token text is stored anywhere.
set -euo pipefail
cd "$(dirname "$0")/../.."
test -f crates/daemon/src/stepcheck.rs
grep -Fxq 'include!(concat!(env!("OUT_DIR"), "/daemon_mods.rs"));' crates/daemon/src/lib.rs
grep -Fxq 'daemon_mods!();' crates/daemon/src/lib.rs
cargo test -q -p mason-adapter-api --lib -- card::tests
cargo test -q -p mason-daemon --lib -- stepcheck::tests newproject_steps::tests
cargo test -q -p mason-daemon --test it newproject_steps::
echo "s2180 passed"
