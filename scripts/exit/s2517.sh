#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2517 exit test: a changed struct field / const picks the tests that ran code naming the item,
# not every test that ran the file, with no test that reaches it left out (fixture replay in the
# affected and covtext unit tests); the switch is off unless MASON_NARROW_BY_ITEM=1.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q 'MASON_NARROW_BY_ITEM' crates/daemon/src/affected.rs
grep -q 'pub fn residue_change' crates/daemon/src/covtext.rs
if [ -z "${MASON_TESTS_ALREADY_RAN:-}" ]; then
  cargo test -q -p mason-daemon --lib covtext
  cargo test -q -p mason-daemon --lib affected::tests::a_changed_struct_field
  cargo test -q -p mason-daemon --lib affected::tests::a_changed_trait_impl_header
  cargo test -q -p mason-daemon --lib affected::tests::a_renamed_const
fi
echo "s2517: ok"
