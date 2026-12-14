#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# #2548: https remotes suggest and verify the owner's real credential helper; a release retry
# keeps the CI reason.
# mason: cargo-only
set -euo pipefail
cd "$(dirname "$0")/../.."

if grep -q 'credential_helper = \\"osxkeychain\\"' crates/cli/src/doctor.rs; then
    echo "doctor.rs still hard-codes osxkeychain as the only suggestion" >&2
    exit 1
fi
grep -q 'https_credentials::suggestion' crates/cli/src/doctor.rs
if awk '/^fn job_of/,/^}/' crates/daemon/src/releases/commands.rs | grep -q 'ci_override: None'; then
    echo "job_of still sets ci_override: None unconditionally" >&2
    exit 1
fi

cargo test -q -p mason-daemon --lib https_credentials
cargo test -q -p mason-pipeline --bin mason doctor_suggests_the_owners_helper
cargo test -q -p mason-pipeline --bin mason doctor_warns_when_https_projects_name_different_helpers
cargo test -q -p mason-daemon --test it release_runner::a_retry_keeps_the_ci_reason
cargo test -q -p mason-daemon --test it release_runner::a_build_started_without_a_reason
echo "s2552: ok"
