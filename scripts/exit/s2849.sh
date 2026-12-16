#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2849 exit test: an https remote with no credential_helper is a `git_credentials` banner (not
# push_auth); choosing an SSH key for it is refused and writes nothing; a reload with the file
# unchanged clears the alert once the repository's remote is not https any more. A real daemon on
# a scratch repository whose origin is re-pointed with `git remote set-url`.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q '^Summary: ' docs/stages/s2849.md
cargo test -q -p mason-daemon --lib -- git_credentials_tests
cargo test -q -p mason-daemon --test it -- git_credentials::
grep -q 'git_credentials' crates/daemon/src/views.rs
grep -q 'ssh-remote' crates/daemon/src/http.rs
echo "OK s2849"
