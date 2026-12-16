#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2340 exit test: `mason lan doctor` exists in the CLI and the /lan/doctor route is wired
# (source markers; the daemon integration test runs the real thing).
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q 'mason lan doctor \[--json\]' crates/cli/src/main.rs
grep -q '"/lan/doctor"' crates/cli/src/main.rs
grep -q '"/lan/doctor", get(crate::lan_doctor::doctor)' crates/daemon/src/http/pairing.rs
grep -q 'pub async fn doctor' crates/daemon/src/lan_doctor.rs
grep -Fxq 'include!(concat!(env!("OUT_DIR"), "/daemon_mods.rs"));' crates/daemon/src/lib.rs
grep -Fxq 'daemon_mods!();' crates/daemon/src/lib.rs
test -f crates/daemon/tests/it/lan_doctor.rs
grep -Fxq 'mason_it_modules::it_modules!();' crates/daemon/tests/it/main.rs
grep -q 'lan doctor' docs/install.md
echo "OK s2340"
