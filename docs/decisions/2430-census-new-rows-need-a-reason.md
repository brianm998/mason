<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2430 A new row in the config census needs a reason, and the census is protected

DESIGN.md Part 1 says a new setting needs a reason a typed default can't cover. config_census (it) now fails on a census row whose stated reason is empty or `none found` unless its name is in `docs/config/census-baseline.txt`, the 154 names that said so when the census was made (2026-12-13). The census has no date column, so the baseline is its date.

Trust change: `docs/config/census*` is added to PROTECTED in `crates/daemon/src/protect.rs`. It needs the owner's approval: without it an agent could add a row with any reason, or add a name to the baseline, and the check would pass. The baseline is protected with the census for that reason.

Not done: the reason's quality is not judged (the owner reads it at approval); the security-relevant variables of P2, P4, R9 and R10 are left as the census has them.
