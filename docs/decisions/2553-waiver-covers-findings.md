<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2553: a waiver covers findings, not the head

Status: accepted (protected files: selfguard.rs, CLAUDE.md; owner approval needed)

The findings are stored as lines in the hold's `reasons`, so no column or migration is added. Identity ignores line numbers and the added count, and a removal may not exceed the waived count.
