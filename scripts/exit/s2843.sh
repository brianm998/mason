#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2843 (#2421): suites.rs is split by seam into suites/{mod,run,narrow,judge,evidence,debts,full}.rs
# with base_red under judge, and everything under suites/ is protected and in the module tree.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
d=crates/daemon/src/suites
[ ! -e crates/daemon/src/suites.rs ] || { echo "s2843: suites.rs still exists" >&2; exit 1; }
for f in mod run narrow judge evidence debts full judge/base_red; do
  [ -f "$d/$f.rs" ] || { echo "s2843: missing $d/$f.rs" >&2; exit 1; }
done
for m in run narrow judge evidence debts full; do
  grep -q "^mod $m;" "$d/mod.rs" || { echo "s2843: mod $m not declared" >&2; exit 1; }
done
grep -q '^pub(super) mod base_red;' "$d/judge.rs" || { echo "s2843: base_red not under judge" >&2; exit 1; }
grep -q '"crates/daemon/src/suites/\*\*"' crates/daemon/src/protect.rs || { echo "s2843: suites/** not protected" >&2; exit 1; }
grep -q 'every_file_under_suites_is_protected' crates/daemon/tests/it/suites_protected.rs
grep -q '^mod suites_protected;' crates/daemon/tests/it/main.rs
echo "s2843 ok"
