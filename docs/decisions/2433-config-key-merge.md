<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2433: config key merge, batch 1

## Decision

No key is merged in batch 1. `docs/config/census.tsv` has exactly one row marked
`merge into`: `MASON_AS` (read in crates/cli/src/client.rs and others; the census lists files, not lines), "merge into the principal of P2's
plan". `docs/config/plan.md` section 1 lists the same single merge.

## Why nothing was merged

- The target, P2's principal, does not exist on develop. A merge needs a canonical key
  that holds the value; renaming `MASON_AS` to a name that does not exist would invent one.
- `MASON_AS` is the CLI identity beside the `x-mason-as` header that review section A says
  must stop being authority. Changing it is an identity/trust change, tied to P2, and needs
  the owner's approval.

## Needs owner approval (left out)

- `MASON_AS` -> P2's principal: wait until P2 lands and the owner approves the identity
  change; then re-file with `--after` on P2. The old name must stay accepted with one
  warning naming the new key, and tests go in tests/it/config_merge.rs (equal values,
  warning names the new key, no timing assertions).
- Budget and gate keys, and keys tied to P2, P4, R9, R10: none is marked merge in the
  census, so none was touched. Keys the delete batch (#2638) finds duplicated are not yet
  known.

## Not verified

No code was changed, so no build or test was run for a merge. config_census is unaffected.
