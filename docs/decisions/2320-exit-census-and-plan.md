# 2320: classify the exit scripts before migrating them

Status: accepted (documentation only; the follow-ups edit protected files and wait for the owner).

## Context
`scripts/exit/` holds over 1,300 scripts, most of them cargo test lines or greps that a cargo suite, a lint table or a test would do better, and each new one needs owner approval.

## Decision
- Commit a census (`docs/exit-scripts/census.tsv`) built by a stdlib classifier, and a plan (`docs/exit-scripts/plan.md`) with three targets: a lint table, a cargo manifest checked against the cargo run log (selected means executed), and shell only for end-to-end runs.
- Migrate in the order dead, cargo-manifest, text-lint, wrapper, cargo+text, e2e weights, one owner approval per step.
- The classifier lives under docs/, not scripts/, because `scripts/*.py` is protected.

## Consequences
Nothing is deleted yet. The classes are a regex upper bound; each migration step re-checks its own rows.
