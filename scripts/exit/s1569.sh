#!/bin/bash
# SPDX-License-Identifier: GPL-3.0-or-later
set -e
cd "$(dirname "$0")/../.."
grep -q 'STUCK_HOST_GUIDANCE' crates/daemon/src/health.rs
grep -q 'For a hung step use' crates/daemon/src/health.rs
